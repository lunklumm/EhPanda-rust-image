use chrono::NaiveDateTime;
use scraper::{ElementRef, Html};
use url::Url;

use crate::error::EhError;
use crate::models::{
    Category, Gallery, GalleryTag, GalleryTagContent, TagVoteStrength, UserRatingTint,
};
use crate::urls::parse_gallery_identifiers;

use super::dom::*;
use super::misc::{parse_page_index_from_title, parse_response_error};

pub const TORRENT_DOWNLOAD: &str = "https://ehgt.org/g/t.png";
pub const TORRENT_DOWNLOAD_INVALID: &str = "https://ehgt.org/g/td.png";

#[derive(Debug, Clone)]
pub(crate) struct RatingResult {
    pub img_rating: f32,
    pub text_rating: Option<f32>,
    pub contains_user_rating: bool,
    pub user_rating_tint: Option<UserRatingTint>,
}

#[derive(Debug, Clone)]
pub(crate) struct ThumbnailPanelInfo {
    pub cover_url: Url,
    pub category: Category,
    pub rating: f32,
    pub published_date: NaiveDateTime,
    pub page_count: u32,
    pub uploader: Option<String>,
    pub has_rated: bool,
    pub is_expunged: bool,
    pub favorite_tag_index: Option<u8>,
    pub favorite_tag_name: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct GalleryTitleInfo {
    pub title: String,
    pub url: Url,
    pub gid: String,
    pub token: String,
}

/// Parses a list page.  An explicit error banner wins over an empty row list,
/// matching Swift `parseGalleries`.
pub fn parse_galleries(html: &str) -> Result<Vec<Gallery>, EhError> {
    let doc = Html::parse_document(html);
    let galleries = match parse_display_mode(&doc).as_deref() {
        Some("Minimal") => parse_minimal_mode(&doc, false),
        Some("Minimal+") => parse_minimal_mode(&doc, true),
        Some("Compact") => parse_compact_mode(&doc),
        Some("Extended") => parse_extended_mode(&doc),
        Some("Thumbnail") => parse_thumbnail_mode(&doc),
        _ => parse_compact_mode(&doc),
    };
    if galleries.is_empty() {
        if let Some(error) = parse_response_error(&doc) {
            return Err(error);
        }
    }
    Ok(galleries)
}

pub fn parse_galleries_document(doc: &Html) -> Result<Vec<Gallery>, EhError> {
    let galleries = match parse_display_mode(doc).as_deref() {
        Some("Minimal") => parse_minimal_mode(doc, false),
        Some("Minimal+") => parse_minimal_mode(doc, true),
        Some("Compact") => parse_compact_mode(doc),
        Some("Extended") => parse_extended_mode(doc),
        Some("Thumbnail") => parse_thumbnail_mode(doc),
        _ => parse_compact_mode(doc),
    };
    if galleries.is_empty() {
        if let Some(error) = parse_response_error(doc) {
            return Err(error);
        }
    }
    Ok(galleries)
}

/// Returns the selected display mode text (`Compact`, `Minimal+`, ...).
pub fn parse_display_mode(doc: &Html) -> Option<String> {
    let container = doc_first(doc, "div#dms").or_else(|| doc_first(doc, "div.searchnav"))?;
    let select = first(container, "select[onchange*='inline_set=dm_']")?;
    let option = first(select, "option[selected]")?;
    Some(text(option))
}

fn parse_minimal_mode(doc: &Html, parses_tags: bool) -> Vec<Gallery> {
    let mut galleries = Vec::new();
    for row in doc_all(doc, "tr") {
        let Some(panel_node) = first(row, "td.gl2m") else {
            continue;
        };
        let Some(title_node) = first(row, "td.gl3m.glname") else {
            continue;
        };
        let Some(panel) = parse_thumbnail_panel(panel_node).ok() else {
            continue;
        };
        let Some(title_info) = parse_gallery_title(title_node).ok() else {
            continue;
        };
        let tags = if parses_tags {
            first(row, "div.gltm")
                .and_then(|node| parse_list_tags(node).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let uploader = parse_uploader_from_row(row).ok();
        galleries.push(build_gallery(title_info, panel, tags, uploader));
    }
    galleries
}

fn parse_compact_mode(doc: &Html) -> Vec<Gallery> {
    let mut galleries = Vec::new();
    for row in doc_all(doc, "tr") {
        let Some(panel_node) = first(row, "td.gl2c") else {
            continue;
        };
        let Some(title_node) = first(row, "td.gl3c.glname") else {
            continue;
        };
        let Some(panel) = parse_thumbnail_panel(panel_node).ok() else {
            continue;
        };
        let Some(title_info) = parse_gallery_title(title_node).ok() else {
            continue;
        };
        let tags = parse_list_tags(title_node).unwrap_or_default();
        let uploader = parse_uploader_from_row(row).ok();
        galleries.push(build_gallery(title_info, panel, tags, uploader));
    }
    galleries
}

fn parse_extended_mode(doc: &Html) -> Vec<Gallery> {
    let mut galleries = Vec::new();
    for row in doc_all(doc, "tr") {
        if first(row, "div.gl3e").is_none() {
            continue;
        }
        // Swift takes the next sibling of div.gl3e as the title container (the
        // anchor wrapping div.gl4e); searching the row for the first glink yields
        // the same element without relying on whitespace-only text siblings.
        let Some(panel) = parse_thumbnail_panel(row).ok() else {
            continue;
        };
        let Some(title_info) = parse_gallery_title(row).ok() else {
            continue;
        };
        let tags = parse_list_tags(row).unwrap_or_default();
        let uploader = panel.uploader.clone();
        galleries.push(build_gallery(title_info, panel, tags, uploader));
    }
    galleries
}

fn parse_thumbnail_mode(doc: &Html) -> Vec<Gallery> {
    let mut galleries = Vec::new();
    for tile in doc_all(doc, "div.gl1t") {
        let Some(panel) = parse_thumbnail_panel(tile).ok() else {
            continue;
        };
        let Some(title_info) = parse_gallery_title(tile).ok() else {
            continue;
        };
        let tags = first(tile, "div.gl6t")
            .and_then(|node| parse_list_tags(node).ok())
            .unwrap_or_default();
        galleries.push(build_gallery(title_info, panel, tags, None));
    }
    galleries
}

fn build_gallery(
    title_info: GalleryTitleInfo,
    panel: ThumbnailPanelInfo,
    tags: Vec<GalleryTag>,
    uploader: Option<String>,
) -> Gallery {
    Gallery {
        gid: title_info.gid,
        token: title_info.token,
        title: title_info.title,
        jpn_title: None,
        rating: panel.rating,
        tags,
        category: panel.category,
        uploader,
        page_count: panel.page_count,
        posted_date: panel.published_date,
        cover_url: Some(panel.cover_url),
        gallery_url: Some(title_info.url),
        last_open_date: None,
        is_expunged: panel.is_expunged,
        has_rated: panel.has_rated,
        favorite_tag_index: panel.favorite_tag_index,
        favorite_tag_name: panel.favorite_tag_name,
    }
}

pub(crate) fn parse_thumbnail_panel(
    container: ElementRef<'_>,
) -> Result<ThumbnailPanelInfo, EhError> {
    let mut cover_url: Option<Url> = None;
    let mut category: Option<Category> = None;
    let mut published_date: Option<NaiveDateTime> = None;
    let mut page_count: Option<u32> = None;
    let mut uploader: Option<String> = None;

    for div in all(container, "div") {
        if let Some(img) = first(div, "img") {
            if let Some(src) = attr(img, "data-src").or_else(|| attr(img, "src")) {
                let is_placeholder = src == TORRENT_DOWNLOAD
                    || src == TORRENT_DOWNLOAD_INVALID
                    || attr(img, "alt").as_deref() == Some("T");
                if !is_placeholder {
                    if let Ok(url) = Url::parse(&src) {
                        cover_url = Some(url);
                    }
                }
            }
        }
        let div_text = text(div);
        if let Some(cat) = Category::from_raw(&div_text) {
            category = Some(cat);
        }
        if let Some(onclick) = attr(div, "onclick") {
            if !onclick.is_empty() {
                if let Ok(date) = NaiveDateTime::parse_from_str(div_text.trim(), "%Y-%m-%d %H:%M") {
                    published_date = Some(date);
                }
            }
        }
        let parts: Vec<&str> = div_text.split(' ').collect();
        if parts.len() == 2 && (parts[1] == "page" || parts[1] == "pages") {
            if let Ok(count) = parts[0].parse::<u32>() {
                page_count = Some(count);
            }
        }
        if let Some(link) = first(div, "a") {
            if attr(link, "href")
                .map(|href| href.contains("uploader"))
                .unwrap_or(false)
            {
                uploader = Some(text(link));
            }
        } else if div_text == "(Disowned)" {
            uploader = Some(div_text);
        }
    }

    let cover_url = cover_url.ok_or_else(|| EhError::ParseFailed("list cover missing".into()))?;
    let category = category.ok_or_else(|| EhError::ParseFailed("list category missing".into()))?;
    let rating = parse_rating(container).map_err(|_| EhError::ParseFailed("list rating".into()))?;
    let published_date =
        published_date.ok_or_else(|| EhError::ParseFailed("list published date".into()))?;
    let page_count = page_count.ok_or_else(|| EhError::ParseFailed("list page count".into()))?;

    let posted_node = first(container, "div[id^='posted']");
    let favorite = parse_favorite_mark(posted_node);
    let is_expunged = posted_node.and_then(|node| first(node, "s")).is_some();

    Ok(ThumbnailPanelInfo {
        cover_url,
        category,
        rating: rating.img_rating,
        published_date,
        page_count,
        uploader,
        has_rated: rating.contains_user_rating,
        is_expunged,
        favorite_tag_index: favorite.0,
        favorite_tag_name: favorite.1,
    })
}

fn favorite_slot_from_colour(colour: &str) -> Option<u8> {
    Some(match colour.to_ascii_lowercase().as_str() {
        "000" => 0,
        "f00" => 1,
        "fa0" => 2,
        "dd0" => 3,
        "080" => 4,
        "9f4" => 5,
        "4bf" => 6,
        "00f" => 7,
        "508" => 8,
        "e8e" => 9,
        _ => return None,
    })
}

/// `parseFavoriteMark`: date box with `popUp` onclick, border colour and title.
fn parse_favorite_mark(posted_node: Option<ElementRef<'_>>) -> (Option<u8>, Option<String>) {
    let Some(node) = posted_node else {
        return (None, None);
    };
    let Some(onclick) = attr(node, "onclick") else {
        return (None, None);
    };
    if !onclick.contains("popUp") {
        return (None, None);
    }
    let Some(style) = attr(node, "style") else {
        return (None, None);
    };
    let Some(title) = attr(node, "title") else {
        return (None, None);
    };
    if title.is_empty() {
        return (None, None);
    }
    let colour = style.find("border-color:#").and_then(|idx| {
        let rest = &style[idx + "border-color:#".len()..];
        rest.split(';').next().map(|s| s.to_string())
    });
    (
        colour.and_then(|c| favorite_slot_from_colour(&c)),
        Some(title),
    )
}

/// `parseGalleryTitle`: locates the first glink node and extracts its label,
/// href and the `/g/<gid>/<token>/` identifiers.
pub(crate) fn parse_gallery_title(container: ElementRef<'_>) -> Result<GalleryTitleInfo, EhError> {
    let glink =
        find_glink(container).ok_or_else(|| EhError::ParseFailed("glink missing".into()))?;
    let title = text(glink);
    let href = parent_or_grandparent_href(glink)
        .ok_or_else(|| EhError::ParseFailed("glink href missing".into()))?;
    let url = Url::parse(&href).map_err(|_| EhError::ParseFailed("glink url invalid".into()))?;
    let (gid, token) = parse_gallery_identifiers(&url)
        .ok_or_else(|| EhError::ParseFailed("glink gid/token missing".into()))?;
    Ok(GalleryTitleInfo {
        title,
        url,
        gid,
        token,
    })
}

/// `parseGalleryTags` for list rows: divs with class `gt`/`gtl` and a non-empty
/// `title` attribute of the form `namespace:content`.
pub fn parse_list_tags(container: ElementRef<'_>) -> Result<Vec<GalleryTag>, EhError> {
    let mut namespaces: Vec<String> = Vec::new();
    let mut grouped: Vec<(String, Vec<GalleryTagContent>)> = Vec::new();

    for tag_link in all(container, "div") {
        let Some(class_attr) = attr(tag_link, "class") else {
            continue;
        };
        if class_attr != "gt" && class_attr != "gtl" && class_attr != "gtw" {
            // Swift compares className against exactly "gt"/"gtl"; gtw appears
            // combined with those in real markup as multiple tokens.
            let tokens: Vec<&str> = class_attr.split_whitespace().collect();
            if !tokens.iter().any(|t| *t == "gt" || *t == "gtl") {
                continue;
            }
        }
        let Some(title_attr) = attr(tag_link, "title") else {
            continue;
        };
        if title_attr.is_empty() {
            continue;
        }
        let parts: Vec<&str> = title_attr
            .split(':')
            .filter(|part| !part.is_empty())
            .collect();
        if parts.len() != 2 {
            continue;
        }
        let namespace = parts[0].to_string();
        let content_text = parts[1].to_string();
        let mut background_color = None;
        if let Some(style) = attr(tag_link, "style") {
            if let Some(start) = style.find("background:radial-gradient(#") {
                let rest = &style[start + "background:radial-gradient(#".len()..];
                let until_paren = rest.split(')').next().unwrap_or("");
                if let Some(hex) = until_paren.split(",#").last() {
                    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                        background_color = Some(hex.to_string());
                    }
                }
            }
        }
        let vote_strength = tag_vote_strength(attr(tag_link, "class").as_deref());
        let content = GalleryTagContent {
            raw_namespace: namespace.clone(),
            text: content_text,
            is_voted_up: false,
            is_voted_down: false,
            background_color,
            vote_strength,
        };
        if let Some((_, list)) = grouped.iter_mut().find(|(ns, _)| *ns == namespace) {
            list.push(content);
        } else {
            namespaces.push(namespace.clone());
            grouped.push((namespace, vec![content]));
        }
    }

    Ok(grouped
        .into_iter()
        .map(|(ns, contents)| GalleryTag::new(ns, contents))
        .collect())
}

/// `tagVoteStrength`: `gtw` weak, `gtl` active, `gt` strong.
pub(crate) fn tag_vote_strength(css_classes: Option<&str>) -> Option<TagVoteStrength> {
    let tokens: Vec<&str> = css_classes.unwrap_or("").split_whitespace().collect();
    if tokens.contains(&"gtw") {
        Some(TagVoteStrength::Weak)
    } else if tokens.contains(&"gtl") {
        Some(TagVoteStrength::Active)
    } else if tokens.contains(&"gt") {
        Some(TagVoteStrength::Strong)
    } else {
        None
    }
}

/// `parseUploader(node:)`: uploader link inside `td.glhide` divs, skipping
/// rows that describe page counts, or `(Disowned)`.
pub(crate) fn parse_uploader_from_row(row: ElementRef<'_>) -> Result<String, EhError> {
    let mut uploader: Option<String> = None;
    for cell in all(row, "td") {
        if !has_class_containing(cell, "glhide") {
            continue;
        }
        for div in all(cell, "div") {
            let div_text = text(div);
            if div_text.contains("page") || div_text.contains("pages") {
                continue;
            }
            if let Some(link) = first(div, "a") {
                if attr(link, "href")
                    .map(|href| href.contains("uploader"))
                    .unwrap_or(false)
                {
                    uploader = Some(text(link));
                }
            } else if div_text == "(Disowned)" {
                uploader = Some(div_text);
            }
        }
    }
    uploader.ok_or_else(|| EhError::ParseFailed("uploader missing".into()))
}

/// `parseRating(node:)`: first `div` whose class contains `ir` and has a
/// non-empty style.  Ratings are encoded in the `background-position` pixel
/// offsets of the star sprite.
pub(crate) fn parse_rating(node: ElementRef<'_>) -> Result<RatingResult, EhError> {
    let mut tmp_style: Option<String> = None;
    let mut contains_user_rating = false;
    let mut user_rating_tint = None;

    for div in all(node, "div") {
        let Some(class_attr) = attr(div, "class") else {
            continue;
        };
        if !class_attr.contains("ir") {
            continue;
        }
        let Some(style) = attr(div, "style") else {
            continue;
        };
        if style.is_empty() {
            continue;
        }
        if tmp_style.is_some() {
            break;
        }
        contains_user_rating = class_attr != "ir";
        for token in class_attr.split_whitespace() {
            match token {
                "irr" => user_rating_tint = Some(UserRatingTint::Red),
                "irg" => user_rating_tint = Some(UserRatingTint::Green),
                "irb" => user_rating_tint = Some(UserRatingTint::Blue),
                _ => {}
            }
            if user_rating_tint.is_some() {
                break;
            }
        }
        tmp_style = Some(style);
    }

    let style = tmp_style.ok_or_else(|| EhError::ParseFailed("rating style missing".into()))?;
    let mut rating: Option<f32> = None;
    if style.contains("0px") {
        rating = Some(5.0);
    }
    if style.contains("-16px") {
        rating = Some(4.0);
    }
    if style.contains("-32px") {
        rating = Some(3.0);
    }
    if style.contains("-48px") {
        rating = Some(2.0);
    }
    if style.contains("-64px") {
        rating = Some(1.0);
    }
    if style.contains("-80px") {
        rating = Some(0.0);
    }
    let mut rating = rating.ok_or_else(|| EhError::ParseFailed("rating offset missing".into()))?;
    if style.contains("-21px") {
        rating -= 0.5;
    }

    let text_rating = first(node, "td#rating_label").and_then(|label| {
        let raw = text_raw(label);
        let cleaned = raw
            .trim()
            .replace("Average: ", "")
            .replace("Not Yet Rated", "0");
        cleaned.trim().parse::<f32>().ok()
    });

    Ok(RatingResult {
        img_rating: rating,
        text_rating,
        contains_user_rating,
        user_rating_tint,
    })
}

pub(crate) fn parse_publish_date(raw: &str) -> Result<NaiveDateTime, EhError> {
    NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M")
        .map_err(|_| EhError::ParseFailed(format!("publish date: {raw}")))
}

#[allow(dead_code)]
pub(crate) fn page_from_title_title(title: &str) -> Option<u32> {
    parse_page_index_from_title(title)
}
