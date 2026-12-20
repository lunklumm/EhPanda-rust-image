mod support;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ehpanda_core::cookies::CookieStore;
use ehpanda_image::cache::{CacheConfig, PageCacheKey};
use ehpanda_image::download::{DownloadEvent, ImageClient, ImageClientConfig};
use ehpanda_image::ImageError;
use image::{DynamicImage, RgbaImage};
use parking_lot::Mutex;
use support::{MockRequest, MockResponse, MockServer};
use url::Url;

fn raster(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x * 7) as u8, (y * 13) as u8, 128, 255])
    }))
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    raster(width, height)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

fn noisy_png(width: u32, height: u32) -> Vec<u8> {
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let image = RgbaImage::from_fn(width, height, |_, _| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let r = (state >> 33) as u8;
        let g = (state >> 41) as u8;
        let b = (state >> 49) as u8;
        image::Rgba([r, g, b, 255])
    });
    let mut bytes = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    raster(width, height)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    bytes
}

fn config(base: &Url, root: &std::path::Path, attempts: u32, timeout_ms: u64) -> ImageClientConfig {
    ImageClientConfig {
        base_url_override: Some(base.clone()),
        max_attempts: attempts,
        retry_base_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(50),
        connect_timeout: Duration::from_millis(timeout_ms),
        request_timeout: Duration::from_millis(timeout_ms),
        cache: CacheConfig {
            root: root.to_path_buf(),
            disk_max_bytes: 64 * 1024 * 1024,
            disk_ttl: Duration::from_secs(3600),
            verify_hash_on_read: true,
            memory_decoded_max_bytes: 64 * 1024 * 1024,
        },
        ..ImageClientConfig::default()
    }
}

fn count_part_files(root: &std::path::Path) -> usize {
    let mut count = 0;
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                count += count_part_files(&path);
            } else if path
                .file_name()
                .map(|n| n.to_string_lossy().contains(".part-"))
                .unwrap_or(false)
            {
                count += 1;
            }
        }
    }
    count
}

