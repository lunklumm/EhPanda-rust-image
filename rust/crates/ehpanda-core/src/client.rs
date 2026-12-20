use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, ACCEPT, RETRY_AFTER, SET_COOKIE};
use reqwest::Method;
use scraper::Html;
use serde_json::json;
use url::Url;

use crate::cookies::CookieStore;
use crate::error::EhError;
use crate::filter::Filter;
use crate::models::{
    FavoritesGalleriesResult, FavoritesSortOrder, Gallery, GalleryDetailResponse, GalleryHost,
    GalleryListResult, MPVImageInfo, MPVImageList, NormalImageInfo, PageNumber,
};
use crate::parser;
use crate::urls;

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub user_agent: String,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    /// Total attempts including the first one.  Swift retries GETs four times.
    pub max_attempts: u32,
    pub retry_base_delay: Duration,
    /// Upper bound applied to a server-provided `Retry-After` value.
    pub max_retry_after: Duration,
    /// Test/benchmark hook: rewrites every e-hentai/exhentai host to this base.
    pub base_url_override: Option<Url>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) EhPanda-RS/0.1".to_string(),
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            max_attempts: 4,
            retry_base_delay: Duration::from_millis(300),
            max_retry_after: Duration::from_secs(30),
            base_url_override: None,
        }
    }
}

