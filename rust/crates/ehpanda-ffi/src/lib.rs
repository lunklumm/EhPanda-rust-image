//! C ABI used by the iOS SwiftUI shell (`ios/EhPandaRS`).
//!
//! The Rust side owns business logic: login/cookies, gallery lists, detail
//! parsing, image resolution/downloading/validation/caching, reading and
//! prefetch.  SwiftUI only renders JSON responses and local image files.
//! Returned JSON strings must be released with `ehpanda_free_string`.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

use ehpanda_core::client::ClientConfig;
use ehpanda_core::cookies::CookieStore;
use ehpanda_core::urls::is_mpv_url;
use ehpanda_core::{
    EhClient, FavoritesSortOrder, Filter, Gallery, GalleryHost, GalleryInput, GalleryVisibility,
    PageNumber,
};
use ehpanda_image::download::{ImageClient, ImageClientConfig};
use ehpanda_image::reader::{Reader, ReaderConfig, ReaderGallery};
use ehpanda_image::{ImageError, PageCacheKey};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use url::Url;

const IOS_USER_AGENT: &str =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 \
     (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";

struct Session {
    reader: Arc<Reader>,
    page_count: u32,
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("ehpanda-ffi")
            .build()
            .expect("tokio runtime")
    })
}

fn session() -> &'static Mutex<Option<Session>> {
    static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
    SESSION.get_or_init(|| Mutex::new(None))
}

fn cookie_store_cell() -> &'static Mutex<CookieStore> {
    static COOKIES: OnceLock<Mutex<CookieStore>> = OnceLock::new();
    COOKIES.get_or_init(|| Mutex::new(CookieStore::new()))
}

fn cookie_store() -> CookieStore {
    cookie_store_cell().lock().clone()
}

fn image_client_cell() -> &'static Mutex<Option<ImageClient>> {
    static CLIENT: OnceLock<Mutex<Option<ImageClient>>> = OnceLock::new();
    CLIENT.get_or_init(|| Mutex::new(None))
}

fn global_image_client() -> Result<ImageClient, (String, String)> {
    let mut guard = image_client_cell().lock();
    if let Some(client) = guard.as_ref() {
        return Ok(client.clone());
    }
    let client = ImageClient::new(image_config(), cookie_store())
        .map_err(|error| ("unknown".to_string(), error.user_message_zh()))?;
    *guard = Some(client.clone());
    Ok(client)
}

fn reader_config_cell() -> &'static Mutex<ReaderConfig> {
    static CONFIG: OnceLock<Mutex<ReaderConfig>> = OnceLock::new();
    CONFIG.get_or_init(|| Mutex::new(ReaderConfig::default()))
}

fn current_reader_config() -> ReaderConfig {
    reader_config_cell().lock().clone()
}

#[derive(Serialize)]
struct ErrorResponse {
    ok: bool,
    error: String,
}

#[derive(Serialize)]
struct BasicResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cookie: Option<String>,
}

#[derive(Serialize)]
struct TagGroup {
    namespace: String,
    contents: Vec<String>,
}

#[derive(Serialize)]
struct PreviewItem {
    page: u32,
    url: String,
}

#[derive(Serialize)]
struct CommentItem {
    author: String,
    posted_at: String,
    content: String,
    score: Option<String>,
}

#[derive(Serialize)]
struct OpenResponse {
    ok: bool,
    gid: String,
    title: String,
    jp_title: Option<String>,
    page_count: u32,
    rating: f32,
    uploader: String,
    category: String,
    language: String,
    size_count: f32,
    size_type: String,
    posted_date: String,
    gallery_url: String,
    is_favorited: bool,
    favorite_tag_index: Option<u8>,
    favorite_tag_name: Option<String>,
    visibility: String,
    archive_url: Option<String>,
    parent_url: Option<String>,
    torrent_count: u32,
    tags: Vec<TagGroup>,
    previews: Vec<PreviewItem>,
    comments: Vec<CommentItem>,
}

#[derive(Serialize)]
struct PageResponse {
    ok: bool,
    page: u32,
    width: u32,
    height: u32,
    byte_len: u64,
    path: String,
    animated: bool,
}

