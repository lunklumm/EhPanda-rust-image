use std::collections::BTreeMap;

use scraper::{ElementRef, Html};
use url::Url;

use crate::error::EhError;
use crate::models::{
    Category, GalleryComment, GalleryDetail, GalleryState, GalleryTag, GalleryTagContent,
    GalleryVisibility, Language, PagePixelSize, PreviewConfig,
};
use crate::urls::combined_preview_url;

use super::comment::parse_comments;
use super::dom::*;
use super::list::{parse_publish_date, parse_rating, tag_vote_strength};
use super::misc::{parse_page_index_from_title, parse_response_error};

const NORMAL_PREVIEW_ROWS: [u32; 4] = [4, 8, 20, 40];

/// `parseGalleryURL`: the canonical gallery link from the detail page's
/// breadcrumb box (`div.sb a[href]`).
pub fn parse_gallery_url(doc: &Html) -> Option<Url> {
    let link = doc_first(doc, "div.sb a")?;
    attr(link, "href").and_then(|href| Url::parse(&href).ok())
}

/// `parseGalleryDetail(doc:gid:)`: returns the detail model and the gallery
/// state (tags, previews, layout, comments).
pub fn parse_gallery_detail(
    html: &str,
    gid: &str,
) -> Result<(GalleryDetail, GalleryState), EhError> {
    let doc = Html::parse_document(html);
    parse_gallery_detail_document(&doc, gid)
}

pub fn parse_gallery_detail_document(
    doc: &Html,
    gid: &str,
) -> Result<(GalleryDetail, GalleryState), EhError> {
    for gm in doc_all(doc, "div.gm") {
        if let Some(result) = parse_detail_candidate(doc, gm, gid) {
            return Ok(result);
        }
    }

    if let Some(reason_node) = doc_first(doc, "div.d p") {
        let reason = text(reason_node);
        if let (Some(start), Some(end)) = (
            reason.find("copyright claim by "),
            reason.find(".Sorry about that."),
        ) {
            if start + "copyright claim by ".len() <= end {
                let owner = reason[start + "copyright claim by ".len()..end].to_string();
                return Err(EhError::CopyrightClaim(owner));
            }
        }
        return Err(EhError::Expunged(reason));
    }
    if let Some(error) = parse_response_error(doc) {
        return Err(error);
    }
    Err(EhError::ParseFailed("gallery detail not found".into()))
}

fn parse_detail_candidate(
    doc: &Html,
    gm: ElementRef<'_>,
    gid: &str,
) -> Option<(GalleryDetail, GalleryState)> {
    let gd3 = first(gm, "div#gd3")?;
    let gd4 = first(gm, "div#gd4")?;
    let gd5 = first(gm, "div#gd5")?;
    let gdd = first(gd3, "div#gdd")?;
    let gdr = first(gd3, "div#gdr")?;
    let gdf = first(gd3, "div#gdf")?;

    let cover_url = parse_cover_url(gm).ok()?;
    let tags = parse_detail_tags(gd4).ok()?;
    let preview_urls = parse_preview_urls_document(doc).ok()?;
    let (archive_url, torrent_count) = parse_archive_and_torrent(gd5).ok()?;
    let info = parse_info_panel(gdd).ok()?;
    let visibility = GalleryVisibility::from_site(info.visibility.trim())?;
    let size_count = info.file_size.trim().parse::<f32>().ok()?;
    let page_count = info.page_count.trim().parse::<u32>().ok()?;
    let favorited_count = info.favorited_count.trim().parse::<u32>().ok()?;
    let language = Language::from_raw(&info.language)?;
    let title = doc_first(doc, "h1#gn").map(text)?;

    let uploader = parse_detail_uploader(gd3)?;
    let rating_result = parse_rating(gdr).ok()?;
    let rating_count = doc_first(doc, "span#rating_count")
        .map(text)?
        .trim()
        .parse::<i64>()
        .ok()?;
    let category = Category::from_raw(&doc_first(doc, "div#gdc").map(text)?)?;
    let posted_date = parse_publish_date(&info.posted_date).ok()?;

    let is_favorited = first(gdf, "a#favoritelink")
        .map(|link| !text_raw(link).contains("Add to Favorites"))
        .unwrap_or(false);
    let (favorite_tag_index, favorite_tag_name) = if is_favorited {
        parse_favorite_slot(gdf)
    } else {
        (None, None)
    };

    let jpn_title = doc_first(doc, "h1#gj").map(text).filter(|t| !t.is_empty());
    let parent_url = if is_valid_absolute_url(&info.parent_url) {
        Url::parse(&info.parent_url).ok()
    } else {
        None
    };

    let rating = rating_result
        .text_rating
        .unwrap_or(if rating_result.contains_user_rating {
            0.0
        } else {
            rating_result.img_rating
        });
    let user_rating = if rating_result.contains_user_rating {
        rating_result.img_rating
    } else {
        0.0
    };
    let user_rating_tint = if rating_result.contains_user_rating {
        rating_result.user_rating_tint.clone()
    } else {
        None
    };

    let detail = GalleryDetail {
        gid: gid.to_string(),
        title,
        jpn_title,
        is_favorited,
        visibility,
        rating,
        user_rating,
        rating_count,
        category,
        language,
        uploader,
        posted_date,
        cover_url: Some(cover_url),
        archive_url,
        parent_url,
        favorited_count,
        page_count,
        size_count,
        size_type: info.size_type,
        torrent_count,
        favorite_tag_index,
        favorite_tag_name,
        user_rating_tint,
    };

    let preview_config = parse_preview_config(doc).ok();
    let comments: Vec<GalleryComment> = parse_comments(doc);
    let state = GalleryState {
        gid: gid.to_string(),
        tags,
        preview_urls,
        preview_config,
        comments,
    };
    Some((detail, state))
}

