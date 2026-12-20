use std::collections::BTreeMap;

use chrono::NaiveDate;
use regex::Regex;
use scraper::Html;
use url::Url;

use crate::error::EhError;
use crate::models::{
    DateSeekNavigation, FavoritesSortOrder, GalleryHost, MPVImageList, PageNumber, PagePixelSize,
};

use super::dom::*;

pub fn parse_document(html: &str) -> Html {
    Html::parse_document(html)
}

/// `parseDateSeekNavigation` from Swift.
pub fn parse_date_seek_navigation(doc: &Html, host: &Url) -> Option<DateSeekNavigation> {
    let min = parse_script_variable(doc, "mindate")?;
    let max = parse_script_variable(doc, "maxdate")?;
    let min_date = NaiveDate::parse_from_str(min.trim(), "%Y-%m-%d").ok()?;
    let max_date = NaiveDate::parse_from_str(max.trim(), "%Y-%m-%d").ok()?;
    let newer = parse_script_url(doc, "prevurl", host);
    let older = parse_script_url(doc, "nexturl", host);
    if newer.is_none() && older.is_none() {
        return None;
    }
    Some(DateSeekNavigation {
        newer_url: newer,
        older_url: older,
        minimum_date: min_date,
        maximum_date: max_date,
    })
}

/// `parseScriptVariable`: `var <name> = "<value>";` in an inline script.
pub fn parse_script_variable(doc: &Html, name: &str) -> Option<String> {
    let pattern = format!(
        r#"var\s+{}\s*=\s*["']([^"']*)["']\s*;"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).ok()?;
    for script in doc_all(doc, "script") {
        let text = text_raw(script);
        if let Some(caps) = re.captures(&text) {
            return caps.get(1).map(|m| m.as_str().to_string());
        }
    }
    None
}

/// `parseScriptURL`: resolves relative values, normalises known gallery hosts to
/// the currently selected host, and decodes `&amp;` / `\u0026`.
pub fn parse_script_url(doc: &Html, name: &str, host: &Url) -> Option<Url> {
    let raw = parse_script_variable(doc, name)?;
    let value = raw.trim().replace("&amp;", "&").replace("\\u0026", "&");
    if value.is_empty() {
        return None;
    }
    let mut parsed = match Url::parse(&value) {
        Ok(url) if url.has_host() => url,
        _ => host.join(&value).ok()?,
    };
    let known = ["e-hentai.org", "exhentai.org", "s.exhentai.org"];
    if let Some(parsed_host) = parsed.host_str() {
        if known.contains(&parsed_host.to_ascii_lowercase().as_str()) {
            if let Some(base_host) = host.host_str() {
                let scheme = host.scheme().to_string();
                let _ = parsed.set_scheme(&scheme);
                let _ = parsed.set_host(Some(base_host));
            }
        }
    }
    Some(parsed)
}

/// `parseSkipServerIdentifier`: the `nl('...')` argument from `#i6 #loadfail`.
pub fn parse_skip_server_identifier(doc: &Html) -> Result<String, EhError> {
    let link = doc_first(doc, "div#i6 a#loadfail")
        .ok_or_else(|| EhError::ParseFailed("skip-server link missing".into()))?;
    let onclick = attr(link, "onclick")
        .ok_or_else(|| EhError::ParseFailed("skip-server onclick missing".into()))?;
    let start = onclick
        .find("nl('")
        .map(|i| i + 4)
        .ok_or_else(|| EhError::ParseFailed("skip-server onclick shape".into()))?;
    let rest = &onclick[start..];
    let end = rest
        .find("')")
        .ok_or_else(|| EhError::ParseFailed("skip-server onclick end".into()))?;
    Ok(rest[..end].to_string())
}

/// `parseAPIKey`: the `apikey` script variable.
pub fn parse_api_key(doc: &Html) -> Option<String> {
    parse_script_variable(doc, "apikey").filter(|key| !key.is_empty())
}

/// `parsePageNum`: numeric pager `table.ptt` first, cursor pager
/// `div.searchnav` otherwise.
pub fn parse_page_number(doc: &Html) -> PageNumber {
    let Some(table) = doc_first(doc, "table.ptt") else {
        if doc_first(doc, "div.searchnav").is_some() {
            let next_cursor = doc_all(doc, "div.searchnav a")
                .into_iter()
                .find(|a| text_raw(*a).contains("Next"))
                .and_then(|a| attr(a, "href"))
                .and_then(|href| Url::parse(&href).ok())
                .and_then(|url| {
                    url.query_pairs()
                        .find(|(k, _)| k == "next")
                        .map(|(_, v)| v.into_owned())
                });
            return PageNumber {
                next_cursor,
                ..Default::default()
            };
        }
        return PageNumber::default();
    };

    let Some(current_text) = doc_first_from(table, "td.ptds").map(text_raw) else {
        return PageNumber::default();
    };
    let current_text = current_text.trim();
    let current = if let Some(pos) = current_text.rfind('-') {
        current_text[pos + 1..]
            .parse::<i32>()
            .unwrap_or(1)
            .saturating_sub(1)
    } else {
        current_text.parse::<i32>().unwrap_or(1).saturating_sub(1)
    };
    let mut maximum = 0i32;
    for link in all(table, "a") {
        if let Ok(num) = text_raw(link).trim().parse::<i32>() {
            maximum = num - 1;
        }
    }
    PageNumber {
        current,
        maximum,
        next_cursor: None,
    }
}

fn doc_first_from<'a>(node: scraper::ElementRef<'a>, css: &str) -> Option<scraper::ElementRef<'a>> {
    first(node, css)
}