#[derive(Serialize)]
struct ListResponse {
    ok: bool,
    kind: String,
    galleries: Vec<Gallery>,
    page_number: PageNumber,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort_order: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct ImageDownloadResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    byte_len: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListRequest {
    kind: String,
    host: Option<String>,
    keyword: Option<String>,
    cursor: Option<String>,
    fav_index: Option<i32>,
    sort_order: Option<String>,
    cat_index: Option<u32>,
    page: Option<u32>,
    filter: Filter,
}

fn to_c_string(text: &str) -> *mut c_char {
    let safe = text.replace('\0', " ");
    CString::new(safe)
        .map(|value| value.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn basic_json(result: Result<BasicResponse, String>) -> String {
    match result {
        Ok(response) => serde_json::to_string(&response)
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()),
        Err(error) => serde_json::to_string(&ErrorResponse { ok: false, error })
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()),
    }
}

fn error_json(message: &str) -> *mut c_char {
    let response = ErrorResponse {
        ok: false,
        error: message.to_string(),
    };
    to_c_string(
        &serde_json::to_string(&response)
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()),
    )
}

fn read_c_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(|value| value.to_string())
}

fn client_config() -> ClientConfig {
    ClientConfig {
        user_agent: IOS_USER_AGENT.to_string(),
        ..ClientConfig::default()
    }
}

fn image_config() -> ImageClientConfig {
    ImageClientConfig {
        user_agent: IOS_USER_AGENT.to_string(),
        // Swift keeps at most two prefetch transfers in flight; the rest of the
        // budget is left for the pages the reader is showing right now.
        max_concurrent_requests: 12,
        max_concurrent_per_host: 6,
        ..ImageClientConfig::default()
    }
}

fn parse_host(value: Option<&str>) -> GalleryHost {
    match value {
        Some(host) if host.eq_ignore_ascii_case("exhentai") => GalleryHost::Exhentai,
        _ => GalleryHost::Ehentai,
    }
}

fn import_cookie_header(header: &str) {
    if header.trim().is_empty() {
        return;
    }
    let store = cookie_store();
    store.add_raw_cookie_header(GalleryHost::Ehentai, header);
    store.add_raw_cookie_header(GalleryHost::Exhentai, header);
}

fn merged_cookie_header(store: &CookieStore) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut values: HashMap<String, String> = HashMap::new();
    for url in [
        "https://forums.e-hentai.org/index.php",
        "https://e-hentai.org/",
        "https://exhentai.org/",
    ] {
        let Ok(url) = Url::parse(url) else {
            continue;
        };
        let Some(header) = store.header_for(&url) else {
            continue;
        };
        for pair in header.split(';') {
            let pair = pair.trim();
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            let name = name.trim().to_string();
            if !values.contains_key(&name) {
                order.push(name.clone());
            }
            values.insert(name, value.trim().to_string());
        }
    }
    order
        .into_iter()
        .filter_map(|name| values.get(&name).map(|value| format!("{name}={value}")))
        .collect::<Vec<_>>()
        .join("; ")
}

async fn open_gallery_inner(input: &str, cookie_header: &str) -> Result<OpenResponse, String> {
    import_cookie_header(cookie_header);
    let store = cookie_store();
    let gallery = GalleryInput::parse(input, GalleryHost::Ehentai)
        .ok_or_else(|| "无法解析画廊 URL 或 gid".to_string())?;
    let api = EhClient::with_cookies(gallery.host, client_config(), store.clone())
        .map_err(|error| error.user_message_zh())?;
    let detail = api
        .fetch_gallery_detail(&gallery.gid, &gallery.url)
        .await
        .map_err(|error| error.user_message_zh())?;
    let canonical = detail
        .gallery_url
        .clone()
        .unwrap_or_else(|| gallery.url.clone());
    let images =
        ImageClient::new(image_config(), store).map_err(|error| error.user_message_zh())?;
    let reader_gallery =
        ReaderGallery::from_detail(gallery.gid.clone(), canonical.clone(), &detail);
    let reader = Reader::new(api, images, reader_gallery, current_reader_config());
    let mut previews: Vec<PreviewItem> = detail
        .state
        .preview_urls
        .iter()
        .map(|(page, url)| PreviewItem {
            page: *page,
            url: url.to_string(),
        })
        .collect();
    previews.sort_by_key(|item| item.page);
    let tags = detail
        .state
        .tags
        .iter()
        .map(|tag| TagGroup {
            namespace: tag.raw_namespace.clone(),
            contents: tag
                .contents
                .iter()
                .map(|content| content.text.clone())
                .collect(),
        })
        .collect();
    let comments = detail
        .state
        .comments
        .iter()
        .take(100)
        .map(|comment| CommentItem {
            author: comment.author.clone(),
            posted_at: comment.posted_at.to_string(),
            content: comment.content.clone(),
            score: comment.score.clone(),
        })
        .collect();
    let visibility = match &detail.detail.visibility {
        GalleryVisibility::Visible => "Visible".to_string(),
        GalleryVisibility::Hidden { reason } => reason.clone(),
    };
    let response = OpenResponse {
        ok: true,
        gid: gallery.gid.clone(),
        title: detail.detail.title.clone(),
        jp_title: detail.detail.jpn_title.clone(),
        page_count: detail.detail.page_count,
        rating: detail.detail.rating,
        uploader: detail.detail.uploader.clone(),
        category: detail.detail.category.raw().to_string(),
        language: detail.detail.language.raw().to_string(),
        size_count: detail.detail.size_count,
        size_type: detail.detail.size_type.clone(),
        posted_date: detail.detail.posted_date.to_string(),
        gallery_url: canonical.to_string(),
        is_favorited: detail.detail.is_favorited,
        favorite_tag_index: detail.detail.favorite_tag_index,
        favorite_tag_name: detail.detail.favorite_tag_name.clone(),
        visibility,
        archive_url: detail
            .detail
            .archive_url
            .as_ref()
            .map(|url| url.to_string()),
        parent_url: detail.detail.parent_url.as_ref().map(|url| url.to_string()),
        torrent_count: detail.detail.torrent_count,
        tags,
        previews,
        comments,
    };
    *session().lock() = Some(Session {
        reader,
        page_count: detail.detail.page_count,
    });
    Ok(response)
}