fn is_valid_absolute_url(value: &str) -> bool {
    Url::parse(value)
        .map(|url| url.scheme() == "http" || url.scheme() == "https")
        .unwrap_or(false)
}

fn parse_cover_url(gm: ElementRef<'_>) -> Result<Url, EhError> {
    let html = first(gm, "div#gd1")
        .map(|node| node.inner_html())
        .ok_or_else(|| EhError::ParseFailed("cover container missing".into()))?;
    let start = html
        .find("url(")
        .ok_or_else(|| EhError::ParseFailed("cover url( missing".into()))?;
    let end = html
        .find(')')
        .filter(|end| *end > start + 4)
        .ok_or_else(|| EhError::ParseFailed("cover url ) missing".into()))?;
    let raw = html[start + 4..end].replace(['\'', '"'], "");
    Url::parse(&raw).map_err(|e| EhError::ParseFailed(format!("cover url: {e}")))
}

/// `parseGalleryTags(node:)` for the detail page's tag table.
pub fn parse_detail_tags(container: ElementRef<'_>) -> Result<Vec<GalleryTag>, EhError> {
    let mut tags = Vec::new();
    for row in all(container, "tr") {
        let Some(tc) = first(row, "td.tc") else {
            continue;
        };
        let tc_text = text(tc);
        if tc_text.is_empty() {
            continue;
        }
        let mut chars = tc_text.chars();
        chars.next_back();
        let namespace: String = chars.collect();
        let mut contents = Vec::new();
        for div in all(row, "div") {
            let raw_text = text(div);
            if raw_text.is_empty() {
                continue;
            }
            let Some(link) = first(div, "a") else {
                continue;
            };
            let Some(a_class) = attr(link, "class") else {
                continue;
            };
            let content_text = raw_text
                .split(" | ")
                .next()
                .unwrap_or(&raw_text)
                .to_string();
            contents.push(GalleryTagContent {
                raw_namespace: namespace.clone(),
                text: content_text,
                is_voted_up: a_class == "tup",
                is_voted_down: a_class == "tdn",
                background_color: None,
                vote_strength: tag_vote_strength(attr(div, "class").as_deref()),
            });
        }
        tags.push(GalleryTag::new(namespace, contents));
    }
    Ok(tags)
}

