use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ehpanda_core::cookies::CookieStore;
use ehpanda_core::parser;
use futures_util::future::{BoxFuture, Shared};
use futures_util::{FutureExt, StreamExt};
use reqwest::header::{ACCEPT, CONTENT_TYPE, REFERER, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, Semaphore};
use url::Url;

use crate::cache::{
    content_hash, CacheConfig, DiskCache, DiskCacheStats, DownloadedImage, MemoryCacheStats,
    MemoryDecodeCache, PageCacheKey,
};
use crate::error::ImageError;
use crate::metrics::{ClientMetrics, ClientMetricsReport};
use crate::validate::{decode_bytes, probe, DecodedImage, PROBE_HEAD_LEN, PROBE_TAIL_LEN};

#[derive(Debug, Clone)]
pub struct ImageClientConfig {
    pub user_agent: String,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    /// Total attempts including the first one.
    pub max_attempts: u32,
    pub retry_base_delay: Duration,
    pub max_retry_after: Duration,
    pub max_concurrent_requests: usize,
    pub max_concurrent_per_host: usize,
    pub max_image_bytes: u64,
    /// Test/benchmark hook: rewrites every image URL to this base.
    pub base_url_override: Option<Url>,
    pub cache: CacheConfig,
}

impl Default for ImageClientConfig {
    fn default() -> Self {
        Self {
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) EhPanda-RS/0.1".to_string(),
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            max_attempts: 4,
            retry_base_delay: Duration::from_millis(300),
            max_retry_after: Duration::from_secs(30),
            max_concurrent_requests: 8,
            max_concurrent_per_host: 4,
            max_image_bytes: 128 * 1024 * 1024,
            base_url_override: None,
            cache: CacheConfig::default(),
        }
    }
}

/// Progress events emitted by the download pipeline.  Progress is reported per
/// streamed chunk (never per byte); validation and commit are separate phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadEvent {
    Progress { received: u64, total: Option<u64> },
    Validating,
    Committed,
}

pub type DownloadProgress = Arc<dyn Fn(DownloadEvent) + Send + Sync>;

type SharedImageFuture = Shared<BoxFuture<'static, Result<DownloadedImage, ImageError>>>;