fn request_page_inner(page: u32) -> Result<PageResponse, String> {
    let current = {
        let guard = session().lock();
        let Some(current) = guard.as_ref() else {
            return Err("画廊尚未加载".to_string());
        };
        (current.reader.clone(), current.page_count)
    };
    let (reader, page_count) = current;
    if page == 0 || page > page_count {
        return Err(format!("页码无效：{page}（共 {page_count} 页）"));
    }
    runtime().block_on(async move {
        reader.set_viewport(page);
        let image = reader
            .request_page(page)
            .await
            .map_err(|error| error.user_message_zh())?;
        Ok(PageResponse {
            ok: true,
            page,
            width: image.meta.width,
            height: image.meta.height,
            byte_len: image.meta.byte_len,
            path: image.path.display().to_string(),
            animated: image.meta.animated,
        })
    })
}

fn list_inner(request_json: &str) -> Result<ListResponse, String> {
    let request: ListRequest =
        serde_json::from_str(request_json).map_err(|error| format!("列表请求无效：{error}"))?;
    let store = cookie_store();
    let api = EhClient::with_cookies(parse_host(request.host.as_deref()), client_config(), store)
        .map_err(|error| error.user_message_zh())?;
    let filter = request.filter;
    let cursor = request.cursor.as_deref();
    let keyword = request.keyword.unwrap_or_default();
    let kind = request.kind.to_lowercase();
    let response = runtime()
        .block_on(async move {
            match kind.as_str() {
                "front" => {
                    let result = api.fetch_front_page(&filter, cursor).await?;
                    Ok::<ListResponse, ehpanda_core::EhError>(ListResponse {
                        ok: true,
                        kind,
                        galleries: result.galleries,
                        page_number: result.page_number,
                        sort_order: None,
                        error: None,
                    })
                }
                "search" => {
                    let result = api.fetch_search(&keyword, &filter, cursor).await?;
                    Ok(ListResponse {
                        ok: true,
                        kind,
                        galleries: result.galleries,
                        page_number: result.page_number,
                        sort_order: None,
                        error: None,
                    })
                }
                "popular" => {
                    let galleries = api.fetch_popular(&filter).await?;
                    Ok(ListResponse {
                        ok: true,
                        kind,
                        galleries,
                        page_number: PageNumber::default(),
                        sort_order: None,
                        error: None,
                    })
                }
                "watched" => {
                    let result = api.fetch_watched(&filter, &keyword, cursor).await?;
                    Ok(ListResponse {
                        ok: true,
                        kind,
                        galleries: result.galleries,
                        page_number: result.page_number,
                        sort_order: None,
                        error: None,
                    })
                }
                "favorites" => {
                    let sort = match request.sort_order.as_deref() {
                        Some("favorited") | Some("fs_f") => Some(FavoritesSortOrder::FavoritedTime),
                        Some("last_update") | Some("fs_p") => {
                            Some(FavoritesSortOrder::LastUpdateTime)
                        }
                        _ => None,
                    };
                    let result = api
                        .fetch_favorites(request.fav_index.unwrap_or(-1), &keyword, sort, cursor)
                        .await?;
                    let sort_name = match result.sort_order {
                        Some(FavoritesSortOrder::FavoritedTime) => Some("favorited".to_string()),
                        Some(FavoritesSortOrder::LastUpdateTime) => Some("last_update".to_string()),
                        None => None,
                    };
                    Ok(ListResponse {
                        ok: true,
                        kind,
                        galleries: result.galleries,
                        page_number: result.page_number,
                        sort_order: sort_name,
                        error: None,
                    })
                }
                "toplists" => {
                    let (page_number, galleries) = api
                        .fetch_toplists(request.cat_index.unwrap_or(0), request.page)
                        .await?;
                    Ok(ListResponse {
                        ok: true,
                        kind,
                        galleries,
                        page_number,
                        sort_order: None,
                        error: None,
                    })
                }
                other => Err(ehpanda_core::EhError::Unknown(format!(
                    "unsupported list kind: {other}"
                ))),
            }
        })
        .map_err(|error| error.user_message_zh())?;
    Ok(response)
}