fn parse_favorite_slot(gdf: ElementRef<'_>) -> (Option<u8>, Option<String>) {
    let Some(link) = first(gdf, "a#favoritelink") else {
        return (None, None);
    };
    let name = text(link);
    if name.is_empty() {
        return (None, None);
    }
    let sprite_slot = first(gdf, "div#fav div[style]")
        .and_then(|div| attr(div, "style"))
        .and_then(|style| favorite_slot_from_sprite(&style));
    let slot = sprite_slot.or_else(|| default_favorite_slot(&name));
    (slot, Some(name))
}

/// `background-position:0px -21px` -> slot 1; slot 0 is at -2, each next 19 lower.
fn favorite_slot_from_sprite(style: &str) -> Option<u8> {
    let idx = style.find("background-position:")?;
    let rest = &style[idx + "background-position:".len()..];
    let position = rest.split(';').next()?;
    let vertical = position
        .split_whitespace()
        .filter_map(|token| token.replace("px", "").parse::<i32>().ok())
        .next_back()?;
    let steps = -vertical - 2;
    if steps >= 0 && steps % 19 == 0 && steps / 19 < 10 {
        Some((steps / 19) as u8)
    } else {
        None
    }
}

fn default_favorite_slot(name: &str) -> Option<u8> {
    let rest = name.strip_prefix("Favorites ")?;
    let slot: u8 = rest.parse().ok()?;
    (slot <= 9).then_some(slot)
}

/// `parsePreviewMode` + `parsePreviewConfig`.
pub fn parse_preview_config(doc: &Html) -> Result<PreviewConfig, EhError> {
    let large = if doc_first(doc, "div.gt100").is_some() {
        false
    } else if doc_first(doc, "div.gt200").is_some() {
        true
    } else {
        return Err(EhError::ParseFailed("preview mode missing".into()));
    };
    let gpc = doc_first(doc, "p.gpc")
        .map(text_raw)
        .ok_or_else(|| EhError::ParseFailed("preview gpc missing".into()))?;
    let start = gpc
        .find("Showing 1 - ")
        .map(|i| i + "Showing 1 - ".len())
        .ok_or_else(|| EhError::ParseFailed("gpc start missing".into()))?;
    let rest = &gpc[start..];
    let end = rest
        .find(" of ")
        .ok_or_else(|| EhError::ParseFailed("gpc end missing".into()))?;
    let single_page_count: u32 = rest[..end]
        .trim()
        .parse()
        .map_err(|_| EhError::ParseFailed("gpc count".into()))?;
    let factor = if large { 1 } else { 2 };
    let rows = if single_page_count <= 20 * factor {
        4
    } else if single_page_count <= 40 * factor {
        8
    } else if single_page_count <= 100 * factor {
        20
    } else if single_page_count <= 200 * factor {
        40
    } else {
        NORMAL_PREVIEW_ROWS[0]
    };
    Ok(PreviewConfig { rows, large })
}

/// `parsePreviewURLs(doc:)`: combined background-sprite URLs take priority,
/// standalone background URLs are the fallback.
pub fn parse_preview_urls_document(doc: &Html) -> Result<BTreeMap<u32, Url>, EhError> {
    let gdt =
        doc_first(doc, "div#gdt").ok_or_else(|| EhError::ParseFailed("gdt missing".into()))?;
    let combined = parse_combined_preview_urls(gdt);
    if combined.is_empty() {
        Ok(parse_standalone_preview_urls(gdt))
    } else {
        Ok(combined)
    }
}

pub fn parse_preview_urls(html: &str) -> Result<BTreeMap<u32, Url>, EhError> {
    let doc = Html::parse_document(html);
    parse_preview_urls_document(&doc)
}

