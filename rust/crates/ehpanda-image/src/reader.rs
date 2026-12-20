use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ehpanda_core::urls::is_mpv_url;
use ehpanda_core::{EhClient, GalleryDetailResponse, MPVImageList, PreviewConfig};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch, Mutex as AsyncMutex, Semaphore};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::cache::{DownloadedImage, PageCacheKey};
use crate::download::{DownloadEvent, DownloadProgress, ImageClient, ImageClientStats};
use crate::error::{ImageError, ReaderError};
use crate::metrics::{ReaderMetrics, ReaderMetricsReport};
use crate::resolver::{ImageResolver, ResolvedImage, ResolverConfig};
use crate::validate::DecodedImage;

#[derive(Debug, Clone)]
pub struct ReaderGallery {
    pub gid: String,
    pub gallery_url: Url,
    pub page_count: u32,
    pub preview_config: Option<PreviewConfig>,
}

impl ReaderGallery {
    pub fn from_detail(
        gid: impl Into<String>,
        gallery_url: Url,
        response: &GalleryDetailResponse,
    ) -> Self {
        Self {
            gid: gid.into(),
            gallery_url,
            page_count: response.detail.page_count,
            preview_config: response.state.preview_config,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReaderConfig {
    pub prefetch_ahead: u32,
    pub prefetch_behind: u32,
    pub prefetch_concurrency: usize,
    /// Used when the detail page did not expose a preview layout.
    pub default_batch_pages: u32,
    pub resolve_url_ttl: Duration,
}

impl Default for ReaderConfig {
    fn default() -> Self {
        Self {
            prefetch_ahead: 3,
            prefetch_behind: 2,
            prefetch_concurrency: 2,
            default_batch_pages: 40,
            resolve_url_ttl: Duration::from_secs(300),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PageStatus {
    Idle,
    FetchingThumbnails,
    ResolvingUrl,
    Downloading { received: u64, total: Option<u64> },
    Validating,
    Ready(Arc<DownloadedImage>),
    Failed(ReaderError),
    Cancelled,
}

impl PageStatus {
    /// Chinese label matching the handoff's required UI states.
    pub fn label_zh(&self) -> String {
        match self {
            PageStatus::Idle => "等待中".to_string(),
            PageStatus::FetchingThumbnails => "获取页面列表".to_string(),
            PageStatus::ResolvingUrl => "解析地址中".to_string(),
            PageStatus::Downloading { .. } => "下载中".to_string(),
            PageStatus::Validating => "校验中".to_string(),
            PageStatus::Ready(_) => "已就绪".to_string(),
            PageStatus::Failed(error) => format!("失败：{}", error.user_message_zh()),
            PageStatus::Cancelled => "已取消".to_string(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, PageStatus::Ready(_))
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            PageStatus::Ready(_) | PageStatus::Failed(_) | PageStatus::Cancelled
        )
    }
}

#[derive(Debug, Clone)]
pub struct PageSnapshot {
    pub page: u32,
    pub status: PageStatus,
    pub decoding: bool,
}

/// Per-page timings recorded by the reader's job (milliseconds).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PageTiming {
    pub page: u32,
    pub resolve_ms: f64,
    /// Time from the first download attempt to the final validated image;
    /// includes one URL-refresh resolution when that path was taken.
    pub download_ms: f64,
    /// Time from the download start to the first streamed chunk.
    pub ttfb_ms: Option<f64>,
    /// Time from job start (thumbnail batch may be included) to Ready.
    pub total_ms: f64,
}

impl PageSnapshot {
    /// Combined label including the transient decode phase tracked separately.
    pub fn label_zh(&self) -> String {
        if self.decoding {
            "解码中".to_string()
        } else {
            self.status.label_zh()
        }
    }
}

#[derive(Debug, Clone)]
pub enum ReaderEvent {
    Page { page: u32, status: PageStatus },
    Decoding { page: u32, active: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Urgent,
    Prefetch,
}

struct Job {
    id: u64,
    kind: JobKind,
    token: CancellationToken,
}

struct PageSlot {
    tx: watch::Sender<PageStatus>,
    pin_count: AtomicUsize,
    ever_failed: AtomicBool,
    decoding: AtomicBool,
}

impl PageSlot {
    fn new() -> Self {
        let (tx, _rx) = watch::channel(PageStatus::Idle);
        Self {
            tx,
            pin_count: AtomicUsize::new(0),
            ever_failed: AtomicBool::new(false),
            decoding: AtomicBool::new(false),
        }
    }

    fn status(&self) -> PageStatus {
        self.tx.borrow().clone()
    }

    fn update(&self, status: PageStatus) {
        // `send_replace` updates the stored value even when no receiver is
        // subscribed yet; plain `send` would drop status transitions that
        // happen while a page is only prefetching.
        self.tx.send_replace(status);
    }

    fn subscribe(&self) -> watch::Receiver<PageStatus> {
        self.tx.subscribe()
    }
}

struct ViewportState {
    current: u32,
    direction_forward: bool,
    window: HashSet<u32>,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            current: 0,
            direction_forward: true,
            window: HashSet::new(),
        }
    }
}

struct ReaderInner {
    api: EhClient,
    images: ImageClient,
    resolver: ImageResolver,
    gallery: ReaderGallery,
    config: ReaderConfig,
    slots: Mutex<HashMap<u32, Arc<PageSlot>>>,
    jobs: Mutex<HashMap<u32, Job>>,
    next_job_id: AtomicU64,
    thumbs: Mutex<HashMap<u32, Url>>,
    loaded_batches: Mutex<HashSet<u32>>,
    batch_locks: Mutex<HashMap<u32, Arc<AsyncMutex<()>>>>,
    mpv_keys: Mutex<Option<MPVImageList>>,
    mpv_skip: Mutex<HashMap<u32, String>>,
    mpv_lock: Arc<AsyncMutex<()>>,
    viewport: Mutex<ViewportState>,
    metrics: Arc<ReaderMetrics>,
    timings: Mutex<HashMap<u32, PageTiming>>,
    prefetch_sem: Arc<Semaphore>,
    events: broadcast::Sender<ReaderEvent>,
}

/// Reading session with per-page state machines.
///
/// Invariants:
/// - Only the current visible page and its neighbours are fetched; the current
///   page never waits for any other page's `/s/` resolution.
/// - At most one job exists per page (it also covers in-flight dedup).
/// - Prefetch jobs are bounded by `prefetch_concurrency` and can be cancelled
///   when their page leaves the viewport; the pinned current page is never
///   cancelled.
/// - Every completion writes back to its own page slot only.
#[derive(Clone)]
pub struct Reader {
    inner: Arc<ReaderInner>,
}

impl Reader {
    pub fn new(
        api: EhClient,
        images: ImageClient,
        gallery: ReaderGallery,
        config: ReaderConfig,
    ) -> Arc<Self> {
        let resolver = ImageResolver::new(
            api.clone(),
            ResolverConfig {
                url_ttl: config.resolve_url_ttl,
                ..ResolverConfig::default()
            },
        );
        Self::with_resolver(api, images, gallery, resolver, config)
    }

    pub fn with_resolver(
        api: EhClient,
        images: ImageClient,
        gallery: ReaderGallery,
        resolver: ImageResolver,
        config: ReaderConfig,
    ) -> Arc<Self> {
        let (events, _) = broadcast::channel(512);
        Arc::new(Self {
            inner: Arc::new(ReaderInner {
                api,
                images,
                resolver,
                gallery,
                prefetch_sem: Arc::new(Semaphore::new(config.prefetch_concurrency.max(1))),
                config,
                slots: Mutex::new(HashMap::new()),
                jobs: Mutex::new(HashMap::new()),
                next_job_id: AtomicU64::new(1),
                thumbs: Mutex::new(HashMap::new()),
                loaded_batches: Mutex::new(HashSet::new()),
                batch_locks: Mutex::new(HashMap::new()),
                mpv_keys: Mutex::new(None),
                mpv_skip: Mutex::new(HashMap::new()),
                mpv_lock: Arc::new(AsyncMutex::new(())),
                viewport: Mutex::new(ViewportState::default()),
                metrics: Arc::new(ReaderMetrics::default()),
                timings: Mutex::new(HashMap::new()),
                events,
            }),
        })
    }

    pub fn page_count(&self) -> u32 {
        self.inner.gallery.page_count
    }

    pub fn gallery(&self) -> &ReaderGallery {
        &self.inner.gallery
    }

    pub fn status(&self, page: u32) -> PageStatus {
        self.inner.slot(page).status()
    }

    pub fn is_decoding(&self, page: u32) -> bool {
        self.inner.slot(page).decoding.load(Ordering::Acquire)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ReaderEvent> {
        self.inner.events.subscribe()
    }

    pub fn snapshot(&self) -> Vec<PageSnapshot> {
        (1..=self.page_count())
            .map(|page| {
                let slot = self.inner.slot(page);
                PageSnapshot {
                    page,
                    status: slot.status(),
                    decoding: slot.decoding.load(Ordering::Acquire),
                }
            })
            .collect()
    }

    pub fn metrics_report(&self) -> ReaderMetricsReport {
        self.inner.metrics.report()
    }

    pub fn page_timing(&self, page: u32) -> Option<PageTiming> {
        self.inner.timings.lock().get(&page).copied()
    }

    pub fn all_page_timings(&self) -> Vec<PageTiming> {
        let mut timings: Vec<PageTiming> = self.inner.timings.lock().values().copied().collect();
        timings.sort_by_key(|timing| timing.page);
        timings
    }

    pub async fn image_client_stats(&self) -> ImageClientStats {
        self.inner.images.stats().await
    }

    /// Explicit foreground request.  Pins the page while waiting, upgrades an
    /// existing prefetch job to urgent, retries a failed page, and never waits
    /// for any other page's work.
    pub async fn request_page(
        self: &Arc<Self>,
        page: u32,
    ) -> Result<Arc<DownloadedImage>, ReaderError> {
        if page == 0 || page > self.page_count() {
            return Err(ReaderError::InvalidPage(page));
        }
        self.inner
            .metrics
            .page_requests
            .fetch_add(1, Ordering::Relaxed);
        let slot = self.inner.slot(page);
        slot.pin_count.fetch_add(1, Ordering::AcqRel);
        self.inner.ensure_load(page, JobKind::Urgent);
        let mut rx = slot.subscribe();
        let result = loop {
            let status = rx.borrow().clone();
            match status {
                PageStatus::Ready(image) => break Ok(image),
                PageStatus::Failed(error) => break Err(error),
                PageStatus::Cancelled => {
                    // A prefetch job we waited on was cancelled (we pinned the
                    // page, so this only happens when the page was already
                    // cancelled before our pin took effect).  Restart it.
                    self.inner.ensure_load(page, JobKind::Urgent);
                }
                _ => {
                    if rx.changed().await.is_err() {
                        break Err(ReaderError::Cancelled);
                    }
                }
            }
        };
        slot.pin_count.fetch_sub(1, Ordering::AcqRel);
        result
    }

    /// Manual retry entry point; auto-retry is handled by the HTTP layer and
    /// the single URL-refresh attempt inside a job.
    pub fn retry(self: &Arc<Self>, page: u32) -> bool {
        if page == 0 || page > self.page_count() {
            return false;
        }
        if self.status(page).is_ready() {
            return false;
        }
        self.inner.ensure_load(page, JobKind::Urgent)
    }

    /// Updates the visible page: pins it, starts it urgently, schedules the
    /// bounded distance-ordered prefetch window and cancels stale prefetch jobs.
    /// Returns the prefetch page order (useful for tests and metrics).
    pub fn set_viewport(self: &Arc<Self>, current: u32) -> Vec<u32> {
        if current == 0 || current > self.page_count() {
            return Vec::new();
        }
        let previous;
        let direction_forward;
        {
            let mut viewport = self.inner.viewport.lock();
            previous = viewport.current;
            direction_forward = if viewport.current == 0 {
                true
            } else {
                current >= viewport.current
            };
            viewport.current = current;
            viewport.direction_forward = direction_forward;
        }

        if previous != current {
            if previous != 0 {
                self.inner
                    .slot(previous)
                    .pin_count
                    .fetch_sub(1, Ordering::AcqRel);
            }
            self.inner
                .slot(current)
                .pin_count
                .fetch_add(1, Ordering::AcqRel);
        }

        let order = self.inner.prefetch_order(current, direction_forward);
        let mut window: HashSet<u32> = order.iter().copied().collect();
        window.insert(current);
        self.inner.viewport.lock().window = window.clone();

        self.inner.cancel_prefetch_outside(&window, current);

        // The visible page starts (or joins its existing job) immediately and
        // never waits for the prefetch window or the prefetch semaphore.
        let current_status = self.inner.slot(current).status();
        if !matches!(
            current_status,
            PageStatus::Ready(_) | PageStatus::Failed(_) | PageStatus::Cancelled
        ) {
            self.inner.ensure_load(current, JobKind::Urgent);
        }

        for &page in &order {
            let status = self.inner.slot(page).status();
            match status {
                PageStatus::Ready(_) | PageStatus::Failed(_) => {}
                _ => {
                    self.inner.ensure_load(page, JobKind::Prefetch);
                }
            }
        }
        order
    }

    /// Cancels every unpinned prefetch job (used when closing the reader).
    pub fn cancel_prefetch(&self) {
        let current = self.inner.viewport.lock().current;
        let mut empty = HashSet::new();
        empty.insert(current);
        self.inner.cancel_prefetch_outside(&empty, current);
    }

    pub fn resize_prefetch_concurrency(&self, permits: usize) {
        self.inner.prefetch_sem.add_permits(permits);
    }

    /// Returns the page's decoded first frame.  Updates the separate decoding
    /// flag/event while the blocking decode runs; decode work never runs on the
    /// async/UI thread itself.
    pub async fn decode_page(
        self: &Arc<Self>,
        page: u32,
    ) -> Result<Arc<DecodedImage>, ReaderError> {
        let downloaded = self.request_page(page).await?;
        let slot = self.inner.slot(page);
        slot.decoding.store(true, Ordering::Release);
        let _ = self
            .inner
            .events
            .send(ReaderEvent::Decoding { page, active: true });
        let result = self.inner.images.decode(&downloaded).await;
        slot.decoding.store(false, Ordering::Release);
        let _ = self.inner.events.send(ReaderEvent::Decoding {
            page,
            active: false,
        });
        match result {
            Ok(decoded) => Ok(decoded),
            Err(error) => {
                if matches!(
                    error,
                    ImageError::ImageDecodeFailed(_)
                        | ImageError::ImageTruncated(_)
                        | ImageError::InvalidImage(_)
                ) {
                    self.inner.images.drop_cached(&downloaded.key).await;
                    let reader_error = ReaderError::Image(error.clone());
                    let failed = PageStatus::Failed(reader_error);
                    slot.update(failed.clone());
                    let _ = self.inner.events.send(ReaderEvent::Page {
                        page,
                        status: failed,
                    });
                }
                Err(ReaderError::Image(error))
            }
        }
    }
}

impl ReaderInner {
    fn slot(&self, page: u32) -> Arc<PageSlot> {
        let mut slots = self.slots.lock();
        slots
            .entry(page)
            .or_insert_with(|| Arc::new(PageSlot::new()))
            .clone()
    }

    fn emit(&self, page: u32, status: &PageStatus) {
        let _ = self.events.send(ReaderEvent::Page {
            page,
            status: status.clone(),
        });
    }

    fn is_current(&self, page: u32, id: u64) -> bool {
        self.jobs
            .lock()
            .get(&page)
            .map(|job| job.id == id)
            .unwrap_or(false)
    }

    fn set_status_if_current(&self, page: u32, id: u64, status: PageStatus) {
        if self.is_current(page, id) {
            self.slot(page).update(status.clone());
            self.emit(page, &status);
        }
    }

    fn prefetch_order(&self, current: u32, forward: bool) -> Vec<u32> {
        let page_count = self.gallery.page_count;
        let ahead = self.config.prefetch_ahead;
        let behind = self.config.prefetch_behind;
        let max_distance = ahead.max(behind);
        let mut order = Vec::new();
        for distance in 1..=max_distance {
            let candidates: [Option<u32>; 2] = if forward {
                [
                    (distance <= ahead).then(|| current.saturating_add(distance)),
                    (distance <= behind)
                        .then(|| current.checked_sub(distance))
                        .flatten(),
                ]
            } else {
                [
                    (distance <= behind)
                        .then(|| current.checked_sub(distance))
                        .flatten(),
                    (distance <= ahead).then(|| current.saturating_add(distance)),
                ]
            };
            for page in candidates.into_iter().flatten() {
                if page >= 1 && page <= page_count && page != current && !order.contains(&page) {
                    order.push(page);
                }
            }
        }
        order
    }

    fn cancel_prefetch_outside(&self, window: &HashSet<u32>, current: u32) {
        let mut to_cancel: Vec<(u32, CancellationToken)> = Vec::new();
        {
            let mut jobs = self.jobs.lock();
            let mut remove_pages = Vec::new();
            for (page, job) in jobs.iter() {
                if job.kind != JobKind::Prefetch || *page == current || window.contains(page) {
                    continue;
                }
                if self.slot(*page).pin_count.load(Ordering::Acquire) == 0 {
                    remove_pages.push((*page, job.id));
                }
            }
            for (page, id) in remove_pages {
                if jobs.get(&page).map(|job| job.id) == Some(id) {
                    if let Some(job) = jobs.remove(&page) {
                        to_cancel.push((page, job.token));
                    }
                }
            }
        }
        for (page, token) in to_cancel {
            token.cancel();
            self.metrics
                .prefetch_cancelled
                .fetch_add(1, Ordering::Relaxed);
            let slot = self.slot(page);
            slot.update(PageStatus::Cancelled);
            let _ = self.events.send(ReaderEvent::Page {
                page,
                status: PageStatus::Cancelled,
            });
        }
    }

    fn ensure_load(self: &Arc<Self>, page: u32, kind: JobKind) -> bool {
        if page == 0 || page > self.gallery.page_count {
            return false;
        }
        let slot = self.slot(page);
        let status = slot.status();
        if matches!(status, PageStatus::Ready(_)) {
            return false;
        }
        if matches!(status, PageStatus::Failed(_)) && kind == JobKind::Prefetch {
            return false;
        }
        let mut jobs = self.jobs.lock();
        if let Some(job) = jobs.get_mut(&page) {
            if kind == JobKind::Urgent {
                job.kind = JobKind::Urgent;
            } else {
                self.metrics
                    .duplicate_prefetch_suppressed
                    .fetch_add(1, Ordering::Relaxed);
            }
            return false;
        }
        if matches!(status, PageStatus::Failed(_)) && kind == JobKind::Urgent {
            self.metrics.retries.fetch_add(1, Ordering::Relaxed);
        }
        let id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        jobs.insert(
            page,
            Job {
                id,
                kind,
                token: token.clone(),
            },
        );
        drop(jobs);
        slot.update(PageStatus::Idle);
        if kind == JobKind::Prefetch {
            self.metrics
                .prefetch_requests
                .fetch_add(1, Ordering::Relaxed);
        }
        let inner = self.clone();
        tokio::spawn(async move {
            inner.run_job(page, id, kind, token).await;
        });
        true
    }

    async fn run_job(self: Arc<Self>, page: u32, id: u64, kind: JobKind, token: CancellationToken) {
        if kind == JobKind::Prefetch {
            let permit = tokio::select! {
                _ = token.cancelled() => {
                    self.finish_job(page, id, Err(ReaderError::Cancelled));
                    return;
                }
                permit = self.prefetch_sem.clone().acquire_owned() => permit.ok(),
            };
            let Some(_permit) = permit else {
                self.finish_job(page, id, Err(ReaderError::Cancelled));
                return;
            };
            let result = tokio::select! {
                _ = token.cancelled() => Err(ReaderError::Cancelled),
                result = self.load_page(page, id, token.clone()) => result,
            };
            self.finish_job(page, id, result);
        } else {
            let result = tokio::select! {
                _ = token.cancelled() => Err(ReaderError::Cancelled),
                result = self.load_page(page, id, token.clone()) => result,
            };
            self.finish_job(page, id, result);
        }
    }

    fn finish_job(
        self: &Arc<Self>,
        page: u32,
        id: u64,
        result: Result<Arc<DownloadedImage>, ReaderError>,
    ) {
        let mut jobs = self.jobs.lock();
        if jobs.get(&page).map(|job| job.id) != Some(id) {
            // Superseded or cancelled by viewport change; the cancelling path
            // already wrote the Cancelled status.
            return;
        }
        jobs.remove(&page);
        drop(jobs);

        let slot = self.slot(page);
        match result {
            Ok(image) => {
                if slot.ever_failed.swap(false, Ordering::AcqRel) {
                    self.metrics
                        .recovered_failures
                        .fetch_add(1, Ordering::Relaxed);
                }
                self.metrics.pages_ready.fetch_add(1, Ordering::Relaxed);
                let status = PageStatus::Ready(image);
                slot.update(status.clone());
                self.emit(page, &status);
            }
            Err(error) if error.is_cancelled() => {
                let status = PageStatus::Cancelled;
                slot.update(status.clone());
                self.emit(page, &status);
            }
            Err(error) => {
                slot.ever_failed.store(true, Ordering::Release);
                self.metrics.pages_failed.fetch_add(1, Ordering::Relaxed);
                let status = PageStatus::Failed(error);
                slot.update(status.clone());
                self.emit(page, &status);
            }
        }
    }

    async fn load_page(
        self: &Arc<Self>,
        page: u32,
        id: u64,
        token: CancellationToken,
    ) -> Result<Arc<DownloadedImage>, ReaderError> {
        let job_started = Instant::now();
        if !self.thumbs.lock().contains_key(&page) {
            self.set_status_if_current(page, id, PageStatus::FetchingThumbnails);
            self.ensure_thumbnail_batch(page, &token).await?;
        }
        let page_url = self
            .thumbs
            .lock()
            .get(&page)
            .cloned()
            .ok_or(ReaderError::Image(ImageError::NotFound))?;
        let is_mpv = is_mpv_url(&page_url);

        self.set_status_if_current(page, id, PageStatus::ResolvingUrl);
        let resolve_started = Instant::now();
        let mut resolved = if is_mpv {
            let (resolved, skip_id) = self.resolve_mpv(page, &page_url, None, &token).await?;
            if let Some(skip_id) = skip_id {
                self.store_mpv_skip_identifier(page, skip_id);
            }
            resolved
        } else {
            with_cancel(&token, self.resolver.resolve(&page_url, page)).await??
        };
        let mut resolve_ms = resolve_started.elapsed().as_secs_f64() * 1000.0;
        self.metrics.resolve_ms.lock().push(resolve_ms);

        let started = Instant::now();
        let mut key = PageCacheKey::new(
            self.gallery.gid.clone(),
            page,
            resolved.image_url.as_str(),
            "v1",
        );
        let first = self
            .download_with_progress(&key, &resolved.image_url, &page_url, page, id, &token)
            .await;
        let (image, ttfb_ms) = match first {
            Ok(value) => value,
            Err(ReaderError::Image(ImageError::ImageHostExpired)) => {
                // Image host returned 403/404: re-resolve the /s/ page exactly
                // once, then retry the download once.  Never loop.
                self.metrics.retries.fetch_add(1, Ordering::Relaxed);
                self.set_status_if_current(page, id, PageStatus::ResolvingUrl);
                let refresh_started = Instant::now();
                let refreshed = if is_mpv {
                    let skip = self.mpv_skip_identifier(page);
                    self.resolve_mpv(page, &page_url, skip.as_deref(), &token)
                        .await
                } else {
                    Ok((
                        with_cancel(&token, self.resolver.refresh(&page_url, page)).await??,
                        None,
                    ))
                };
                let (fresh, skip_id) = refreshed?;
                let refresh_ms = refresh_started.elapsed().as_secs_f64() * 1000.0;
                resolve_ms += refresh_ms;
                self.metrics.resolve_ms.lock().push(refresh_ms);
                if let Some(skip_id) = skip_id {
                    self.store_mpv_skip_identifier(page, skip_id);
                }
                resolved = fresh;
                key = PageCacheKey::new(
                    self.gallery.gid.clone(),
                    page,
                    resolved.image_url.as_str(),
                    "v1",
                );
                self.set_status_if_current(
                    page,
                    id,
                    PageStatus::Downloading {
                        received: 0,
                        total: None,
                    },
                );
                match self
                    .download_with_progress(&key, &resolved.image_url, &page_url, page, id, &token)
                    .await
                {
                    Ok((image, ttfb_ms)) => {
                        self.metrics
                            .recovered_failures
                            .fetch_add(1, Ordering::Relaxed);
                        (image, ttfb_ms)
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let download_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.metrics.download_ms.lock().push(download_ms);
        if let Some(ttfb_ms) = ttfb_ms {
            self.metrics.download_ttfb_ms.lock().push(ttfb_ms);
        }
        let total_ms = job_started.elapsed().as_secs_f64() * 1000.0;
        self.metrics.page_total_ms.lock().push(total_ms);
        self.timings.lock().insert(
            page,
            PageTiming {
                page,
                resolve_ms,
                download_ms,
                ttfb_ms,
                total_ms,
            },
        );
        Ok(image)
    }

    async fn download_with_progress(
        self: &Arc<Self>,
        key: &PageCacheKey,
        image_url: &Url,
        page_url: &Url,
        page: u32,
        id: u64,
        token: &CancellationToken,
    ) -> Result<(Arc<DownloadedImage>, Option<f64>), ReaderError> {
        let inner = self.clone();
        let started = Instant::now();
        let first_chunk: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let first_chunk_cb = first_chunk.clone();
        let progress: DownloadProgress = Arc::new(move |event| match event {
            DownloadEvent::Progress { received, total } => {
                {
                    let mut guard = first_chunk_cb.lock();
                    if guard.is_none() {
                        *guard = Some(Instant::now());
                    }
                }
                inner.set_status_if_current(page, id, PageStatus::Downloading { received, total });
            }
            DownloadEvent::Validating => {
                inner.set_status_if_current(page, id, PageStatus::Validating);
            }
            DownloadEvent::Committed => {}
        });
        let fetched = with_cancel(
            token,
            self.images
                .fetch(key.clone(), image_url, Some(page_url), Some(progress)),
        )
        .await??;
        let ttfb_ms = first_chunk
            .lock()
            .map(|instant| instant.saturating_duration_since(started).as_secs_f64() * 1000.0);
        Ok((Arc::new(fetched), ttfb_ms))
    }

    async fn ensure_thumbnail_batch(
        self: &Arc<Self>,
        page: u32,
        token: &CancellationToken,
    ) -> Result<(), ReaderError> {
        if self.thumbs.lock().contains_key(&page) {
            return Ok(());
        }
        let batch = self.batch_index(page);
        let lock = {
            let mut locks = self.batch_locks.lock();
            locks
                .entry(batch)
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        let _guard = tokio::select! {
            _ = token.cancelled() => return Err(ReaderError::Cancelled),
            guard = lock.lock() => guard,
        };
        if self.thumbs.lock().contains_key(&page) {
            return Ok(());
        }
        let already_loaded = self.loaded_batches.lock().contains(&batch);
        if !already_loaded {
            let fetched: Result<BTreeMap<u32, Url>, ehpanda_core::EhError> = with_cancel(
                token,
                self.api
                    .fetch_thumbnail_urls(&self.gallery.gallery_url, batch),
            )
            .await?;
            let result = fetched?;
            if result.is_empty() {
                return Err(ReaderError::Image(ImageError::NotFound));
            }
            {
                let mut thumbs = self.thumbs.lock();
                for (p, url) in result {
                    thumbs.insert(p, url);
                }
            }
            self.loaded_batches.lock().insert(batch);
        }
        if self.thumbs.lock().contains_key(&page) {
            Ok(())
        } else {
            Err(ReaderError::Image(ImageError::NotFound))
        }
    }

    fn batch_index(&self, page: u32) -> u32 {
        if let Some(config) = self.gallery.preview_config {
            config.batch_index(page)
        } else {
            page.saturating_sub(1) / self.config.default_batch_pages.max(1)
        }
    }

    async fn mpv_image_list(
        self: &Arc<Self>,
        mpv_url: &Url,
        token: &CancellationToken,
    ) -> Result<MPVImageList, ReaderError> {
        if let Some(list) = self.mpv_keys.lock().clone() {
            return Ok(list);
        }
        let _guard = tokio::select! {
            _ = token.cancelled() => return Err(ReaderError::Cancelled),
            guard = self.mpv_lock.lock() => guard,
        };
        if let Some(list) = self.mpv_keys.lock().clone() {
            return Ok(list);
        }
        let keys = with_cancel(token, self.api.fetch_mpv_keys(mpv_url)).await??;
        if keys.image_keys.is_empty() {
            return Err(ReaderError::Image(ImageError::NotFound));
        }
        *self.mpv_keys.lock() = Some(keys.clone());
        Ok(keys)
    }

    async fn resolve_mpv(
        self: &Arc<Self>,
        page: u32,
        mpv_url: &Url,
        skip_server_identifier: Option<&str>,
        token: &CancellationToken,
    ) -> Result<(ResolvedImage, Option<String>), ReaderError> {
        let keys = self.mpv_image_list(mpv_url, token).await?;
        if keys.image_keys.len() as u32 != self.gallery.page_count {
            return Err(ReaderError::Image(ImageError::NotFound));
        }
        let image_key = keys
            .image_keys
            .get(&page)
            .cloned()
            .ok_or(ReaderError::Image(ImageError::NotFound))?;
        let gid: u32 = self.gallery.gid.parse().map_err(|_| {
            ReaderError::Image(ImageError::ParseFailed("gid is not numeric".into()))
        })?;
        let info = with_cancel(
            token,
            self.api
                .fetch_mpv_image_url(gid, page, &keys.key, &image_key, skip_server_identifier),
        )
        .await??;
        Ok((
            ResolvedImage {
                page_url: mpv_url.clone(),
                image_url: info.image_url,
                original_image_url: info.original_image_url,
            },
            Some(info.skip_server_identifier),
        ))
    }

    fn store_mpv_skip_identifier(&self, page: u32, skip: String) {
        self.mpv_skip.lock().insert(page, skip);
    }

    fn mpv_skip_identifier(&self, page: u32) -> Option<String> {
        self.mpv_skip.lock().get(&page).cloned()
    }
}

async fn with_cancel<F, T, E>(
    token: &CancellationToken,
    future: F,
) -> Result<Result<T, E>, ReaderError>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    tokio::select! {
        _ = token.cancelled() => Err(ReaderError::Cancelled),
        result = future => Ok(result),
    }
}

/// Serializable reader configuration snapshot for diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReaderConfigView {
    pub prefetch_ahead: u32,
    pub prefetch_behind: u32,
    pub prefetch_concurrency: usize,
    pub default_batch_pages: u32,
}

impl From<&ReaderConfig> for ReaderConfigView {
    fn from(config: &ReaderConfig) -> Self {
        Self {
            prefetch_ahead: config.prefetch_ahead,
            prefetch_behind: config.prefetch_behind,
            prefetch_concurrency: config.prefetch_concurrency,
            default_batch_pages: config.default_batch_pages,
        }
    }
}