fn login_inner(username: &str, password: &str) -> Result<(), String> {
    let api = EhClient::with_cookies(GalleryHost::Ehentai, client_config(), cookie_store())
        .map_err(|error| error.user_message_zh())?;
    runtime()
        .block_on(async move { api.login(username, password).await })
        .map_err(|error| error.user_message_zh())
}

fn set_favorite_inner(
    host: Option<&str>,
    gid: &str,
    token: &str,
    fav_index: i32,
    add: bool,
) -> Result<(), String> {
    let api = EhClient::with_cookies(parse_host(host), client_config(), cookie_store())
        .map_err(|error| error.user_message_zh())?;
    runtime()
        .block_on(async move {
            if add {
                api.add_favorite(gid, token, fav_index).await
            } else {
                api.remove_favorite(gid).await
            }
        })
        .map_err(|error| error.user_message_zh())
}

fn image_error_json_text(code: &str, message: &str) -> String {
    serde_json::to_string(&ImageDownloadResponse {
        ok: false,
        path: None,
        image_url: None,
        byte_len: None,
        width: None,
        height: None,
        error_code: Some(code.to_string()),
        error: Some(message.to_string()),
    })
    .unwrap_or_else(|_| {
        "{\"ok\":false,\"error_code\":\"unknown\",\"error\":\"serialization failed\"}".to_string()
    })
}

fn image_error_json(code: &str, message: &str) -> *mut c_char {
    to_c_string(&image_error_json_text(code, message))
}

async fn fetch_image_inner(
    image_url: &str,
    page_url: &str,
) -> Result<ImageDownloadResponse, (String, String)> {
    let image_url = Url::parse(image_url).map_err(|error| {
        (
            "parse_failed".to_string(),
            format!("图片 URL 无效：{error}"),
        )
    })?;
    let page_url = if page_url.trim().is_empty() {
        None
    } else {
        Url::parse(page_url).ok()
    };
    let client = global_image_client()?;
    let key_for = |url: &Url| PageCacheKey::new("ios-swift", 0, url.as_str(), "v1");
    let first = client
        .fetch(key_for(&image_url), &image_url, page_url.as_ref(), None)
        .await;
    let (download, final_url) = match first {
        Ok(download) => (download, image_url.clone()),
        Err(ImageError::ImageHostExpired) => {
            let Some(page_url) = page_url.clone() else {
                return Err((
                    "image_host_expired".to_string(),
                    "图片地址过期，且缺少 /s/ 页面地址".to_string(),
                ));
            };
            if is_mpv_url(&page_url) {
                return Err((
                    "image_host_expired".to_string(),
                    "MPV 图片地址过期".to_string(),
                ));
            }
            let host = if page_url
                .host_str()
                .map(|host| host.to_ascii_lowercase().contains("exhentai"))
                .unwrap_or(false)
            {
                GalleryHost::Exhentai
            } else {
                GalleryHost::Ehentai
            };
            let api = EhClient::with_cookies(host, client_config(), cookie_store())
                .map_err(|error| (error.code().to_string(), error.user_message_zh()))?;
            let info = api
                .fetch_image_page(&page_url, 0)
                .await
                .map_err(|error| (error.code().to_string(), error.user_message_zh()))?;
            let refreshed_url = info.image_url;
            let download = client
                .fetch(
                    key_for(&refreshed_url),
                    &refreshed_url,
                    Some(&page_url),
                    None,
                )
                .await
                .map_err(|error| (error.code().to_string(), error.user_message_zh()))?;
            (download, refreshed_url)
        }
        Err(error) => return Err((error.code().to_string(), error.user_message_zh())),
    };
    Ok(ImageDownloadResponse {
        ok: true,
        path: Some(download.path.display().to_string()),
        image_url: Some(final_url.to_string()),
        byte_len: Some(download.meta.byte_len),
        width: Some(download.meta.width),
        height: Some(download.meta.height),
        error_code: None,
        error: None,
    })
}