/// Streaming image downloader with request coalescing, bounded host/global
/// concurrency, atomic disk cache writes and a bounded decoded-frame LRU.
#[derive(Clone)]
pub struct ImageClient {
    http: reqwest::Client,
    config: ImageClientConfig,
    cache: Arc<DiskCache>,
    decode_cache: Arc<MemoryDecodeCache>,
    cookies: CookieStore,
    metrics: Arc<ClientMetrics>,
    inflight: Arc<Mutex<HashMap<String, Weak<SharedImageFuture>>>>,
    global_sem: Arc<Semaphore>,
    host_sem: Arc<parking_lot::Mutex<HashMap<String, Arc<Semaphore>>>>,
    evicting: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageClientStats {
    pub metrics: ClientMetricsReport,
    pub disk_cache: DiskCacheStats,
    pub decode_cache: MemoryCacheStats,
}

struct AttemptFailure {
    error: ImageError,
    retry_after_secs: Option<u64>,
}

impl From<ImageError> for AttemptFailure {
    fn from(error: ImageError) -> Self {
        Self {
            error,
            retry_after_secs: None,
        }
    }
}

impl ImageClient {
    pub fn new(config: ImageClientConfig, cookies: CookieStore) -> Result<Self, ImageError> {
        let mut builder = reqwest::Client::builder()
            .user_agent(&config.user_agent)
            .connect_timeout(config.connect_timeout)
            .timeout(config.request_timeout)
            .redirect(reqwest::redirect::Policy::limited(5))
            .cookie_provider(cookies.provider());
        if config.max_concurrent_requests == 0 {
            builder = builder.pool_max_idle_per_host(0);
        }
        let http = builder
            .build()
            .map_err(|e| ImageError::Unknown(format!("image http client: {e}")))?;
        let cache = Arc::new(DiskCache::new(&config.cache));
        let decode_cache = Arc::new(MemoryDecodeCache::new(
            config.cache.memory_decoded_max_bytes,
        ));
        let max_concurrent_requests = config.max_concurrent_requests.max(1);
        Ok(Self {
            http,
            config,
            cache,
            decode_cache,
            cookies,
            metrics: Arc::new(ClientMetrics::default()),
            inflight: Arc::new(Mutex::new(HashMap::new())),
            global_sem: Arc::new(Semaphore::new(max_concurrent_requests)),
            host_sem: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            evicting: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn config(&self) -> &ImageClientConfig {
        &self.config
    }

    pub fn cookies(&self) -> CookieStore {
        self.cookies.clone()
    }

    pub fn metrics_report(&self) -> ClientMetricsReport {
        self.metrics.report()
    }

    pub async fn stats(&self) -> ImageClientStats {
        ImageClientStats {
            metrics: self.metrics.report(),
            disk_cache: self.cache.stats().await,
            decode_cache: self.decode_cache.stats(),
        }
    }

    pub async fn disk_cache_stats(&self) -> DiskCacheStats {
        self.cache.stats().await
    }

    pub fn decode_cache_stats(&self) -> MemoryCacheStats {
        self.decode_cache.stats()
    }

    pub async fn evict_disk_cache(&self) -> crate::cache::EvictionStats {
        self.cache.evict().await
    }

    pub fn set_decode_cache_capacity(&self, bytes: u64) {
        self.decode_cache.set_capacity(bytes);
    }

    pub async fn remove_cached(&self, key: &PageCacheKey) {
        self.decode_cache.remove(&key.digest());
        self.cache.remove(key).await;
    }

    /// Rewrites image URLs to the configured override base (tests/benchmarks).
    pub fn rewrite_image_url(&self, url: &Url) -> Url {
        let Some(base) = &self.config.base_url_override else {
            return url.clone();
        };
        let Some(base_host) = base.host_str() else {
            return url.clone();
        };
        let mut rewritten = url.clone();
        let _ = rewritten.set_scheme(base.scheme());
        let _ = rewritten.set_host(Some(base_host));
        let _ = rewritten.set_port(base.port());
        let prefix = base.path().trim_end_matches('/');
        if !prefix.is_empty() {
            rewritten.set_path(&format!("{prefix}{}", url.path()));
        }
        rewritten
    }

    fn host_semaphore(&self, url: &Url) -> Arc<Semaphore> {
        let key = format!(
            "{}:{}",
            url.host_str().unwrap_or("unknown"),
            url.port_or_known_default().unwrap_or(0)
        );
        let mut guard = self.host_sem.lock();
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Semaphore::new(self.config.max_concurrent_per_host.max(1))))
            .clone()
    }

    fn retry_delay(&self, attempt: u32, retry_after_secs: Option<u64>) -> Duration {
        if let Some(secs) = retry_after_secs {
            return Duration::from_secs(secs).min(self.config.max_retry_after);
        }
        let exp = self
            .config
            .retry_base_delay
            .saturating_mul(1u32 << attempt.min(5));
        let jitter_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::from(d.subsec_nanos()) % 100)
            .unwrap_or(0);
        exp + Duration::from_millis(jitter_ms)
    }

    /// Fetches one page image.  Cache hits avoid the network; concurrent
    /// callers for the same key share one download.  Returns after validation
    /// and atomic cache commit.  No decoding happens here.
    pub async fn fetch(
        &self,
        key: PageCacheKey,
        image_url: &Url,
        referer: Option<&Url>,
        progress: Option<DownloadProgress>,
    ) -> Result<DownloadedImage, ImageError> {
        if let Some(cached) = self.cache.get(&key).await {
            ClientMetrics::inc(&self.metrics.disk_cache_hits);
            return Ok(cached);
        }
        ClientMetrics::inc(&self.metrics.cache_misses);
        self.single_flight(key, image_url.clone(), referer.cloned(), progress)
            .await
    }

