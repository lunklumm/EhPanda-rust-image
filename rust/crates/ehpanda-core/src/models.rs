use std::collections::BTreeMap;

use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};
use url::Url;

/// Gallery host selector (Swift `GalleryHost`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum GalleryHost {
    #[default]
    Ehentai,
    Exhentai,
}

impl GalleryHost {
    pub fn base_url(self) -> Url {
        match self {
            GalleryHost::Ehentai => Url::parse("https://e-hentai.org/").expect("static url"),
            GalleryHost::Exhentai => Url::parse("https://exhentai.org/").expect("static url"),
        }
    }

    /// API endpoint used for gdata/MPV dispatch.  The Swift client routes
    /// `host.url + api.php`; the real service answers on api.<host> too, and
    /// that is what the domain resolver in DFRequest rewrites to.
    pub fn api_url(self) -> Url {
        match self {
            GalleryHost::Ehentai => {
                Url::parse("https://api.e-hentai.org/api.php").expect("static url")
            }
            GalleryHost::Exhentai => {
                Url::parse("https://api.exhentai.org/api.php").expect("static url")
            }
        }
    }

    pub fn cookie_hosts(self) -> &'static [&'static str] {
        match self {
            GalleryHost::Ehentai => &["e-hentai.org", "api.e-hentai.org", "forums.e-hentai.org"],
            GalleryHost::Exhentai => &["exhentai.org", "s.exhentai.org", "api.exhentai.org"],
        }
    }

    pub fn abbr(self) -> &'static str {
        match self {
            GalleryHost::Ehentai => "eh",
            GalleryHost::Exhentai => "ex",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GalleryVisibility {
    Visible,
    Hidden { reason: String },
}

impl GalleryVisibility {
    /// `GalleryVisibility.no(reason)` maps the site's `Expunged` reason here.
    pub fn from_site(value: &str) -> Option<Self> {
        if value == "Yes" {
            return Some(GalleryVisibility::Visible);
        }
        let start = value.find('(')?;
        let end = value[start + 1..].find(')')? + start + 1;
        Some(GalleryVisibility::Hidden {
            reason: value[start + 1..end].to_string(),
        })
    }

    pub fn is_visible(&self) -> bool {
        matches!(self, GalleryVisibility::Visible)
    }
}

/// Gallery category raw values exactly as published by the site (and Swift `Category`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Category {
    Doujinshi,
    Manga,
    #[serde(rename = "Artist CG")]
    ArtistCg,
    #[serde(rename = "Game CG")]
    GameCg,
    Western,
    #[serde(rename = "Non-H")]
    NonH,
    #[serde(rename = "Image Set")]
    ImageSet,
    Cosplay,
    #[serde(rename = "Asian Porn")]
    AsianPorn,
    Misc,
    Private,
    #[default]
    Unknown,
}

impl Category {
    pub fn from_raw(raw: &str) -> Option<Self> {
        Some(match raw.trim() {
            "Doujinshi" => Category::Doujinshi,
            "Manga" => Category::Manga,
            "Artist CG" => Category::ArtistCg,
            "Game CG" => Category::GameCg,
            "Western" => Category::Western,
            "Non-H" => Category::NonH,
            "Image Set" => Category::ImageSet,
            "Cosplay" => Category::Cosplay,
            "Asian Porn" => Category::AsianPorn,
            "Misc" => Category::Misc,
            "Private" => Category::Private,
            _ => return None,
        })
    }

    pub fn raw(&self) -> &'static str {
        match self {
            Category::Doujinshi => "Doujinshi",
            Category::Manga => "Manga",
            Category::ArtistCg => "Artist CG",
            Category::GameCg => "Game CG",
            Category::Western => "Western",
            Category::NonH => "Non-H",
            Category::ImageSet => "Image Set",
            Category::Cosplay => "Cosplay",
            Category::AsianPorn => "Asian Porn",
            Category::Misc => "Misc",
            Category::Private => "Private",
            Category::Unknown => "Unknown",
        }
    }

    /// Search-filter bit (Swift `Category.filterValue`).  `Private`/`Unknown`
    /// contribute no bit.
    pub fn filter_value(&self) -> u32 {
        match self {
            Category::Doujinshi => 2,
            Category::Manga => 4,
            Category::ArtistCg => 8,
            Category::GameCg => 16,
            Category::ImageSet => 32,
            Category::Cosplay => 64,
            Category::AsianPorn => 128,
            Category::NonH => 256,
            Category::Western => 512,
            Category::Misc => 1,
            Category::Private | Category::Unknown => 0,
        }
    }
}