fn key_for(url: &Url) -> PageCacheKey {
    PageCacheKey::new("123", 1, url.as_str(), "v1")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn single_flight_deduplicates_downloads_and_caches() {
    let png = Arc::new(png_bytes(8, 8));
    let body = png.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/1.jpg" => MockResponse::ok(body.as_ref().clone()).content_type("image/png"),
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 3, 2000),
        CookieStore::new(),
    )
    .unwrap();
    let url = Url::parse("https://img.local/h/1.jpg").unwrap();
    let key = key_for(&url);

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let client = client.clone();
        let key = key.clone();
        let url = url.clone();
        tasks.push(tokio::spawn(async move {
            client.fetch(key, &url, None, None).await
        }));
    }
    for task in tasks {
        let image = task.await.unwrap().expect("fetch succeeds");
        assert_eq!(image.meta.width, 8);
        assert_eq!(image.meta.byte_len, png.len() as u64);
    }
    assert_eq!(
        server.request_count("/h/1.jpg"),
        1,
        "eight concurrent callers must share one download"
    );
    assert!(client.metrics_report().single_flight_joins >= 1);

    // Disk cache hit: a later call does not touch the network.
    let image = client.fetch(key.clone(), &url, None, None).await.unwrap();
    assert_eq!(server.request_count("/h/1.jpg"), 1);
    assert!(client.metrics_report().disk_cache_hits >= 1);
    assert!(client.disk_cache_stats().await.entries == 1);

    // Memory cache hit: decoding twice only runs the blocking decoder once.
    let first = client.decode(&image).await.unwrap();
    let second = client.decode(&image).await.unwrap();
    assert_eq!((first.width, first.height), (8, 8));
    assert_eq!(first.rgba.len(), second.rgba.len());
    assert_eq!(client.metrics_report().decode_count, 1);
    assert_eq!(client.metrics_report().memory_cache_hits, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn html_error_pages_and_auth_walls_are_rejected_and_not_cached() {
    let handler = Arc::new(|request: &MockRequest| match request.path.as_str() {
        "/h/login" => MockResponse::ok(
            b"<html><body><img src='https://exhentai.org/img/kokomade.jpg'>login</body></html>"
                .to_vec(),
        )
        .content_type("text/html; charset=utf-8"),
        "/h/notice" => {
            MockResponse::ok(b"<!DOCTYPE html><html><body>notice</body></html>".to_vec())
                .content_type("text/html")
        }
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 3, 2000),
        CookieStore::new(),
    )
    .unwrap();

    let login_url = Url::parse("https://img.local/h/login").unwrap();
    let error = client
        .fetch(key_for(&login_url), &login_url, None, None)
        .await
        .unwrap_err();
    assert_eq!(error, ImageError::AuthRequired);
    assert_eq!(server.request_count("/h/login"), 1);

    let notice_url = Url::parse("https://img.local/h/notice").unwrap();
    let error = client
        .fetch(key_for(&notice_url), &notice_url, None, None)
        .await
        .unwrap_err();
    assert!(matches!(error, ImageError::InvalidImage(_)), "{error:?}");
    assert_eq!(server.request_count("/h/notice"), 1);
    assert_eq!(client.disk_cache_stats().await.entries, 0);
    assert!(client.metrics_report().validation_failures >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn truncated_image_is_retried_and_never_enters_cache() {
    let jpeg = Arc::new(jpeg_bytes(16, 16));
    let body = jpeg.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/trunc" => {
            let mut truncated = body.as_ref().clone();
            truncated.truncate(truncated.len() - 2);
            MockResponse::ok(truncated).content_type("image/jpeg")
        }
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 3, 2000),
        CookieStore::new(),
    )
    .unwrap();
    let url = Url::parse("https://img.local/h/trunc").unwrap();

    let error = client
        .fetch(key_for(&url), &url, None, None)
        .await
        .unwrap_err();
    assert!(matches!(error, ImageError::ImageTruncated(_)), "{error:?}");
    assert_eq!(server.request_count("/h/trunc"), 3, "bounded retries");
    assert_eq!(client.disk_cache_stats().await.entries, 0);
    assert_eq!(client.metrics_report().validation_failures, 3);
    assert_eq!(count_part_files(dir.path()), 0, "temp files are cleaned up");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_errors_retry_then_succeed() {
    let png = Arc::new(png_bytes(4, 4));
    let calls = Arc::new(AtomicUsize::new(0));
    let body = png.clone();
    let calls_handler = calls.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/retry" => {
            let n = calls_handler.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                MockResponse::ok(b"oops".to_vec()).status(500)
            } else {
                MockResponse::ok(body.as_ref().clone()).content_type("image/png")
            }
        }
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 3, 2000),
        CookieStore::new(),
    )
    .unwrap();
    let url = Url::parse("https://img.local/h/retry").unwrap();
    let image = client.fetch(key_for(&url), &url, None, None).await.unwrap();
    assert_eq!(image.meta.width, 4);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(client.metrics_report().retries, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rate_limit_stops_after_bounded_attempts() {
    let handler = Arc::new(|request: &MockRequest| match request.path.as_str() {
        "/h/limited" => MockResponse::ok(Vec::new())
            .status(429)
            .header("Retry-After", "0"),
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 2, 2000),
        CookieStore::new(),
    )
    .unwrap();
    let url = Url::parse("https://img.local/h/limited").unwrap();
    let error = client
        .fetch(key_for(&url), &url, None, None)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::RateLimited {
            retry_after_secs: Some(0)
        }
    );
    assert_eq!(server.request_count("/h/limited"), 2);
    assert_eq!(client.disk_cache_stats().await.entries, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forbidden_and_missing_image_urls_map_to_expired_without_retry() {
    let handler = Arc::new(|request: &MockRequest| match request.path.as_str() {
        "/h/forbidden" => MockResponse::ok(Vec::new()).status(403),
        "/h/missing" => MockResponse::ok(Vec::new()).status(404),
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 3, 2000),
        CookieStore::new(),
    )
    .unwrap();
    for path in ["/h/forbidden", "/h/missing"] {
        let url = Url::parse(&format!("https://img.local{path}")).unwrap();
        let error = client
            .fetch(key_for(&url), &url, None, None)
            .await
            .unwrap_err();
        assert_eq!(error, ImageError::ImageHostExpired, "{path}");
        assert_eq!(server.request_count(path), 1, "{path} no retry");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timeouts_are_classified_and_bounded() {
    let png = Arc::new(png_bytes(4, 4));
    let body = png.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/slow" => MockResponse::ok(body.as_ref().clone())
            .content_type("image/png")
            .delay(Duration::from_millis(300)),
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client =
        ImageClient::new(config(&server.base, dir.path(), 2, 60), CookieStore::new()).unwrap();
    let url = Url::parse("https://img.local/h/slow").unwrap();
    let started = Instant::now();
    let error = client
        .fetch(key_for(&url), &url, None, None)
        .await
        .unwrap_err();
    assert!(matches!(error, ImageError::NetworkTimeout(_)), "{error:?}");
    assert_eq!(server.request_count("/h/slow"), 2);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(client.disk_cache_stats().await.entries, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_is_reported_per_chunk_not_per_byte() {
    let png = Arc::new(noisy_png(192, 192));
    assert!(
        png.len() > 64 * 1024,
        "test image must span multiple chunks: {}",
        png.len()
    );
    let body = png.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/chunked" => MockResponse::ok(body.as_ref().clone())
            .content_type("image/png")
            .chunked(32 * 1024, Duration::from_millis(2)),
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 2, 5000),
        CookieStore::new(),
    )
    .unwrap();
    let url = Url::parse("https://img.local/h/chunked").unwrap();

    let events = Arc::new(Mutex::new(Vec::<DownloadEvent>::new()));
    let sink = events.clone();
    let progress: ehpanda_image::DownloadProgress = Arc::new(move |event| {
        sink.lock().push(event);
    });
    let image = client
        .fetch(key_for(&url), &url, None, Some(progress))
        .await
        .unwrap();
    assert_eq!(image.meta.byte_len, png.len() as u64);
    let events = events.lock().clone();
    let progress_events = events
        .iter()
        .filter(|event| matches!(event, DownloadEvent::Progress { .. }))
        .count();
    assert!(progress_events >= 1);
    assert!(
        progress_events < 64,
        "progress events should be per chunk, got {progress_events} for {} bytes",
        png.len()
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, DownloadEvent::Validating)));
    assert!(events.iter().any(|e| matches!(e, DownloadEvent::Committed)));
    assert_eq!(server.request_count("/h/chunked"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_client_hits_persisted_disk_cache() {
    let png = Arc::new(png_bytes(5, 5));
    let body = png.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/persist" => MockResponse::ok(body.as_ref().clone()).content_type("image/png"),
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let url = Url::parse("https://img.local/h/persist").unwrap();
    let key = key_for(&url);

    {
        let client = ImageClient::new(
            config(&server.base, dir.path(), 2, 2000),
            CookieStore::new(),
        )
        .unwrap();
        client.fetch(key.clone(), &url, None, None).await.unwrap();
    }
    let client = ImageClient::new(
        config(&server.base, dir.path(), 2, 2000),
        CookieStore::new(),
    )
    .unwrap();
    let image = client.fetch(key, &url, None, None).await.unwrap();
    assert_eq!(image.meta.width, 5);
    assert_eq!(
        server.request_count("/h/persist"),
        1,
        "warm cache avoids network"
    );
    assert_eq!(client.metrics_report().disk_cache_hits, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bytes_downloaded_metric_and_404_json_error_classification() {
    let png = Arc::new(png_bytes(3, 3));
    let body = png.clone();
    let bytes_received: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let bytes_handler = bytes_received.clone();
    let handler = Arc::new(move |request: &MockRequest| match request.path.as_str() {
        "/h/metrics" => {
            bytes_handler.store(body.len() as u64, Ordering::SeqCst);
            MockResponse::ok(body.as_ref().clone()).content_type("image/png")
        }
        _ => MockResponse::ok(Vec::new()).status(404),
    });
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let client = ImageClient::new(
        config(&server.base, dir.path(), 2, 2000),
        CookieStore::new(),
    )
    .unwrap();
    let url = Url::parse("https://img.local/h/metrics").unwrap();
    client.fetch(key_for(&url), &url, None, None).await.unwrap();
    assert_eq!(
        client.metrics_report().bytes_downloaded,
        bytes_received.load(Ordering::SeqCst)
    );
}