    async fn single_flight(
        &self,
        key: PageCacheKey,
        image_url: Url,
        referer: Option<Url>,
        progress: Option<DownloadProgress>,
    ) -> Result<DownloadedImage, ImageError> {
        let key_id = key.digest();
        let mut guard = self.inflight.lock().await;
        if let Some(weak) = guard.get(&key_id) {
            if let Some(shared) = weak.upgrade() {
                drop(guard);
                ClientMetrics::inc(&self.metrics.single_flight_joins);
                let future = (*shared).clone();
                return future.await;
            }
        }
        let me = self.clone();
        let key_for_task = key;
        let key_id_for_task = key_id.clone();
        let future = async move {
            me.fetch_once(key_for_task, key_id_for_task, image_url, referer, progress)
                .await
        }
        .boxed()
        .shared();
        let shared = Arc::new(future);
        guard.insert(key_id, Arc::downgrade(&shared));
        // Opportunistically drop expired weak entries so the map stays bounded.
        guard.retain(|_, weak| weak.strong_count() > 0);
        drop(guard);
        let future = (*shared).clone();
        future.await
    }

    async fn fetch_once(
        &self,
        key: PageCacheKey,
        _key_id: String,
        image_url: Url,
        referer: Option<Url>,
        progress: Option<DownloadProgress>,
    ) -> Result<DownloadedImage, ImageError> {
        let final_url = self.rewrite_image_url(&image_url);
        let attempts = self.config.max_attempts.max(1);
        let mut last_error: ImageError = ImageError::Unknown("download did not run".into());

        for attempt in 0..attempts {
            let attempt_started = Instant::now();
            let outcome = self
                .attempt_download(&key, &final_url, referer.as_ref(), progress.clone())
                .await;
            match outcome {
                Ok(image) => {
                    let elapsed_ms = attempt_started.elapsed().as_secs_f64() * 1000.0;
                    self.metrics.download_ms.lock().push(elapsed_ms);
                    return Ok(image);
                }
                Err(failure) => {
                    last_error = failure.error;
                    if last_error.is_retryable() && attempt + 1 < attempts {
                        ClientMetrics::inc(&self.metrics.retries);
                        tokio::time::sleep(self.retry_delay(attempt, failure.retry_after_secs))
                            .await;
                        continue;
                    }
                    return Err(last_error);
                }
            }
        }
        Err(last_error)
    }

    async fn attempt_download(
        &self,
        key: &PageCacheKey,
        final_url: &Url,
        referer: Option<&Url>,
        progress: Option<DownloadProgress>,
    ) -> Result<DownloadedImage, AttemptFailure> {
        let _global = self.global_sem.acquire().await.map_err(|e| {
            AttemptFailure::from(ImageError::Unknown(format!("global semaphore: {e}")))
        })?;
        let host_semaphore = self.host_semaphore(final_url);
        let _host = host_semaphore.acquire().await.map_err(|e| {
            AttemptFailure::from(ImageError::Unknown(format!("host semaphore: {e}")))
        })?;

        let mut request = self
            .http
            .get(final_url.clone())
            .header(ACCEPT, "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
        if let Some(referer) = referer {
            if let Ok(value) = reqwest::header::HeaderValue::from_str(referer.as_str()) {
                request = request.header(REFERER, value);
            }
        }
        ClientMetrics::inc(&self.metrics.network_requests);

        let response = request
            .send()
            .await
            .map_err(|e| AttemptFailure::from(classify_transport_error(&e)))?;
        let status = response.status();
        let headers = response.headers().clone();

        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let retry_after = headers
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok());
            return Err(AttemptFailure {
                error: ImageError::RateLimited {
                    retry_after_secs: retry_after,
                },
                retry_after_secs: retry_after,
            });
        }
        if status.is_server_error() {
            return Err(ImageError::HttpStatus(status.as_u16()).into());
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(ImageError::AuthRequired.into());
        }
        if status == reqwest::StatusCode::FORBIDDEN
            || status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::GONE
        {
            // The image host URL (keystamp/H@H mapping) may be stale.  The
            // reader refreshes the /s/ page once before giving up.
            return Err(ImageError::ImageHostExpired.into());
        }
        if !status.is_success() {
            return Err(ImageError::HttpStatus(status.as_u16()).into());
        }

