//! HTML/JSON parsers ported from the Swift `ParserFeature`.
//!
//! Every parser works on a `scraper::Html` document (html5ever), mirroring the
//! tolerant Kanna/XPath behaviour of the original.  The helper functions are
//! split by source area; the public API is re-exported from here.

mod comment;
mod detail;
mod dom;
mod image;
mod list;
mod misc;

pub use comment::parse_comments;
pub use detail::{
    page_pixel_size_from_url, parse_detail_tags, parse_gallery_detail,
    parse_gallery_detail_document, parse_gallery_url, parse_preview_config, parse_preview_urls,
    parse_preview_urls_document, parse_thumbnail_urls, parse_thumbnail_urls_document,
};
pub use image::{parse_gallery_normal_image_url, parse_gallery_normal_image_url_str};
pub use list::{
    parse_display_mode, parse_galleries, parse_galleries_document, parse_list_tags,
    TORRENT_DOWNLOAD, TORRENT_DOWNLOAD_INVALID,
};
pub use misc::login_form_requires_captcha;
pub use misc::{
    parse_api_key, parse_ban_interval, parse_ban_interval_from_text, parse_date_seek_navigation,
    parse_document, parse_favorites_sort_order, parse_login_error_message, parse_mpv_keys,
    parse_page_index_from_title, parse_page_number, parse_response_error,
    parse_response_error_content, parse_script_url, parse_script_variable,
    parse_skip_server_identifier,
};