fn parse_combined_preview_urls(gdt: ElementRef<'_>) -> BTreeMap<u32, Url> {
    let mut previews = BTreeMap::new();
    for anchor in all(gdt, "a") {
        let Some(div) = first(anchor, "div[title][style]") else {
            continue;
        };
        let (Some(style), Some(title)) = (attr(div, "style"), attr(div, "title")) else {
            continue;
        };
        let Some(a_idx) = style.find("width:") else {
            continue;
        };
        let width_start = a_idx + "width:".len();
        let Some(b_idx) = style[width_start..]
            .find("px;height:")
            .map(|i| i + width_start)
        else {
            continue;
        };
        let height_start = b_idx + "px;height:".len();
        let Some(c_idx) = style[height_start..]
            .find("px;background")
            .map(|i| i + height_start)
        else {
            continue;
        };
        let Some(d_idx) = style.find("url(") else {
            continue;
        };
        let url_start = d_idx + "url(".len();
        let Some(e_idx) = style[url_start..].find(") -").map(|i| i + url_start) else {
            continue;
        };
        let after_e = &style[e_idx + ") -".len()..];
        let Some(f_idx) = after_e.find("px ") else {
            continue;
        };
        let width = &style[width_start..b_idx];
        let height = &style[height_start..c_idx];
        let offset = &after_e[..f_idx];
        let url_string = style[url_start..e_idx].replace('\'', "");
        let Ok(plain) = Url::parse(&url_string) else {
            continue;
        };
        let Some(page) = parse_page_index_from_title(&title) else {
            continue;
        };
        previews.insert(page, combined_preview_url(&plain, width, height, offset));
    }
    previews
}

fn parse_standalone_preview_urls(gdt: ElementRef<'_>) -> BTreeMap<u32, Url> {
    let mut previews = BTreeMap::new();
    for anchor in all(gdt, "a") {
        let Some(div) = first(anchor, "div[title][style]") else {
            continue;
        };
        let (Some(style), Some(title)) = (attr(div, "style"), attr(div, "title")) else {
            continue;
        };
        let Some(d_idx) = style.find("url(") else {
            continue;
        };
        let url_start = d_idx + "url(".len();
        let Some(e_rel) = style[url_start..].find(')') else {
            continue;
        };
        let e_idx = url_start + e_rel;
        let url_string = style[url_start..e_idx].replace('\'', "");
        let Ok(url) = Url::parse(&url_string) else {
            continue;
        };
        let Some(page) = parse_page_index_from_title(&title) else {
            continue;
        };
        previews.insert(page, url);
    }
    previews
}

/// `parseThumbnailURLs`: the href of each `#gdt a` whose title-bearing div
/// names a page number.  These are `/s/` or `/mpv/` page URLs.
pub fn parse_thumbnail_urls_document(doc: &Html) -> Result<BTreeMap<u32, Url>, EhError> {
    let gdt =
        doc_first(doc, "div#gdt").ok_or_else(|| EhError::ParseFailed("gdt missing".into()))?;
    let mut thumbnails = BTreeMap::new();
    for anchor in all(gdt, "a") {
        let Some(href) = attr(anchor, "href") else {
            continue;
        };
        let Ok(url) = Url::parse(&href) else {
            continue;
        };
        let Some(div) = first(anchor, "div[title][style]") else {
            continue;
        };
        let Some(title) = attr(div, "title") else {
            continue;
        };
        let Some(page) = parse_page_index_from_title(&title) else {
            continue;
        };
        thumbnails.insert(page, url);
    }
    Ok(thumbnails)
}

pub fn parse_thumbnail_urls(html: &str) -> Result<BTreeMap<u32, Url>, EhError> {
    let doc = Html::parse_document(html);
    parse_thumbnail_urls_document(&doc)
}

fn parse_archive_url(node: ElementRef<'_>) -> Result<Url, EhError> {
    let link = first(node, "a").ok_or_else(|| EhError::ParseFailed("archive link".into()))?;
    if !text(link).contains("Archive Download") {
        return Err(EhError::ParseFailed("archive link label".into()));
    }
    let onclick =
        attr(link, "onclick").ok_or_else(|| EhError::ParseFailed("archive onclick".into()))?;
    let start = onclick
        .find("popUp('")
        .map(|i| i + "popUp('".len())
        .ok_or_else(|| EhError::ParseFailed("archive popup start".into()))?;
    let rest = &onclick[start..];
    let end = rest
        .find("',")
        .ok_or_else(|| EhError::ParseFailed("archive popup end".into()))?;
    Url::parse(&rest[..end]).map_err(|e| EhError::ParseFailed(format!("archive url: {e}")))
}