        let content_type = headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
            });
        let textual = content_type
            .as_deref()
            .map(|ct| {
                ct == "text/html"
                    || ct == "application/xhtml+xml"
                    || ct == "application/json"
                    || ct == "text/plain"
            })
            .unwrap_or(false);

        let total = response.content_length();
        if let Some(total) = total {
            if total > self.config.max_image_bytes {
                return Err(ImageError::InvalidImage(format!(
                    "image is {total} bytes, above the {} byte limit",
                    self.config.max_image_bytes
                ))
                .into());
            }
        }

        if textual {
            let body = response.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(4096).collect();
            if let Some(site_error) = parser::parse_response_error_content(&snippet) {
                ClientMetrics::inc(&self.metrics.validation_failures);
                return Err(ImageError::from(site_error).into());
            }
            ClientMetrics::inc(&self.metrics.validation_failures);
            return Err(ImageError::InvalidImage(format!(
                "textual response (content-type {})",
                content_type.unwrap_or_default()
            ))
            .into());
        }

        let temp_path = self
            .cache
            .temp_path(key)
            .await
            .map_err(AttemptFailure::from)?;
        let stream_result = self
            .stream_to_temp(response, &temp_path, total, progress.clone())
            .await;
        let (received, head, tail, content_hash_value, _ttfb_ms) = match stream_result {
            Ok(values) => values,
            Err(error) => {
                let _ = tokio::fs::remove_file(&temp_path).await;
                if matches!(
                    error,
                    ImageError::InvalidImage(_) | ImageError::ImageTruncated(_)
                ) {
                    ClientMetrics::inc(&self.metrics.validation_failures);
                }
                return Err(error.into());
            }
        };

        let probe_result = match probe(&head, &tail, received, total) {
            Ok(result) => result,
            Err(error) => {
                ClientMetrics::inc(&self.metrics.validation_failures);
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(error.into());
            }
        };

        if let Some(callback) = &progress {
            callback(DownloadEvent::Validating);
        }
        let meta = self
            .cache
            .commit_temp(
                key,
                temp_path,
                &probe_result,
                &content_hash_value,
                received,
                content_type,
            )
            .await
            .map_err(AttemptFailure::from)?;
        ClientMetrics::add(&self.metrics.bytes_downloaded, received);
        if let Some(callback) = &progress {
            callback(DownloadEvent::Committed);
        }
        self.schedule_eviction();

        let data_path = self.cache_path(key, &meta.data_file);
        Ok(DownloadedImage {
            key: key.clone(),
            meta,
            path: data_path,
        })
    }

    fn cache_path(&self, key: &PageCacheKey, data_file: &str) -> std::path::PathBuf {
        // `temp_path` returns a path in the same directory; reuse its parent to
        // avoid exposing the cache's internal layout.
        let temp = self
            .cache
            .root()
            .join("pages")
            .join(safe_dir(&key.gallery_id));
        temp.join(data_file)
    }

    fn schedule_eviction(&self) {
        if self.evicting.swap(true, Ordering::AcqRel) {
            return;
        }
        let cache = self.cache.clone();
        let flag = self.evicting.clone();
        tokio::spawn(async move {
            let _ = cache.evict().await;
            flag.store(false, Ordering::Release);
        });
    }

    async fn stream_to_temp(
        &self,
        response: reqwest::Response,
        temp_path: &std::path::Path,
        total: Option<u64>,
        progress: Option<DownloadProgress>,
    ) -> Result<(u64, Vec<u8>, Vec<u8>, String, f64), ImageError> {
        let file = tokio::fs::File::create(temp_path)
            .await
            .map_err(|e| ImageError::Io(format!("create temp file: {e}")))?;
        let mut writer = tokio::io::BufWriter::with_capacity(64 * 1024, file);
        let mut stream = response.bytes_stream();
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        let mut head: Vec<u8> = Vec::with_capacity(PROBE_HEAD_LEN.min(64 * 1024));
        let mut tail: Vec<u8> = Vec::with_capacity(PROBE_TAIL_LEN);
        let started = Instant::now();
        let mut ttfb_ms: Option<f64> = None;
        let mut last_reported: u64 = 0;
        let mut last_report_at = started;

        while let Some(chunk_result) = stream.next().await {
            let chunk = chunk_result.map_err(|e| classify_transport_error(&e))?;
            if chunk.is_empty() {
                continue;
            }
            if ttfb_ms.is_none() {
                ttfb_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
            }
            received += chunk.len() as u64;
            if received > self.config.max_image_bytes {
                return Err(ImageError::InvalidImage(format!(
                    "stream exceeded {} bytes",
                    self.config.max_image_bytes
                )));
            }
            hasher.update(&chunk);
            if head.len() < PROBE_HEAD_LEN {
                let take = (PROBE_HEAD_LEN - head.len()).min(chunk.len());
                head.extend_from_slice(&chunk[..take]);
            }
            tail.extend_from_slice(&chunk);
            if tail.len() > PROBE_TAIL_LEN {
                let drain = tail.len() - PROBE_TAIL_LEN;
                tail.drain(..drain);
            }
            writer
                .write_all(&chunk)
                .await
                .map_err(|e| ImageError::Io(format!("write temp file: {e}")))?;

            if let Some(callback) = &progress {
                let now = Instant::now();
                let delta = received.saturating_sub(last_reported);
                let time_delta = now.duration_since(last_report_at);
                let due = match total {
                    Some(total) if total > 0 => delta * 100 >= total.max(1),
                    _ => delta >= 64 * 1024,
                };
                if due || time_delta >= Duration::from_millis(150) {
                    callback(DownloadEvent::Progress { received, total });
                    last_reported = received;
                    last_report_at = now;
                }
            }
        }
        writer
            .flush()
            .await
            .map_err(|e| ImageError::Io(format!("flush temp file: {e}")))?;
        drop(writer);

        if let Some(total) = total {
            if received != total {
                return Err(ImageError::ImageTruncated(format!(
                    "Content-Length {total} but received {received}"
                )));
            }
        }
        let hash_hex = hex(&hasher.finalize());
        Ok((received, head, tail, hash_hex, ttfb_ms.unwrap_or(0.0)))
    }

    /// Decodes a cached image (first frame) into a bounded in-memory LRU.
    /// Runs on `spawn_blocking`; callers on the UI thread never decode inline.
    pub async fn decode(&self, image: &DownloadedImage) -> Result<Arc<DecodedImage>, ImageError> {
        let key_id = image.key.digest();
        if let Some(decoded) = self.decode_cache.get(&key_id) {
            ClientMetrics::inc(&self.metrics.memory_cache_hits);
            return Ok(decoded);
        }
        let path = image.path.clone();
        let meta = image.meta.clone();
        let decoded = tokio::task::spawn_blocking(move || -> Result<DecodedImage, ImageError> {
            let bytes = std::fs::read(&path)
                .map_err(|e| ImageError::Io(format!("read cached image: {e}")))?;
            if bytes.len() as u64 != meta.byte_len {
                return Err(ImageError::ImageTruncated(
                    "cached file length changed while decoding".into(),
                ));
            }
            if content_hash(&bytes) != meta.content_hash {
                return Err(ImageError::InvalidImage(
                    "cached file hash mismatch before decode".into(),
                ));
            }
            decode_bytes(&bytes)
        })
        .await
        .map_err(|e| ImageError::Unknown(format!("decode task join failed: {e}")))??;

        ClientMetrics::inc(&self.metrics.decode_count);
        let decoded = Arc::new(decoded);
        self.decode_cache.put(key_id, decoded.clone());
        Ok(decoded)
    }

    /// Removes a page image from both caches and forces the next fetch through
    /// the network.  Used when the decoder rejects a cached file.
    pub async fn drop_cached(&self, key: &PageCacheKey) {
        self.remove_cached(key).await;
    }
}

fn safe_dir(input: &str) -> String {
    let sanitized: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "_".to_string()
    } else {
        sanitized
    }
}

fn hex(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(TABLE[(byte >> 4) as usize] as char);
        out.push(TABLE[(byte & 0x0f) as usize] as char);
    }
    out
}

fn classify_transport_error(error: &reqwest::Error) -> ImageError {
    if error.is_timeout() {
        ImageError::NetworkTimeout(error.to_string())
    } else {
        ImageError::Network(error.to_string())
    }
}