#[derive(Debug)]
pub struct HttpOutcome {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

#[derive(Clone)]
enum RequestBody<'a> {
    None,
    Form(&'a [(String, String)]),
    Json(&'a serde_json::Value),
}

#[derive(Clone)]
pub struct EhClient {
    host: GalleryHost,
    config: ClientConfig,
    cookies: CookieStore,
    http: reqwest::Client,
}

impl EhClient {
    pub fn new(host: GalleryHost, config: ClientConfig) -> Result<Self, EhError> {
        let cookies = CookieStore::new();
        let http = build_http_client(&config, Some(cookies.provider()))?;
        Ok(Self {
            host,
            config,
            cookies,
            http,
        })
    }

    pub fn with_cookies(
        host: GalleryHost,
        config: ClientConfig,
        cookies: CookieStore,
    ) -> Result<Self, EhError> {
        let http = build_http_client(&config, Some(cookies.provider()))?;
        Ok(Self {
            host,
            config,
            cookies,
            http,
        })
    }

    pub fn host(&self) -> GalleryHost {
        self.host
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    pub fn cookies(&self) -> CookieStore {
        self.cookies.clone()
    }

    pub fn user_agent(&self) -> &str {
        &self.config.user_agent
    }

    /// Rewrites e-hentai/exhentai hosts to the configured override base while
    /// preserving path, query and fragment.
    pub fn rewrite_url(&self, url: &Url) -> Url {
        let Some(base) = &self.config.base_url_override else {
            return url.clone();
        };
        let Some(host) = url.host_str() else {
            return url.clone();
        };
        let lower = host.to_ascii_lowercase();
        let is_gallery_host = lower == "e-hentai.org"
            || lower == "exhentai.org"
            || lower.ends_with(".e-hentai.org")
            || lower.ends_with(".exhentai.org")
            || lower.ends_with("ehgt.org")
            || lower.ends_with(".hath.network");
        if !is_gallery_host {
            return url.clone();
        }
        let Some(base_host) = base.host_str() else {
            return url.clone();
        };
        let mut rewritten = url.clone();
        let _ = rewritten.set_scheme(base.scheme());
        let _ = rewritten.set_host(Some(base_host));
        let _ = rewritten.set_port(base.port());
        let prefix = base.path().trim_end_matches('/');
        if !prefix.is_empty() {
            let path = format!("{prefix}{}", url.path());
            rewritten.set_path(&path);
        }
        rewritten
    }

    fn api_url(&self) -> Url {
        self.rewrite_url(&self.host.api_url())
    }

    fn api_key_url_override(&self) -> bool {
        self.config.base_url_override.is_some()
    }

    fn retry_delay(&self, attempt: u32, retry_after: Option<u64>) -> Duration {
        if let Some(secs) = retry_after {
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

    async fn send_with(
        &self,
        client: &reqwest::Client,
        method: Method,
        url: &Url,
        body: RequestBody<'_>,
        attempts_override: Option<u32>,
    ) -> Result<HttpOutcome, EhError> {
        let attempts = attempts_override.unwrap_or(self.config.max_attempts).max(1);
        let final_url = self.rewrite_url(url);
        let mut last_error = EhError::Unknown("request did not run".into());

        for attempt in 0..attempts {
            let mut request = client.request(method.clone(), final_url.clone()).header(
                ACCEPT,
                "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8",
            );
            match &body {
                RequestBody::None => {}
                RequestBody::Form(form) => {
                    let encoded = url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                        .finish();
                    request = request
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .body(encoded);
                }
                RequestBody::Json(value) => {
                    request = request.json(value);
                }
            }

            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    let classified = classify_reqwest_error(&error);
                    let retryable =
                        matches!(classified, EhError::NetworkTimeout(_) | EhError::Network(_));
                    last_error = classified;
                    if retryable && attempt + 1 < attempts {
                        tokio::time::sleep(self.retry_delay(attempt, None)).await;
                        continue;
                    }
                    return Err(last_error);
                }
            };

            let status = response.status();
            let headers = response.headers().clone();

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let retry_after = headers
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok());
                last_error = EhError::RateLimited {
                    retry_after_secs: retry_after,
                };
                if attempt + 1 < attempts {
                    tokio::time::sleep(self.retry_delay(attempt, retry_after)).await;
                    continue;
                }
                return Err(last_error);
            }

            if status.is_server_error() {
                last_error = EhError::HttpStatus(status.as_u16());
                if attempt + 1 < attempts {
                    tokio::time::sleep(self.retry_delay(attempt, None)).await;
                    continue;
                }
                return Err(last_error);
            }

            let body_bytes = match response.bytes().await {
                Ok(bytes) => bytes.to_vec(),
                Err(error) => {
                    let classified = classify_reqwest_error(&error);
                    last_error = classified;
                    if attempt + 1 < attempts {
                        tokio::time::sleep(self.retry_delay(attempt, None)).await;
                        continue;
                    }
                    return Err(last_error);
                }
            };

            if status == reqwest::StatusCode::FORBIDDEN {
                let mitigated = headers
                    .get("cf-mitigated")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.eq_ignore_ascii_case("challenge"))
                    .unwrap_or(false);
                if mitigated {
                    return Err(EhError::CloudflareChallenge);
                }
                let text = String::from_utf8_lossy(&body_bytes);
                if let Some(site_error) = parser::parse_response_error_content(&text) {
                    return Err(site_error);
                }
                return Err(EhError::HttpStatus(403));
            }
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(EhError::AuthRequired);
            }
            if status == reqwest::StatusCode::NOT_FOUND {
                let text = String::from_utf8_lossy(&body_bytes);
                if let Some(site_error) = parser::parse_response_error_content(&text) {
                    return Err(site_error);
                }
                return Err(EhError::NotFound);
            }
            if !status.is_success() {
                return Err(EhError::HttpStatus(status.as_u16()));
            }

            return Ok(HttpOutcome {
                status: status.as_u16(),
                headers,
                body: body_bytes,
            });
        }
        Err(last_error)
    }

    async fn get_bytes(&self, url: &Url) -> Result<HttpOutcome, EhError> {
        self.send_with(&self.http, Method::GET, url, RequestBody::None, None)
            .await
    }

    async fn get_text(&self, url: &Url) -> Result<String, EhError> {
        let outcome = self.get_bytes(url).await?;
        Ok(String::from_utf8_lossy(&outcome.body).to_string())
    }

    fn parse_html_with_site_error<T>(
        &self,
        html: &str,
        parse: impl FnOnce(&Html) -> Result<T, EhError>,
    ) -> Result<T, EhError> {
        let doc = Html::parse_document(html);
        match parse(&doc) {
            Ok(value) => Ok(value),
            Err(error) => Err(parser::parse_response_error(&doc).unwrap_or(error)),
        }
    }

    async fn galleries_result(&self, url: &Url) -> Result<GalleryListResult, EhError> {
        let html = self.get_text(url).await?;
        let doc = Html::parse_document(&html);
        match parser::parse_galleries_document(&doc) {
            Ok(galleries) => Ok(GalleryListResult {
                page_number: parser::parse_page_number(&doc),
                date_seek_navigation: parser::parse_date_seek_navigation(
                    &doc,
                    &self.host.base_url(),
                ),
                galleries,
            }),
            Err(error) => Err(parser::parse_response_error(&doc).unwrap_or(error)),
        }
    }

    pub async fn fetch_search(
        &self,
        keyword: &str,
        filter: &Filter,
        cursor: Option<&str>,
    ) -> Result<GalleryListResult, EhError> {
        let url = match cursor {
            Some(cursor) => urls::more_search_list_url(self.host, keyword, filter, cursor),
            None => urls::search_list_url(self.host, keyword, filter),
        };
        self.galleries_result(&url).await
    }

    pub async fn fetch_front_page(
        &self,
        filter: &Filter,
        cursor: Option<&str>,
    ) -> Result<GalleryListResult, EhError> {
        let url = match cursor {
            Some(cursor) => urls::more_front_page_list_url(self.host, filter, cursor),
            None => urls::front_page_list_url(self.host, filter),
        };
        self.galleries_result(&url).await
    }

    pub async fn fetch_popular(&self, filter: &Filter) -> Result<Vec<Gallery>, EhError> {
        let url = urls::popular_list_url(self.host, filter);
        Ok(self.galleries_result(&url).await?.galleries)
    }

    pub async fn fetch_watched(
        &self,
        filter: &Filter,
        keyword: &str,
        cursor: Option<&str>,
    ) -> Result<GalleryListResult, EhError> {
        let url = match cursor {
            Some(cursor) => urls::more_watched_list_url(self.host, filter, cursor, keyword),
            None => urls::watched_list_url(self.host, filter, keyword),
        };
        self.galleries_result(&url).await
    }

    pub async fn fetch_favorites(
        &self,
        fav_index: i32,
        keyword: &str,
        sort_order: Option<FavoritesSortOrder>,
        cursor: Option<&str>,
    ) -> Result<FavoritesGalleriesResult, EhError> {
        let url = match cursor {
            Some(cursor) => urls::more_favorites_list_url(self.host, fav_index, cursor, keyword),
            None => urls::favorites_list_url(self.host, fav_index, keyword, sort_order),
        };
        let html = self.get_text(&url).await?;
        let doc = Html::parse_document(&html);
        match parser::parse_galleries_document(&doc) {
            Ok(galleries) => Ok(FavoritesGalleriesResult {
                page_number: parser::parse_page_number(&doc),
                date_seek_navigation: parser::parse_date_seek_navigation(
                    &doc,
                    &self.host.base_url(),
                ),
                sort_order: parser::parse_favorites_sort_order(&doc),
                galleries,
            }),
            Err(error) => Err(parser::parse_response_error(&doc).unwrap_or(error)),
        }
    }

    pub async fn fetch_toplists(
        &self,
        cat_index: u32,
        page_num: Option<u32>,
    ) -> Result<(PageNumber, Vec<Gallery>), EhError> {
        let url = urls::toplists_list_url(self.host, cat_index, page_num);
        let html = self.get_text(&url).await?;
        let doc = Html::parse_document(&html);
        match parser::parse_galleries_document(&doc) {
            Ok(galleries) => Ok((parser::parse_page_number(&doc), galleries)),
            Err(error) => Err(parser::parse_response_error(&doc).unwrap_or(error)),
        }
    }

    pub async fn fetch_date_seek(&self, url: &Url) -> Result<GalleryListResult, EhError> {
        self.galleries_result(url).await
    }

    pub async fn fetch_gallery_detail(
        &self,
        gid: &str,
        gallery_url: &Url,
    ) -> Result<GalleryDetailResponse, EhError> {
        let url = urls::gallery_detail_url(gallery_url);
        let html = self.get_text(&url).await?;
        self.parse_html_with_site_error(&html, |doc| {
            let (detail, state) = parser::parse_gallery_detail_document(doc, gid)?;
            Ok(GalleryDetailResponse {
                detail,
                state,
                api_key: parser::parse_api_key(doc),
                gallery_url: parser::parse_gallery_url(doc).or_else(|| Some(gallery_url.clone())),
            })
        })
    }

    pub async fn fetch_thumbnail_urls(
        &self,
        gallery_url: &Url,
        batch_page: u32,
    ) -> Result<BTreeMap<u32, Url>, EhError> {
        let url = urls::detail_page_url(gallery_url, batch_page);
        let html = self.get_text(&url).await?;
        self.parse_html_with_site_error(&html, parser::parse_thumbnail_urls_document)
    }

    pub async fn fetch_preview_urls(
        &self,
        gallery_url: &Url,
        batch_page: u32,
    ) -> Result<BTreeMap<u32, Url>, EhError> {
        let url = urls::detail_page_url(gallery_url, batch_page);
        let html = self.get_text(&url).await?;
        self.parse_html_with_site_error(&html, parser::parse_preview_urls_document)
    }

    pub async fn fetch_image_page(
        &self,
        page_url: &Url,
        page_index: u32,
    ) -> Result<NormalImageInfo, EhError> {
        let html = self.get_text(page_url).await?;
        self.parse_html_with_site_error(&html, |doc| {
            parser::parse_gallery_normal_image_url(doc, page_index)
        })
    }

    pub async fn fetch_mpv_keys(&self, mpv_url: &Url) -> Result<MPVImageList, EhError> {
        let html = self.get_text(mpv_url).await?;
        self.parse_html_with_site_error(&html, parser::parse_mpv_keys)
    }

    /// `imagedispatch`: asks the API for the image URL of one MPV page.
    pub async fn fetch_mpv_image_url(
        &self,
        gid: u32,
        page: u32,
        mpv_key: &str,
        mpv_image_key: &str,
        skip_server_identifier: Option<&str>,
    ) -> Result<MPVImageInfo, EhError> {
        let mut payload = serde_json::Map::new();
        payload.insert("method".into(), json!("imagedispatch"));
        payload.insert("gid".into(), json!(gid));
        payload.insert("page".into(), json!(page));
        payload.insert("imgkey".into(), json!(mpv_image_key));
        payload.insert("mpvkey".into(), json!(mpv_key));
        if let Some(nl) = skip_server_identifier {
            payload.insert("nl".into(), json!(nl));
        }
        let value = serde_json::Value::Object(payload);
        let api_url = self.api_url();
        let outcome = self
            .send_with(
                &self.http,
                Method::POST,
                &api_url,
                RequestBody::Json(&value),
                None,
            )
            .await?;
        let map: serde_json::Value = serde_json::from_slice(&outcome.body)
            .map_err(|e| EhError::ParseFailed(format!("imagedispatch json: {e}")))?;
        let image_url_string = map
            .get("i")
            .and_then(|v| v.as_str())
            .ok_or_else(|| EhError::ParseFailed("imagedispatch i missing".into()))?;
        let image_url = Url::parse(image_url_string)
            .map_err(|e| EhError::ParseFailed(format!("imagedispatch url: {e}")))?;
        let skip_server_identifier = match map.get("s") {
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
            _ => return Err(EhError::ParseFailed("imagedispatch s missing".into())),
        };
        let original_image_url = map
            .get("lf")
            .and_then(|v| v.as_str())
            .and_then(|lf| self.host.base_url().join(lf.trim_start_matches('/')).ok());
        Ok(MPVImageInfo {
            image_url,
            original_image_url,
            skip_server_identifier,
        })
    }

    /// Forum login.  The exchange runs in a temporary jar so a rejection page's
    /// tombstone cookies cannot clobber a working session; credentials are
    /// copied into the persistent jar only when both auth cookies are present.
    pub async fn login(&self, username: &str, password: &str) -> Result<(), EhError> {
        let login_url = Url::parse("https://forums.e-hentai.org/index.php?act=Login&CODE=01")
            .map_err(|e| EhError::Unknown(e.to_string()))?;
        let temp_cookies = CookieStore::new();
        let login_client = build_http_client(&self.config, Some(temp_cookies.provider()))?;
        let form = vec![
            ("b".to_string(), "d".to_string()),
            ("bt".to_string(), "1-1".to_string()),
            ("CookieDate".to_string(), "1".to_string()),
            ("UserName".to_string(), username.to_string()),
            ("PassWord".to_string(), password.to_string()),
            ("ipb_login_submit".to_string(), "Login!".to_string()),
        ];
        let outcome = self
            .send_with(
                &login_client,
                Method::POST,
                &login_url,
                RequestBody::Form(&form),
                Some(1),
            )
            .await?;
        let content = String::from_utf8_lossy(&outcome.body).to_string();

        if let Some(site_error) = parser::parse_response_error_content(&content) {
            if !matches!(site_error, EhError::AuthRequired) {
                return Err(site_error);
            }
        }
        if parser::login_form_requires_captcha(&content) {
            return Err(EhError::AuthRequired);
        }
        if let Some(message) = parser::parse_login_error_message(&content) {
            return Err(EhError::LoginRejected(Some(message)));
        }

        let forum_url = Url::parse("https://forums.e-hentai.org/index.php")
            .map_err(|e| EhError::Unknown(e.to_string()))?;
        let header = temp_cookies.header_for(&forum_url).unwrap_or_default();
        let mut has_member = false;
        let mut has_pass = false;
        for pair in header.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else {
                continue;
            };
            let name = name.trim();
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if name == "ipb_member_id" {
                has_member = true;
            }
            if name == "ipb_pass_hash" {
                has_pass = true;
            }
            for domain in ["forums.e-hentai.org", "e-hentai.org"] {
                self.cookies.add_cookie(domain, name, value, true);
            }
        }
        if !has_member || !has_pass {
            return Err(EhError::LoginRejected(None));
        }
        self.cookies.copy_auth_to_exhentai();

        // Fetching ExHentai once lets the site mint the `igneous` cookie.
        if let Ok(exhentai) = Url::parse("https://exhentai.org/") {
            let _ = self
                .send_with(&self.http, Method::GET, &exhentai, RequestBody::None, None)
                .await;
        }
        Ok(())
    }

    pub async fn add_favorite(
        &self,
        gid: &str,
        token: &str,
        fav_index: i32,
    ) -> Result<(), EhError> {
        let url = urls::add_favorite_url(self.host, gid, token);
        let form = vec![
            ("favcat".to_string(), fav_index.to_string()),
            ("favnote".to_string(), String::new()),
            ("apply".to_string(), "Add to Favorites".to_string()),
            ("update".to_string(), "1".to_string()),
        ];
        self.send_with(
            &self.http,
            Method::POST,
            &url,
            RequestBody::Form(&form),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn remove_favorite(&self, gid: &str) -> Result<(), EhError> {
        let url = self
            .host
            .base_url()
            .join("favorites.php")
            .map_err(|e| EhError::Unknown(e.to_string()))?;
        let form = vec![
            ("ddact".to_string(), "delete".to_string()),
            ("modifygids[]".to_string(), gid.to_string()),
            ("apply".to_string(), "Apply".to_string()),
        ];
        self.send_with(
            &self.http,
            Method::POST,
            &url,
            RequestBody::Form(&form),
            None,
        )
        .await?;
        Ok(())
    }

    /// Test helper: whether the base URL override is active (affects API path).
    pub fn has_base_override(&self) -> bool {
        self.api_key_url_override()
    }
}

fn build_http_client(
    config: &ClientConfig,
    cookie_provider: Option<std::sync::Arc<reqwest::cookie::Jar>>,
) -> Result<reqwest::Client, EhError> {
    let mut builder = reqwest::Client::builder()
        .user_agent(&config.user_agent)
        .connect_timeout(config.connect_timeout)
        .timeout(config.request_timeout)
        .redirect(reqwest::redirect::Policy::limited(10));
    if let Some(provider) = cookie_provider {
        builder = builder.cookie_provider(provider);
    }
    builder
        .build()
        .map_err(|e| EhError::Unknown(format!("http client: {e}")))
}

fn classify_reqwest_error(error: &reqwest::Error) -> EhError {
    if error.is_timeout() {
        EhError::NetworkTimeout(error.to_string())
    } else {
        EhError::Network(error.to_string())
    }
}

/// Extracts `igneous` style cookie pairs from a `Set-Cookie` header list.
pub fn credential_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for value in headers.get_all(SET_COOKIE) {
        let raw = value.to_str().unwrap_or("");
        if let Some((name, value)) = raw.split(';').next().and_then(|pair| pair.split_once('=')) {
            if !value.trim().is_empty() {
                pairs.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
    }
    pairs
}