fn parse_archive_and_torrent(gd5: ElementRef<'_>) -> Result<(Option<Url>, u32), EhError> {
    let mut archive_url: Option<Url> = None;
    for paragraph in all(gd5, "p.g2.gsp") {
        if archive_url.is_none() {
            archive_url = parse_archive_url(paragraph).ok();
        } else {
            break;
        }
    }
    let mut torrent_count: Option<u32> = None;
    for paragraph in all(gd5, "p.g2") {
        if let Some(link) = first(paragraph, "a") {
            let link_text = text(link);
            if let (Some(start), Some(end)) =
                (link_text.find("Torrent Download ("), link_text.find(')'))
            {
                let num_start = start + "Torrent Download (".len();
                if end > num_start {
                    torrent_count = link_text[num_start..end].trim().parse::<u32>().ok();
                }
            }
        }
        if archive_url.is_none() {
            archive_url = parse_archive_url(paragraph).ok();
        }
    }
    let torrent_count =
        torrent_count.ok_or_else(|| EhError::ParseFailed("torrent count missing".into()))?;
    Ok((archive_url, torrent_count))
}

struct InfoPanel {
    posted_date: String,
    parent_url: String,
    visibility: String,
    language: String,
    file_size: String,
    size_type: String,
    page_count: String,
    favorited_count: String,
}

fn parse_info_panel(gdd: ElementRef<'_>) -> Result<InfoPanel, EhError> {
    let mut posted_date = String::new();
    let mut parent_url = String::new();
    let mut visibility = String::new();
    let mut language = String::new();
    let mut file_size = String::new();
    let mut size_type = String::new();
    let mut page_count = String::new();
    let mut favorited_count = String::new();

    for row in all(gdd, "tr") {
        let Some(gdt1) = first(row, "td.gdt1") else {
            continue;
        };
        let Some(gdt2) = first(row, "td.gdt2") else {
            continue;
        };
        let label = text(gdt1);
        let value = text(gdt2);
        let link_href = first(gdt2, "a").and_then(|a| attr(a, "href"));

        if label.contains("Posted") {
            posted_date = value.clone();
        }
        if label.contains("Parent") {
            parent_url = link_href.clone().unwrap_or_else(|| "None".to_string());
        }
        if label.contains("Visible") {
            visibility = value.clone();
        }
        if label.contains("Language") {
            if let Some(first_word) = value.split_whitespace().next() {
                language = first_word.to_string();
            }
        }
        if label.contains("File Size") {
            file_size = value
                .replace(" KiB", "")
                .replace(" MiB", "")
                .replace(" GiB", "");
            if value.contains("KiB") {
                size_type = "KiB".to_string();
            }
            if value.contains("MiB") {
                size_type = "MiB".to_string();
            }
            if value.contains("GiB") {
                size_type = "GiB".to_string();
            }
        }
        if label.contains("Length") {
            page_count = value.replace(" pages", "");
        }
        if label.contains("Favorited") {
            favorited_count = value
                .replace(" times", "")
                .replace("Never", "0")
                .replace("Once", "1");
        }
    }

    if [
        &posted_date,
        &parent_url,
        &visibility,
        &language,
        &file_size,
        &size_type,
        &page_count,
        &favorited_count,
    ]
    .iter()
    .any(|value| value.is_empty())
    {
        return Err(EhError::ParseFailed("info panel incomplete".into()));
    }

    Ok(InfoPanel {
        posted_date,
        parent_url,
        visibility,
        language,
        file_size,
        size_type,
        page_count,
        favorited_count,
    })
}

fn parse_detail_uploader(gd3: ElementRef<'_>) -> Option<String> {
    let gdn = first(gd3, "div#gdn")?;
    if let Some(link) = first(gdn, "a") {
        Some(text(link))
    } else {
        let value = text(gdn);
        (!value.is_empty()).then_some(value)
    }
}

/// Extracts a page's pixel size from a URL (exposed for callers that parse
/// MPV metadata outside `parse_mpv_keys`).
pub fn page_pixel_size_from_url(url: &Url) -> Option<PagePixelSize> {
    PagePixelSize::from_file_identifier_in(url)
}