/// `parseFavoritesSortOrder`.
pub fn parse_favorites_sort_order(doc: &Html) -> Option<FavoritesSortOrder> {
    let select = doc_first(doc, "div.searchnav select[onchange*='inline_set=fs_']")?;
    let option = first(select, "option[selected]")?;
    match attr(option, "value")?.as_str() {
        "p" => Some(FavoritesSortOrder::LastUpdateTime),
        "f" => Some(FavoritesSortOrder::FavoritedTime),
        _ => None,
    }
}

/// `parseGTX00IndexFromTitle`: `"Page 12: name"` -> 12.
pub fn parse_page_index_from_title(title: &str) -> Option<u32> {
    let first = title.split(':').next()?.replace("Page ", "");
    first.trim().parse::<u32>().ok()
}

/// `parseBanInterval`: parses the English ban countdown into a display string.
pub fn parse_ban_interval_from_text(body_text: &str) -> Option<String> {
    let marker = "The ban expires in ";
    let idx = body_text.find(marker)?;
    let desc = body_text[idx + marker.len()..].trim();
    if let Some(days_pos) = desc.find("days") {
        let days = desc[..days_pos].trim().parse::<i64>().ok();
        if let Some(days) = days {
            if let (Some(and_pos), Some(hours_pos)) = (desc.find("and"), desc.find("hours")) {
                if and_pos < hours_pos {
                    let hours = desc[and_pos + 3..hours_pos].trim().parse::<i64>().ok();
                    if let Some(hours) = hours {
                        return Some(format!("{days} days and {hours} hours"));
                    }
                }
            }
            return Some(format!("{days} days"));
        }
    }
    if let Some(hours_pos) = desc.find("hours") {
        let hours = desc[..hours_pos].trim().parse::<i64>().ok();
        if let Some(hours) = hours {
            if let (Some(and_pos), Some(min_pos)) = (desc.find("and"), desc.find("minutes")) {
                if and_pos < min_pos {
                    let minutes = desc[and_pos + 3..min_pos].trim().parse::<i64>().ok();
                    if let Some(minutes) = minutes {
                        return Some(format!("{hours} hours and {minutes} minutes"));
                    }
                }
            }
            return Some(format!("{hours} hours"));
        }
    }
    if let Some(min_pos) = desc.find("minutes") {
        let minutes = desc[..min_pos].trim().parse::<i64>().ok();
        if let Some(minutes) = minutes {
            if let (Some(and_pos), Some(sec_pos)) = (desc.find("and"), desc.find("seconds")) {
                if and_pos < sec_pos {
                    let seconds = desc[and_pos + 3..sec_pos].trim().parse::<i64>().ok();
                    if let Some(seconds) = seconds {
                        return Some(format!("{minutes} minutes and {seconds} seconds"));
                    }
                }
            }
            return Some(format!("{minutes} minutes"));
        }
    }
    Some(desc.to_string())
}

pub fn parse_ban_interval(doc: &Html) -> Option<String> {
    let body = doc_first(doc, "body")?;
    parse_ban_interval_from_text(&text_raw(body))
}

/// `parseResponseError(content:)`.
pub fn parse_response_error_content(content: &str) -> Option<EhError> {
    let normalized = content.to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    if normalized.contains("kokomade.jpg")
        || normalized.contains("access to exhentai.org is restricted")
    {
        return Some(EhError::AuthRequired);
    }
    if normalized.contains("you have exceeded your image viewing limits")
        || normalized.contains("you have reached the image limit, and do not have sufficient gp to buy a download quota")
    {
        return Some(EhError::ImageLimitReached);
    }
    if normalized.contains("gallery not available") {
        return None;
    }
    if normalized.contains("bounce_login.php") && !looks_like_gallery_detail_markup(&normalized) {
        return Some(EhError::AuthRequired);
    }
    if normalized.contains("gallery not found")
        || normalized.contains("key missing")
        || normalized.contains("invalid page")
        || normalized.contains("keep trying")
    {
        return Some(EhError::NotFound);
    }
    None
}

