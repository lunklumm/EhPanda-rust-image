use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ehpanda_core::{EhClient, NormalImageInfo};
use futures_util::future::{BoxFuture, Shared};
use futures_util::FutureExt;
use parking_lot::Mutex;
use url::Url;

use crate::error::ImageError;

#[derive(Debug, Clone)]
pub struct ResolverConfig {
    /// Resolved image URLs contain keystamp/H@H paths that expire; keep them
    /// only for a short window.
    pub url_ttl: Duration,
    pub max_entries: usize,
}

impl Default for ResolverConfig {
    fn default() -> Self {
        Self {
            url_ttl: Duration::from_secs(300),
            max_entries: 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImage {
    pub page_url: Url,
    pub image_url: Url,
    pub original_image_url: Option<Url>,
}

#[derive(Debug, Clone)]
struct CachedResolve {
    info: NormalImageInfo,
    at: Instant,
}

type SharedResolve = Shared<BoxFuture<'static, Result<NormalImageInfo, ImageError>>>;

/// `/s/` page -> real image URL resolver with a short TTL cache and
/// per-page single-flight so overlapping prefetch windows do not re-fetch the
/// same image page.
#[derive(Clone)]
pub struct ImageResolver {
    api: EhClient,
    config: ResolverConfig,
    cache: Arc<Mutex<HashMap<String, CachedResolve>>>,
    inflight: Arc<Mutex<HashMap<String, Weak<SharedResolve>>>>,
}

impl ImageResolver {
    pub fn new(api: EhClient, config: ResolverConfig) -> Self {
        Self {
            api,
            config,
            cache: Arc::new(Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn cached(&self, page_url: &Url) -> Option<ResolvedImage> {
        let guard = self.cache.lock();
        let entry = guard.get(page_url.as_str())?;
        if entry.at.elapsed() > self.config.url_ttl {
            return None;
        }
        Some(to_resolved(page_url, &entry.info))
    }

    pub fn invalidate(&self, page_url: &Url) {
        self.cache.lock().remove(page_url.as_str());
    }

    /// Resolves a `/s/` page, using the TTL cache first and joining an
    /// in-flight request for the same page URL otherwise.
    pub async fn resolve(
        &self,
        page_url: &Url,
        page_index: u32,
    ) -> Result<ResolvedImage, ImageError> {
        if let Some(cached) = self.cached(page_url) {
            return Ok(cached);
        }
        let key = page_url.as_str().to_string();
        let shared = {
            let mut guard = self.inflight.lock();
            let existing = guard.get(&key).and_then(Weak::upgrade);
            if let Some(shared) = existing {
                shared
            } else {
                let me = self.clone();
                let page_url_for_task = page_url.clone();
                let key_for_task = key.clone();
                let future = async move {
                    me.fetch_and_cache(&page_url_for_task, page_index, &key_for_task)
                        .await
                }
                .boxed()
                .shared();
                let shared = Arc::new(future);
                guard.insert(key, Arc::downgrade(&shared));
                guard.retain(|_, weak| weak.strong_count() > 0);
                shared
            }
        };
        let future = (*shared).clone();
        let info = future.await?;
        Ok(to_resolved(page_url, &info))
    }

    async fn fetch_and_cache(
        &self,
        page_url: &Url,
        page_index: u32,
        key: &str,
    ) -> Result<NormalImageInfo, ImageError> {
        let info = self
            .api
            .fetch_image_page(page_url, page_index)
            .await
            .map_err(ImageError::from)?;
        self.store(key, &info);
        Ok(info)
    }

    fn store(&self, key: &str, info: &NormalImageInfo) {
        let mut guard = self.cache.lock();
        if guard.len() >= self.config.max_entries {
            // Drop the expired entries first, then the oldest entry.
            let ttl = self.config.url_ttl;
            guard.retain(|_, entry| entry.at.elapsed() <= ttl);
            if guard.len() >= self.config.max_entries {
                if let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.at)
                    .map(|(key, _)| key.clone())
                {
                    guard.remove(&oldest);
                }
            }
        }
        guard.insert(
            key.to_string(),
            CachedResolve {
                info: info.clone(),
                at: Instant::now(),
            },
        );
    }

    /// Force re-fetch of the `/s/` page (used once after the image host says
    /// the resolved URL expired).  Bypasses the TTL cache and the in-flight map
    /// so it always observes a fresh mapping.
    pub async fn refresh(
        &self,
        page_url: &Url,
        page_index: u32,
    ) -> Result<ResolvedImage, ImageError> {
        self.invalidate(page_url);
        let info = self
            .api
            .fetch_image_page(page_url, page_index)
            .await
            .map_err(ImageError::from)?;
        self.store(page_url.as_str(), &info);
        Ok(to_resolved(page_url, &info))
    }
}

fn to_resolved(page_url: &Url, info: &NormalImageInfo) -> ResolvedImage {
    ResolvedImage {
        page_url: page_url.clone(),
        image_url: info.image_url.clone(),
        original_image_url: info.original_image_url.clone(),
    }
}