/// Downloads one reader image for the Swift app.
///
/// `cookie_header` is imported into the shared jar (empty allowed), `page_url`
/// is the `/s/` page used as Referer and for one re-resolution when the image
/// URL is expired (403/404/410).  The Rust `ImageClient` performs chunked
/// streaming, bounded retries for 429/5xx/timeouts, magic/header/tail
/// validation and atomic caching.  Returns a JSON object:
/// `{ok:true, path, image_url, byte_len, width, height}` or
/// `{ok:false, error_code, error}`.
#[no_mangle]
pub extern "C" fn ehpanda_fetch_image(
    cookie_header: *const c_char,
    image_url: *const c_char,
    page_url: *const c_char,
) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let cookie = read_c_string(cookie_header).unwrap_or_default();
        import_cookie_header(&cookie);
        let image_url = read_c_string(image_url).unwrap_or_default();
        let page_url = read_c_string(page_url).unwrap_or_default();
        if image_url.trim().is_empty() {
            return image_error_json("parse_failed", "图片 URL 为空");
        }
        match runtime().block_on(fetch_image_inner(&image_url, &page_url)) {
            Ok(response) => to_c_string(
                &serde_json::to_string(&response)
                    .unwrap_or_else(|_| image_error_json_text("unknown", "serialization failed")),
            ),
            Err((code, message)) => image_error_json(&code, &message),
        }
    }));
    match result {
        Ok(pointer) => pointer,
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Imports a raw Cookie header (e.g. restored from Keychain).  Values are
/// never logged.
#[no_mangle]
pub extern "C" fn ehpanda_import_cookies(cookie_header: *const c_char) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let header = read_c_string(cookie_header).unwrap_or_default();
        import_cookie_header(&header);
        basic_json(Ok(BasicResponse {
            ok: true,
            error: None,
            cookie: None,
        }))
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Exports the current cookie jar as one raw Cookie header for Keychain
/// persistence.  JSON: `{ok, cookie}`.
#[no_mangle]
pub extern "C" fn ehpanda_export_cookies() -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let store = cookie_store();
        let cookie = merged_cookie_header(&store);
        basic_json(Ok(BasicResponse {
            ok: true,
            error: None,
            cookie: Some(cookie),
        }))
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Clears cookies and the current reader session.
#[no_mangle]
pub extern "C" fn ehpanda_logout() -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        *cookie_store_cell().lock() = CookieStore::new();
        *image_client_cell().lock() = None;
        *session().lock() = None;
        basic_json(Ok(BasicResponse {
            ok: true,
            error: None,
            cookie: None,
        }))
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Forum login.  JSON: `{ok, error?}`.
#[no_mangle]
pub extern "C" fn ehpanda_login(username: *const c_char, password: *const c_char) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let username = read_c_string(username).unwrap_or_default();
        let password = read_c_string(password).unwrap_or_default();
        if username.trim().is_empty() || password.is_empty() {
            return basic_json(Err("用户名或密码为空".to_string()));
        }
        basic_json(login_inner(&username, &password).map(|()| BasicResponse {
            ok: true,
            error: None,
            cookie: None,
        }))
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Adds/removes a favorite in a folder.  JSON: `{ok, error?}`.
#[no_mangle]
pub extern "C" fn ehpanda_set_favorite(
    host: *const c_char,
    gid: *const c_char,
    token: *const c_char,
    fav_index: i32,
    add: bool,
) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let host = read_c_string(host);
        let gid = read_c_string(gid).unwrap_or_default();
        let token = read_c_string(token).unwrap_or_default();
        basic_json(
            set_favorite_inner(host.as_deref(), &gid, &token, fav_index, add).map(|()| {
                BasicResponse {
                    ok: true,
                    error: None,
                    cookie: None,
                }
            }),
        )
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Fetches one list page.  `request_json` contains `kind`, optional `host`,
/// `keyword`, `cursor`, `fav_index`, `sort_order`, `cat_index`, `page` and a
/// serialized `Filter`.  JSON: ListResponse.
#[no_mangle]
pub extern "C" fn ehpanda_list(request_json: *const c_char) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        list_inner_json(&read_c_string(request_json).unwrap_or_default())
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

fn list_inner_json(request_json: &str) -> String {
    match list_inner(request_json) {
        Ok(response) => serde_json::to_string(&response)
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()),
        Err(error) => serde_json::to_string(&ErrorResponse { ok: false, error })
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()),
    }
}