fn looks_like_gallery_detail_markup(normalized: &str) -> bool {
    [
        "id=\"gd1\"",
        "id='gd1'",
        "id=\"gdt\"",
        "id='gdt'",
        "id=\"taglist\"",
        "id='taglist'",
        "gallerypopups.php",
        "api.e-hentai.org/api.php",
        "api.exhentai.org/api.php",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// `parseResponseError(doc:)`.
pub fn parse_response_error(doc: &Html) -> Option<EhError> {
    if let Some(ban) = parse_ban_interval(doc) {
        return Some(EhError::IpBanned(ban));
    }
    if doc_first(doc, "img[src*='kokomade.jpg']").is_some() {
        return Some(EhError::AuthRequired);
    }
    for candidate in response_error_candidates(doc) {
        if let Some(err) = parse_response_error_content(&candidate) {
            return Some(err);
        }
    }
    None
}

fn response_error_candidates(doc: &Html) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut push_unique = |value: String| {
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() && !candidates.contains(&trimmed) {
            candidates.push(trimmed);
        }
    };
    for selector in ["title", "h1", "div.d p"] {
        if let Some(el) = doc_first(doc, selector) {
            push_unique(text_raw(el));
        }
    }
    if let Some(body) = doc_first(doc, "body") {
        let body_text = text_raw(body);
        let trimmed = body_text.trim().to_string();
        if !trimmed.is_empty() && trimmed.chars().count() <= 1024 {
            push_unique(trimmed);
        }
        let body_html = body.inner_html();
        let trimmed_html = body_html.trim().to_string();
        if !trimmed_html.is_empty() && trimmed_html.chars().count() <= 2048 {
            push_unique(trimmed_html);
        }
    }
    candidates
}

/// `parseLoginErrorMessage`.
pub fn parse_login_error_message(content: &str) -> Option<String> {
    let label_re = Regex::new(
        r#"(?i)<[a-zA-Z][^>]*class\s*=\s*["'][^"']*(?:pformstrip|formsubtitle)[^"']*["'][^>]*>"#,
    )
    .ok()?;
    let tag_re = Regex::new(r"<[^>]+>").ok()?;
    let markers = ["the error returned was", "the following errors were found"];

    for label in label_re.find_iter(content) {
        let after = &content[label.end()..];
        let label_text = after.split('<').next().unwrap_or("");
        let lower = label_text.to_lowercase();
        let marker_end = markers
            .iter()
            .filter_map(|marker| lower.find(marker).map(|pos| (pos, marker.len())))
            .min_by_key(|(pos, _)| *pos);
        if let Some((pos, len)) = marker_end {
            let remainder = &after[pos + len..];
            let stripped = tag_re.replace_all(remainder, "\n").replace("&nbsp;", " ");
            let message = stripped
                .split('\n')
                .map(|line| line.trim_matches(|c: char| c == ':' || c.is_whitespace()))
                .find(|line| !line.is_empty());
            if let Some(message) = message {
                return Some(message.chars().take(200).collect());
            }
        }
    }
    None
}

pub fn login_form_requires_captcha(content: &str) -> bool {
    content.contains("cf-turnstile") || content.contains("challenges.cloudflare.com/turnstile")
}

/// `parseMPVKeys`: extracts `mpvkey` and the `imagelist` JSON array.
pub fn parse_mpv_keys(doc: &Html) -> Result<MPVImageList, EhError> {
    let mut mpv_key: Option<String> = None;
    let mut image_keys = BTreeMap::new();
    let mut original_sizes = BTreeMap::new();

    for script in doc_all(doc, "script[type='text/javascript']") {
        let text = text_raw(script);
        let Some(key_marker) = text.find("mpvkey = \"") else {
            continue;
        };
        let key_start = key_marker + "mpvkey = \"".len();
        let Some(key_end_rel) = text[key_start..].find('"') else {
            continue;
        };
        let key_end = key_start + key_end_rel;
        let key = text[key_start..key_end].to_string();
        let after_key = &text[key_end + 1..];
        let Some(list_marker_rel) = after_key.find("imagelist") else {
            continue;
        };
        let json_start = list_marker_rel + "imagelist".len();
        let Some(json_slice) = extract_bracketed_array(&after_key[json_start..]) else {
            continue;
        };
        let parsed: Vec<BTreeMap<String, String>> = serde_json::from_str(json_slice)
            .map_err(|e| EhError::ParseFailed(format!("mpv imagelist: {e}")))?;
        for (index, entry) in parsed.iter().enumerate() {
            let page = (index + 1) as u32;
            if let Some(img_key) = entry.get("k") {
                image_keys.insert(page, img_key.clone());
            }
            if let Some(thumb) = entry.get("t") {
                if let Ok(url) = Url::parse(thumb) {
                    if let Some(size) = PagePixelSize::from_file_identifier_in(&url) {
                        original_sizes.insert(page, size);
                    }
                }
            }
        }
        mpv_key = Some(key);
    }

    let key = mpv_key.ok_or_else(|| EhError::ParseFailed("mpvkey missing".into()))?;
    if image_keys.is_empty() {
        return Err(EhError::ParseFailed("mpv imagelist empty".into()));
    }
    Ok(MPVImageList {
        key,
        image_keys,
        original_sizes,
    })
}

/// Extracts the bracketed JSON array starting at the first `[`, respecting
/// escaped quotes inside JSON strings.
fn extract_bracketed_array(input: &str) -> Option<&str> {
    let start = input.find('[')?;
    let bytes = input.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&input[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

#[allow(dead_code)]
pub(crate) fn host_url(host: GalleryHost) -> Url {
    host.base_url()
}
