//! Record/Check: HTTP client wiring against recorded HTML fixtures.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ehpanda_core::client::ClientConfig;
use ehpanda_core::{EhClient, GalleryHost};
use parking_lot::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

async fn start_fixture_server() -> (Url, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state_requests = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let requests = state_requests.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) => return,
                        Ok(n) => {
                            buffer.extend_from_slice(&chunk[..n]);
                            if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => return,
                    }
                }
                let head = String::from_utf8_lossy(&buffer);
                let target = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let path = target.split('?').next().unwrap_or("/").to_string();
                requests.lock().push(path.clone());

                let body = match path.as_str() {
                    "/" => include_str!("../../../tests/fixtures/html/FrontPageCompactList.html"),
                    "/g/2725078/baseline/" => {
                        include_str!("../../../tests/fixtures/html/GalleryDetail.html")
                    }
                    "/s/abc/1" => {
                        include_str!("../../../tests/fixtures/html/GalleryNormalImageURL.html")
                    }
                    _ => "<html><body>Gallery not found.</body></html>",
                };
                let status = if path.starts_with("/g/") || path == "/" || path.starts_with("/s/") {
                    200
                } else {
                    404
                };
                let mut out = Vec::new();
                out.extend_from_slice(format!("HTTP/1.1 {status} X\r\n").as_bytes());
                out.extend_from_slice(b"Content-Type: text/html; charset=utf-8\r\n");
                out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
                out.extend_from_slice(b"Connection: close\r\n\r\n");
                out.extend_from_slice(body.as_bytes());
                let _ = socket.write_all(&out).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    let base = Url::parse(&format!("http://{addr}/")).unwrap();
    (base, requests)
}

fn config(base: Url) -> ClientConfig {
    ClientConfig {
        base_url_override: Some(base),
        max_attempts: 2,
        retry_base_delay: Duration::from_millis(5),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(5),
        ..ClientConfig::default()
    }
}

#[tokio::test]
async fn list_detail_and_image_page_wiring_against_recorded_html() {
    let (base, requests) = start_fixture_server().await;
    let client = EhClient::new(GalleryHost::Ehentai, config(base)).unwrap();

    let list = client
        .fetch_front_page(&Default::default(), None)
        .await
        .unwrap();
    assert_eq!(list.galleries.len(), 100);
    assert_eq!(list.page_number.current, 0);
    assert!(list.page_number.has_next_page());

    let gallery_url = Url::parse("https://e-hentai.org/g/2725078/baseline/").unwrap();
    let detail = client
        .fetch_gallery_detail("2725078", &gallery_url)
        .await
        .unwrap();
    assert_eq!(detail.detail.title, "[Artist] mks");
    assert_eq!(detail.detail.page_count, 156);
    assert_eq!(detail.detail.uploader, "Pokom");
    assert_eq!(detail.state.preview_urls.len(), 40);
    assert_eq!(detail.state.tags.len(), 1);
    assert_eq!(
        detail
            .gallery_url
            .as_ref()
            .map(|url| url.path().to_string())
            .as_deref(),
        Some("/g/2725078/baseline/")
    );

    let page_url = Url::parse("https://e-hentai.org/s/abc/1").unwrap();
    let image = client.fetch_image_page(&page_url, 1).await.unwrap();
    assert!(image
        .image_url
        .as_str()
        .contains("keystamp=1694132700-fd778f8260"));

    let recorded = requests.lock().clone();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for path in &recorded {
        *counts.entry(path.as_str()).or_insert(0) += 1;
    }
    assert_eq!(counts.get("/").copied(), Some(1));
    assert_eq!(counts.get("/g/2725078/baseline/").copied(), Some(1));
    assert_eq!(counts.get("/s/abc/1").copied(), Some(1));

    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::SET_COOKIE,
        "ipb_member_id=1; Path=/".parse().unwrap(),
    );
    let pairs = ehpanda_core::client::credential_pairs(&headers);
    assert_eq!(pairs, vec![("ipb_member_id".to_string(), "1".to_string())]);
}