/// Updates reader prefetch settings for galleries opened afterwards.
#[no_mangle]
pub extern "C" fn ehpanda_set_reader_config(
    prefetch_ahead: u32,
    prefetch_behind: u32,
    prefetch_concurrency: u32,
) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut config = reader_config_cell().lock();
        config.prefetch_ahead = prefetch_ahead.min(20);
        config.prefetch_behind = prefetch_behind.min(20);
        config.prefetch_concurrency = prefetch_concurrency.clamp(1, 8) as usize;
        basic_json(Ok(BasicResponse {
            ok: true,
            error: None,
            cookie: None,
        }))
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Opens a gallery and prepares the running reader.  `cookie_header` may be
/// empty or a raw `k=v; k2=v2` Cookie header; it is never logged.  Returns a
/// JSON `OpenResponse` or `{ok:false,error}`.
#[no_mangle]
pub extern "C" fn ehpanda_open_gallery(
    cookie_header: *const c_char,
    gallery_input: *const c_char,
) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let input = read_c_string(gallery_input).unwrap_or_default();
        let cookie = read_c_string(cookie_header).unwrap_or_default();
        let response = runtime().block_on(open_gallery_inner(&input, &cookie));
        match response {
            Ok(value) => serde_json::to_string(&value).unwrap_or_else(|_| {
                "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()
            }),
            Err(message) => serde_json::to_string(&ErrorResponse {
                ok: false,
                error: message,
            })
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()),
        }
    }));
    match result {
        Ok(json) => to_c_string(&json),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Loads one page (current page first; siblings are prefetched in the
/// background by the reader).  Returns a JSON `PageResponse` or
/// `{ok:false,error}`.
#[no_mangle]
pub extern "C" fn ehpanda_request_page(page: u32) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| request_page_inner(page)));
    match result {
        Ok(Ok(response)) => {
            to_c_string(&serde_json::to_string(&response).unwrap_or_else(|_| {
                "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()
            }))
        }
        Ok(Err(message)) => error_json(&message),
        Err(_) => error_json("内部错误（Rust panic）"),
    }
}

/// Drops the current gallery/reader.  In-flight prefetch jobs are cancelled
/// when their last Arc is released.
#[no_mangle]
pub extern "C" fn ehpanda_close_gallery() {
    *session().lock() = None;
}

/// Frees a string returned by any `ehpanda_*` function.
///
/// # Safety
///
/// `ptr` must be null or a pointer previously returned by this library that has
/// not already been freed.  Passing any other pointer is undefined behaviour.
#[no_mangle]
pub unsafe extern "C" fn ehpanda_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

/// Returns a heap-allocated version string (free with `ehpanda_free_string`).
#[no_mangle]
pub extern "C" fn ehpanda_version() -> *mut c_char {
    to_c_string(env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_responses_are_valid_json() {
        let ptr = error_json("boom");
        let text = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        unsafe { ehpanda_free_string(ptr) };
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"], "boom");
    }

    #[test]
    fn request_page_without_session_reports_error() {
        *session().lock() = None;
        let ptr = ehpanda_request_page(1);
        let text = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        unsafe { ehpanda_free_string(ptr) };
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["ok"], false);
        assert!(value["error"].as_str().unwrap().contains("尚未加载"));
    }

    #[test]
    fn list_request_rejects_unknown_kind() {
        let json = list_inner_json(r#"{"kind":"nope"}"#);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["ok"], false);
        assert!(value["error"]
            .as_str()
            .unwrap()
            .contains("unsupported list kind"));
    }

    #[test]
    fn fetch_image_without_url_is_rejected_before_network() {
        let ptr = ehpanda_fetch_image(std::ptr::null(), std::ptr::null(), std::ptr::null());
        let text = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        unsafe { ehpanda_free_string(ptr) };
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["error_code"], "parse_failed");
    }
}