/// Languages the detail panel recognises, matching the Swift `Language` raw values.
const KNOWN_LANGUAGES: &[&str] = &[
    "N/A",
    "Other",
    "Afrikaans",
    "Albanian",
    "Arabic",
    "Bengali",
    "Bosnian",
    "Bulgarian",
    "Burmese",
    "Catalan",
    "Cebuano",
    "Chinese",
    "Croatian",
    "Czech",
    "Danish",
    "Dutch",
    "English",
    "Esperanto",
    "Estonian",
    "Finnish",
    "French",
    "Georgian",
    "German",
    "Greek",
    "Hebrew",
    "Hindi",
    "Hmong",
    "Hungarian",
    "Indonesian",
    "Italian",
    "Japanese",
    "Kazakh",
    "Khmer",
    "Korean",
    "Kurdish",
    "Lao",
    "Latin",
    "Mongolian",
    "Ndebele",
    "Nepali",
    "Norwegian",
    "Oromo",
    "Pashto",
    "Persian",
    "Polish",
    "Portuguese",
    "Punjabi",
    "Romanian",
    "Russian",
    "Sango",
    "Serbian",
    "Shona",
    "Slovak",
    "Slovenian",
    "Somali",
    "Spanish",
    "Swahili",
    "Swedish",
    "Tagalog",
    "Thai",
    "Tigrinya",
    "Turkish",
    "Ukrainian",
    "Urdu",
    "Vietnamese",
    "Zulu",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Language(pub String);

impl Language {
    pub fn from_raw(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        KNOWN_LANGUAGES
            .iter()
            .find(|known| **known == trimmed)
            .map(|known| Language((*known).to_string()))
    }

    pub fn raw(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryTagContent {
    pub raw_namespace: String,
    pub text: String,
    #[serde(default)]
    pub is_voted_up: bool,
    #[serde(default)]
    pub is_voted_down: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vote_strength: Option<TagVoteStrength>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagVoteStrength {
    Weak,
    Active,
    Strong,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryTag {
    pub raw_namespace: String,
    pub contents: Vec<GalleryTagContent>,
}

impl GalleryTag {
    pub fn new(raw_namespace: impl Into<String>, contents: Vec<GalleryTagContent>) -> Self {
        Self {
            raw_namespace: raw_namespace.into(),
            contents,
        }
    }
}

/// One row of a gallery list (Swift `Gallery`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gallery {
    pub gid: String,
    pub token: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jpn_title: Option<String>,
    pub rating: f32,
    #[serde(default)]
    pub tags: Vec<GalleryTag>,
    pub category: Category,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    pub page_count: u32,
    pub posted_date: NaiveDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gallery_url: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_open_date: Option<NaiveDateTime>,
    #[serde(default)]
    pub is_expunged: bool,
    #[serde(default)]
    pub has_rated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_tag_index: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_tag_name: Option<String>,
}

impl Gallery {
    pub fn is_favorite(&self) -> bool {
        self.favorite_tag_index.is_some() || self.favorite_tag_name.is_some()
    }

    pub fn id(&self) -> &str {
        &self.gid
    }
}

/// Full gallery detail (Swift `GalleryDetail` plus the separate `GalleryState` payload).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryDetail {
    pub gid: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jpn_title: Option<String>,
    pub is_favorited: bool,
    pub visibility: GalleryVisibility,
    pub rating: f32,
    pub user_rating: f32,
    pub rating_count: i64,
    pub category: Category,
    pub language: Language,
    pub uploader: String,
    pub posted_date: NaiveDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_url: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_url: Option<Url>,
    pub favorited_count: u32,
    pub page_count: u32,
    pub size_count: f32,
    pub size_type: String,
    pub torrent_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_tag_index: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_tag_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_rating_tint: Option<UserRatingTint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserRatingTint {
    Red,
    Green,
    Blue,
}

/// Preview grid layout (Swift `PreviewConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewConfig {
    pub rows: u32,
    /// `gt200` thumbnails are larger and show 5 columns instead of 10.
    pub large: bool,
}

impl PreviewConfig {
    pub fn batch_size(&self) -> u32 {
        if self.large {
            5 * self.rows
        } else {
            10 * self.rows
        }
    }

    /// Zero-based index of the batch page that contains `index` (1-based page number).
    pub fn batch_index(&self, index: u32) -> u32 {
        index.saturating_sub(1) / self.batch_size().max(1)
    }

    /// 1-based inclusive range of pages covered by the batch containing `index`.
    pub fn batch_range(&self, index: u32) -> std::ops::RangeInclusive<u32> {
        let lower = self.batch_index(index) * self.batch_size() + 1;
        lower..=(lower + self.batch_size() - 1)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryComment {
    pub id: String,
    pub author: String,
    #[serde(default)]
    pub author_member_id: Option<String>,
    pub posted_at: NaiveDateTime,
    #[serde(default)]
    pub score: Option<String>,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub voted_up: bool,
    #[serde(default)]
    pub voted_down: bool,
    #[serde(default)]
    pub votable: bool,
    #[serde(default)]
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryState {
    pub gid: String,
    pub tags: Vec<GalleryTag>,
    pub preview_urls: BTreeMap<u32, Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_config: Option<PreviewConfig>,
    pub comments: Vec<GalleryComment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryDetailResponse {
    pub detail: GalleryDetail,
    pub state: GalleryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Canonical `/g/<gid>/<token>/` link from the detail page (`div.sb a`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gallery_url: Option<Url>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PageNumber {
    #[serde(default)]
    pub current: i32,
    #[serde(default)]
    pub maximum: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl PageNumber {
    pub fn is_single_page(&self) -> bool {
        self.current == 0 && self.maximum == 0 && self.next_cursor.is_none()
    }

    pub fn has_next_page(&self) -> bool {
        self.next_cursor.is_some() || self.current < self.maximum
    }

    /// Swift `PageNumber.advances(from:)`: a new page with a next page that
    /// differs from the previous page state.
    pub fn advances(&self, previous: &PageNumber) -> bool {
        self.has_next_page() && self != previous
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateSeekNavigation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_url: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_url: Option<Url>,
    pub minimum_date: NaiveDate,
    pub maximum_date: NaiveDate,
}

impl DateSeekNavigation {
    /// Appends `seek=YYYY-MM-DD` to the newer/older link, matching Swift.
    pub fn seek_url(&self, date: NaiveDate, newer: bool) -> Option<Url> {
        let base = if newer {
            self.newer_url.clone()?
        } else {
            self.older_url.clone()?
        };
        let mut url = base;
        url.query_pairs_mut()
            .append_pair("seek", &date.format("%Y-%m-%d").to_string());
        Some(url)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryListResult {
    pub page_number: PageNumber,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_seek_navigation: Option<DateSeekNavigation>,
    pub galleries: Vec<Gallery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FavoritesSortOrder {
    LastUpdateTime,
    FavoritedTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FavoritesGalleriesResult {
    pub page_number: PageNumber,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_seek_navigation: Option<DateSeekNavigation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<FavoritesSortOrder>,
    pub galleries: Vec<Gallery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PagePixelSize {
    pub width: u32,
    pub height: u32,
}

impl PagePixelSize {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        if width > 0 && height > 0 {
            Some(Self { width, height })
        } else {
            None
        }
    }

    /// Extracts `<width>-<height>` from the site's file identifier:
    /// `<40 hex>-<bytes>-<width>-<height>-<type>[_<size>][.ext]`.
    pub fn from_file_identifier_in(url: &Url) -> Option<Self> {
        let re = regex::Regex::new(
            r"^[0-9a-f]{40}-[0-9]+-([0-9]+)-([0-9]+)-[0-9a-z]+(?:_[0-9a-z]+)?(?:\.[0-9a-z]+)?$",
        )
        .ok()?;
        for component in url.path_segments()? {
            if let Some(caps) = re.captures(component) {
                let width: u32 = caps.get(1)?.as_str().parse().ok()?;
                let height: u32 = caps.get(2)?.as_str().parse().ok()?;
                if let Some(size) = Self::new(width, height) {
                    return Some(size);
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalImageInfo {
    pub index: u32,
    pub image_url: Url,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_image_url: Option<Url>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MPVImageList {
    pub key: String,
    pub image_keys: BTreeMap<u32, String>,
    pub original_sizes: BTreeMap<u32, PagePixelSize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MPVImageInfo {
    pub image_url: Url,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_image_url: Option<Url>,
    pub skip_server_identifier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageLink {
    pub page: u32,
    pub page_url: Url,
}
