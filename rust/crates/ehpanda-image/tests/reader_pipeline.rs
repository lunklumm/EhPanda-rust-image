mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ehpanda_core::client::ClientConfig;
use ehpanda_core::cookies::CookieStore;
use ehpanda_core::{EhClient, GalleryHost};
use ehpanda_image::cache::CacheConfig;
use ehpanda_image::download::{ImageClient, ImageClientConfig};
use ehpanda_image::error::ReaderError;
use ehpanda_image::reader::{Reader, ReaderConfig, ReaderGallery};
use ehpanda_image::PageStatus;
use image::{DynamicImage, Rgba, RgbaImage};
use support::{MockRequest, MockResponse, MockServer};
use url::Url;

const GID: &str = "3103480";
const TOKEN: &str = "token";

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let image = RgbaImage::from_fn(width, height, |x, y| {
        Rgba([(x * 5) as u8, (y * 11) as u8, 200, 255])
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

fn thumbnails_html(count: u32) -> String {
    let mut anchors = String::new();
    for page in 1..=count {
        anchors.push_str(&format!(
            r#"<a href="https://e-hentai.org/s/abc/{page}"><div title="Page {page}: p{page}.jpg" style="width:100px;height:145px;background:transparent url(https://img.local/thumb-{page}.jpg) -0px 0 no-repeat"></div></a>"#
        ));
    }
    format!(
        r#"<html><body><div id="gdt">{anchors}</div><p class="gpc">Showing 1 - {count} of {count} results</p></body></html>"#
    )
}

fn image_page_html(image_url: &str) -> String {
    format!(r#"<html><body><div id="i3"><img src="{image_url}"></div></body></html>"#)
}

fn core_config(base: &Url, attempts: u32) -> ClientConfig {
    ClientConfig {
        base_url_override: Some(base.clone()),
        max_attempts: attempts,
        retry_base_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(50),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(5),
        ..ClientConfig::default()
    }
}

fn image_config(base: &Url, root: &std::path::Path, attempts: u32) -> ImageClientConfig {
    ImageClientConfig {
        base_url_override: Some(base.clone()),
        max_attempts: attempts,
        retry_base_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(50),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(5),
        cache: CacheConfig {
            root: root.to_path_buf(),
            disk_max_bytes: 128 * 1024 * 1024,
            disk_ttl: Duration::from_secs(3600),
            verify_hash_on_read: true,
            memory_decoded_max_bytes: 128 * 1024 * 1024,
        },
        ..ImageClientConfig::default()
    }
}

fn reader_config(ahead: u32, behind: u32, concurrency: usize) -> ReaderConfig {
    ReaderConfig {
        prefetch_ahead: ahead,
        prefetch_behind: behind,
        prefetch_concurrency: concurrency,
        default_batch_pages: 40,
        resolve_url_ttl: Duration::from_secs(300),
    }
}

fn build_reader(
    base: &Url,
    cache_root: &std::path::Path,
    page_count: u32,
    preview_config: Option<ehpanda_core::PreviewConfig>,
    config: ReaderConfig,
    core_attempts: u32,
) -> Arc<Reader> {
    let api = EhClient::new(GalleryHost::Ehentai, core_config(base, core_attempts)).unwrap();
    let cookies: CookieStore = api.cookies();
    let images = ImageClient::new(image_config(base, cache_root, 3), cookies).unwrap();
    let gallery = ReaderGallery {
        gid: GID.to_string(),
        gallery_url: Url::parse(&format!("https://e-hentai.org/g/{GID}/{TOKEN}/")).unwrap(),
        page_count,
        preview_config,
    };
    Reader::new(api, images, gallery, config)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn current_page_is_not_blocked_by_slow_sibling_resolutions() {
    let png = Arc::new(png_bytes(6, 6));
    let thumbnails = Arc::new(thumbnails_html(40));
    let handler = {
        let png = png.clone();
        let thumbnails = thumbnails.clone();
        Arc::new(move |request: &MockRequest| match request.path.as_str() {
            "/g/3103480/token/" => {
                MockResponse::ok(thumbnails.as_bytes().to_vec()).content_type("text/html")
            }
            "/s/abc/1" => {
                MockResponse::ok(image_page_html("https://img.local/h/1.jpg").into_bytes())
                    .content_type("text/html")
            }
            path if path.starts_with("/s/abc/") => {
                let page = path.rsplit('/').next().unwrap();
                MockResponse::ok(
                    image_page_html(&format!("https://img.local/h/{page}.jpg")).into_bytes(),
                )
                .content_type("text/html")
                .delay(Duration::from_millis(600))
            }
            path if path.starts_with("/h/") => {
                MockResponse::ok(png.as_ref().clone()).content_type("image/png")
            }
            _ => MockResponse::ok(Vec::new()).status(404),
        })
    };
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let reader = build_reader(
        &server.base,
        dir.path(),
        40,
        Some(ehpanda_core::PreviewConfig {
            rows: 4,
            large: false,
        }),
        reader_config(2, 0, 1),
        3,
    );

    reader.set_viewport(1);
    let started = Instant::now();
    let page_one = reader.request_page(1).await.expect("page 1 ready");
    let elapsed = started.elapsed();
    assert_eq!(page_one.meta.width, 6);
    assert!(
        elapsed < Duration::from_millis(300),
        "page 1 waited {elapsed:?} for a 600ms sibling /s/ page"
    );
    assert!(
        !reader.status(2).is_ready(),
        "slow sibling must still be pending when page 1 is shown"
    );

    // The slow sibling still completes on its own (no batch barrier), and the
    // reader can foreground it later.
    let page_two = reader.request_page(2).await.expect("page 2 ready");
    assert_eq!(page_two.meta.width, 6);
    assert!(reader.status(2).is_ready());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_prefetch_and_foreground_requests_issue_one_download() {
    let png = Arc::new(png_bytes(4, 4));
    let thumbnails = Arc::new(thumbnails_html(10));
    let handler = {
        let png = png.clone();
        let thumbnails = thumbnails.clone();
        Arc::new(move |request: &MockRequest| match request.path.as_str() {
            "/g/3103480/token/" => {
                MockResponse::ok(thumbnails.as_bytes().to_vec()).content_type("text/html")
            }
            path if path.starts_with("/s/abc/") => {
                let page = path.rsplit('/').next().unwrap();
                MockResponse::ok(
                    image_page_html(&format!("https://img.local/h/{page}.jpg")).into_bytes(),
                )
                .content_type("text/html")
                .delay(Duration::from_millis(40))
            }
            path if path.starts_with("/h/") => MockResponse::ok(png.as_ref().clone())
                .content_type("image/png")
                .delay(Duration::from_millis(20)),
            _ => MockResponse::ok(Vec::new()).status(404),
        })
    };
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let reader = build_reader(
        &server.base,
        dir.path(),
        10,
        Some(ehpanda_core::PreviewConfig {
            rows: 4,
            large: false,
        }),
        reader_config(1, 0, 2),
        3,
    );

    reader.set_viewport(1);
    // Page 2 already has a prefetch job; four foreground callers join it.
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let reader = reader.clone();
        tasks.push(tokio::spawn(async move { reader.request_page(2).await }));
    }
    for task in tasks {
        task.await.unwrap().expect("page 2 ready");
    }
    assert_eq!(
        server.request_count("/s/abc/2"),
        1,
        "one /s/ resolution per page"
    );
    assert_eq!(
        server.request_count("/h/2.jpg"),
        1,
        "overlapping prefetch/foreground must download once"
    );
    // A later request hits the Ready slot / disk cache, still no new request.
    reader.request_page(2).await.unwrap();
    assert_eq!(server.request_count("/h/2.jpg"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaving_the_viewport_cancels_prefetch_but_not_the_current_page() {
    let png = Arc::new(png_bytes(3, 3));
    let thumbnails = Arc::new(thumbnails_html(40));
    let handler = {
        let png = png.clone();
        let thumbnails = thumbnails.clone();
        Arc::new(move |request: &MockRequest| match request.path.as_str() {
            "/g/3103480/token/" => {
                MockResponse::ok(thumbnails.as_bytes().to_vec()).content_type("text/html")
            }
            "/s/abc/40" => {
                MockResponse::ok(image_page_html("https://img.local/h/40.jpg").into_bytes())
                    .content_type("text/html")
            }
            path if path.starts_with("/s/abc/") => {
                let page = path.rsplit('/').next().unwrap();
                MockResponse::ok(
                    image_page_html(&format!("https://img.local/h/{page}.jpg")).into_bytes(),
                )
                .content_type("text/html")
                .delay(Duration::from_millis(400))
            }
            path if path.starts_with("/h/") => {
                MockResponse::ok(png.as_ref().clone()).content_type("image/png")
            }
            _ => MockResponse::ok(Vec::new()).status(404),
        })
    };
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let reader = build_reader(
        &server.base,
        dir.path(),
        40,
        Some(ehpanda_core::PreviewConfig {
            rows: 4,
            large: false,
        }),
        reader_config(2, 0, 1),
        3,
    );

    reader.set_viewport(1);
    tokio::time::sleep(Duration::from_millis(20)).await;
    reader.set_viewport(40);
    assert!(
        matches!(reader.status(2), PageStatus::Cancelled)
            || matches!(reader.status(3), PageStatus::Cancelled),
        "stale prefetch pages must be cancelled: {:?} / {:?}",
        reader.status(2),
        reader.status(3)
    );
    assert!(reader.metrics_report().prefetch_cancelled >= 1);

    let page = reader.request_page(40).await.expect("current page loads");
    assert_eq!(page.meta.width, 3);
    assert!(reader.status(40).is_ready());
    assert!(
        !matches!(reader.status(40), PageStatus::Cancelled),
        "the current page must never be cancelled"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expired_image_url_re_resolves_once_and_recovers() {
    let png = Arc::new(png_bytes(2, 2));
    let thumbnails = Arc::new(thumbnails_html(8));
    let s5_calls = Arc::new(AtomicUsize::new(0));
    let s5_calls_handler = s5_calls.clone();
    let handler = {
        let png = png.clone();
        let thumbnails = thumbnails.clone();
        Arc::new(move |request: &MockRequest| match request.path.as_str() {
            "/g/3103480/token/" => {
                MockResponse::ok(thumbnails.as_bytes().to_vec()).content_type("text/html")
            }
            "/s/abc/5" => {
                let n = s5_calls_handler.fetch_add(1, Ordering::SeqCst);
                let image = if n == 0 {
                    "https://img.local/h/expired.jpg"
                } else {
                    "https://img.local/h/5.jpg"
                };
                MockResponse::ok(image_page_html(image).into_bytes()).content_type("text/html")
            }
            "/s/abc/1" | "/s/abc/2" | "/s/abc/3" | "/s/abc/4" => {
                let page = request.path.rsplit('/').next().unwrap();
                MockResponse::ok(
                    image_page_html(&format!("https://img.local/h/{page}.jpg")).into_bytes(),
                )
                .content_type("text/html")
            }
            "/h/expired.jpg" => MockResponse::ok(Vec::new()).status(403),
            path if path.starts_with("/h/") => {
                MockResponse::ok(png.as_ref().clone()).content_type("image/png")
            }
            _ => MockResponse::ok(Vec::new()).status(404),
        })
    };
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let reader = build_reader(
        &server.base,
        dir.path(),
        8,
        Some(ehpanda_core::PreviewConfig {
            rows: 4,
            large: false,
        }),
        reader_config(0, 0, 1),
        3,
    );

    let image = reader.request_page(5).await.expect("refreshed page loads");
    assert_eq!(image.meta.width, 2);
    assert_eq!(s5_calls.load(Ordering::SeqCst), 2, "/s/ resolved once more");
    assert_eq!(server.request_count("/h/expired.jpg"), 1);
    assert_eq!(server.request_count("/h/5.jpg"), 1);
    assert!(reader.metrics_report().recovered_failures >= 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_then_warm_cache_skips_image_download() {
    let png = Arc::new(png_bytes(5, 5));
    let thumbnails = Arc::new(thumbnails_html(4));
    let handler = {
        let png = png.clone();
        let thumbnails = thumbnails.clone();
        Arc::new(move |request: &MockRequest| match request.path.as_str() {
            "/g/3103480/token/" => {
                MockResponse::ok(thumbnails.as_bytes().to_vec()).content_type("text/html")
            }
            path if path.starts_with("/s/abc/") => {
                let page = path.rsplit('/').next().unwrap();
                MockResponse::ok(
                    image_page_html(&format!("https://img.local/h/{page}.jpg")).into_bytes(),
                )
                .content_type("text/html")
            }
            path if path.starts_with("/h/") => {
                MockResponse::ok(png.as_ref().clone()).content_type("image/png")
            }
            _ => MockResponse::ok(Vec::new()).status(404),
        })
    };
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let preview = Some(ehpanda_core::PreviewConfig {
        rows: 4,
        large: false,
    });
    {
        let reader = build_reader(
            &server.base,
            dir.path(),
            4,
            preview,
            reader_config(0, 0, 1),
            3,
        );
        reader.request_page(1).await.unwrap();
    }
    assert_eq!(server.request_count("/h/1.jpg"), 1);

    let reader = build_reader(
        &server.base,
        dir.path(),
        4,
        preview,
        reader_config(0, 0, 1),
        3,
    );
    let image = reader.request_page(1).await.unwrap();
    assert_eq!(image.meta.width, 5);
    assert_eq!(
        server.request_count("/h/1.jpg"),
        1,
        "warm disk cache avoids redownloading the image"
    );
    assert!(reader.image_client_stats().await.metrics.disk_cache_hits >= 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failures_are_classified_then_manual_retry_recovers() {
    let png = Arc::new(png_bytes(4, 4));
    let thumbnails = Arc::new(thumbnails_html(10));
    let failing = Arc::new(AtomicBool::new(true));
    let failing_handler = failing.clone();
    let handler = {
        let png = png.clone();
        let thumbnails = thumbnails.clone();
        Arc::new(move |request: &MockRequest| match request.path.as_str() {
            "/g/3103480/token/" => {
                MockResponse::ok(thumbnails.as_bytes().to_vec()).content_type("text/html")
            }
            "/s/abc/7" => {
                if failing_handler.load(Ordering::SeqCst) {
                    MockResponse::ok(Vec::new()).status(404)
                } else {
                    MockResponse::ok(image_page_html("https://img.local/h/7.jpg").into_bytes())
                        .content_type("text/html")
                }
            }
            "/s/abc/8" => MockResponse::ok(Vec::new()).status(500),
            "/s/abc/9" => MockResponse::ok(Vec::new())
                .content_type("text/html")
                .delay(Duration::from_millis(10)),
            path if path.starts_with("/h/") => {
                MockResponse::ok(png.as_ref().clone()).content_type("image/png")
            }
            _ => MockResponse::ok(Vec::new()).status(404),
        })
    };
    let server = MockServer::start(handler).await;
    let dir = tempfile::tempdir().unwrap();
    let preview = Some(ehpanda_core::PreviewConfig {
        rows: 4,
        large: false,
    });
    let reader = build_reader(
        &server.base,
        dir.path(),
        10,
        preview,
        reader_config(0, 0, 1),
        2,
    );

    let error = reader.request_page(7).await.unwrap_err();
    assert!(
        matches!(
            error,
            ReaderError::Image(ehpanda_image::ImageError::NotFound)
        ),
        "unexpected error: {error:?}"
    );
    assert!(matches!(reader.status(7), PageStatus::Failed(_)));

    let error = reader.request_page(8).await.unwrap_err();
    assert!(
        matches!(
            error,
            ReaderError::Image(ehpanda_image::ImageError::HttpStatus(500))
        ),
        "unexpected error: {error:?}"
    );
    assert_eq!(
        server.request_count("/s/abc/8"),
        2,
        "EhClient retries 5xx max_attempts times"
    );

    failing.store(false, Ordering::SeqCst);
    assert!(reader.retry(7));
    let image = reader.request_page(7).await.expect("manual retry recovers");
    assert_eq!(image.meta.width, 4);
    let report = reader.metrics_report();
    assert!(report.pages_failed >= 2);
    assert!(report.retries >= 1);
    assert!(report.recovered_failures >= 1);
    assert!(reader.status(9).label_zh() == "等待中");
}
