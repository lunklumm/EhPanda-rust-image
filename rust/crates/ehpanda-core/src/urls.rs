use url::Url;

use crate::filter::Filter;
use crate::models::{FavoritesSortOrder, GalleryHost};

fn append_query(mut url: Url, pairs: &[(&str, &str)]) -> Url {
    {
        let mut q = url.query_pairs_mut();
        for (k, v) in pairs {
            q.append_pair(k, v);
        }
    }
    url
}

fn apply_filter(mut url: Url, filter: &Filter) -> Url {
    filter.apply_to_url(&mut url);
    url
}

pub fn search_list_url(host: GalleryHost, keyword: &str, filter: &Filter) -> Url {
    let url = append_query(host.base_url(), &[("f_search", keyword)]);
    apply_filter(url, filter)
}

pub fn more_search_list_url(
    host: GalleryHost,
    keyword: &str,
    filter: &Filter,
    cursor: &str,
) -> Url {
    let url = append_query(host.base_url(), &[("f_search", keyword), ("next", cursor)]);
    apply_filter(url, filter)
}

pub fn front_page_list_url(host: GalleryHost, filter: &Filter) -> Url {
    apply_filter(host.base_url(), filter)
}

pub fn more_front_page_list_url(host: GalleryHost, filter: &Filter, cursor: &str) -> Url {
    let url = append_query(host.base_url(), &[("next", cursor)]);
    apply_filter(url, filter)
}

pub fn popular_list_url(host: GalleryHost, filter: &Filter) -> Url {
    let url = host.base_url().join("popular").expect("relative path");
    apply_filter(url, filter)
}

pub fn watched_list_url(host: GalleryHost, filter: &Filter, keyword: &str) -> Url {
    let mut url = host.base_url().join("watched").expect("relative path");
    if !keyword.is_empty() {
        url = append_query(url, &[("f_search", keyword)]);
    }
    apply_filter(url, filter)
}

pub fn more_watched_list_url(
    host: GalleryHost,
    filter: &Filter,
    cursor: &str,
    keyword: &str,
) -> Url {
    let mut url = append_query(
        host.base_url().join("watched").expect("relative path"),
        &[("next", cursor)],
    );
    if !keyword.is_empty() {
        url = append_query(url, &[("f_search", keyword)]);
    }
    apply_filter(url, filter)
}

pub fn favorites_list_url(
    host: GalleryHost,
    fav_index: i32,
    keyword: &str,
    sort_order: Option<FavoritesSortOrder>,
) -> Url {
    let mut url = host
        .base_url()
        .join("favorites.php")
        .expect("relative path");
    if fav_index != -1 {
        url = append_query(url, &[("favcat", &fav_index.to_string())]);
    } else {
        url = append_query(url, &[("favcat", "all")]);
    }
    if !keyword.is_empty() {
        url = append_query(
            url,
            &[
                ("f_search", keyword),
                ("sn", "on"),
                ("st", "on"),
                ("sf", "on"),
            ],
        );
    }
    if let Some(order) = sort_order {
        let value = match order {
            FavoritesSortOrder::FavoritedTime => "fs_f",
            FavoritesSortOrder::LastUpdateTime => "fs_p",
        };
        url = append_query(url, &[("inline_set", value)]);
    }
    url
}

pub fn more_favorites_list_url(
    host: GalleryHost,
    fav_index: i32,
    cursor: &str,
    keyword: &str,
) -> Url {
    let mut url = append_query(
        host.base_url()
            .join("favorites.php")
            .expect("relative path"),
        &[("next", cursor)],
    );
    if fav_index != -1 {
        url = append_query(url, &[("favcat", &fav_index.to_string())]);
    } else {
        url = append_query(url, &[("favcat", "all")]);
    }
    if !keyword.is_empty() {
        url = append_query(
            url,
            &[
                ("f_search", keyword),
                ("sn", "on"),
                ("st", "on"),
                ("sf", "on"),
            ],
        );
    }
    url
}

pub fn toplists_list_url(host: GalleryHost, cat_index: u32, page_num: Option<u32>) -> Url {
    let mut url = host.base_url().join("toplist.php").expect("relative path");
    let tl = cat_index.to_string();
    url = append_query(url, &[("tl", &tl)]);
    if let Some(page) = page_num {
        let p = page.to_string();
        url = append_query(url, &[("p", &p)]);
    }
    url
}

pub fn gallery_detail_url(gallery_url: &Url) -> Url {
    let mut url = gallery_url.clone();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("hc", "1");
    }
    url
}

pub fn detail_page_url(gallery_url: &Url, page_num: u32) -> Url {
    let mut url = gallery_url.clone();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("p", &page_num.to_string());
    }
    url
}

pub fn gallery_torrents_url(host: GalleryHost, gid: &str, token: &str) -> Url {
    let url = host
        .base_url()
        .join("gallerytorrents.php")
        .expect("relative path");
    append_query(url, &[("gid", gid), ("t", token)])
}

pub fn add_favorite_url(host: GalleryHost, gid: &str, token: &str) -> Url {
    let url = host
        .base_url()
        .join("gallerypopups.php")
        .expect("relative path");
    let url = append_query(url, &[("gid", gid), ("t", token)]);
    append_query(url, &[("act", "addfav")])
}

pub fn combined_preview_url(plain: &Url, width: &str, height: &str, offset: &str) -> Url {
    let mut url = plain.clone();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("ehpandaWidth", width);
        q.append_pair("ehpandaHeight", height);
        q.append_pair("ehpandaOffset", offset);
    }
    url
}

pub fn user_config_url(host: GalleryHost) -> Url {
    host.base_url().join("uconfig.php").expect("relative path")
}

/// Parses the gallery identifiers out of a `/g/<gid>/<token>/` URL (optionally
/// with extra path components, which the site tolerates).
pub fn parse_gallery_identifiers(url: &Url) -> Option<(String, String)> {
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
    let kind = segments.next()?;
    let gid = segments.next()?;
    if kind != "g" || gid.is_empty() || !gid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let token = segments.next()?;
    if token.is_empty() {
        return None;
    }
    Some((gid.to_string(), token.to_string()))
}

/// Accepts `https://e-hentai.org/g/<gid>/<token>/`, `exhentai.org/g/...`
/// without a scheme, or a bare numeric gid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GalleryInput {
    pub host: GalleryHost,
    pub gid: String,
    pub token: Option<String>,
    pub url: Url,
}

impl GalleryInput {
    pub fn parse(input: &str, default_host: GalleryHost) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.chars().all(|c| c.is_ascii_digit()) {
            let host = default_host;
            let mut url = host.base_url();
            url.set_path(&format!("/g/{trimmed}/"));
            return Some(Self {
                host,
                gid: trimmed.to_string(),
                token: None,
                url,
            });
        }

        let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            trimmed.to_string()
        } else {
            format!("https://{}", trimmed.trim_start_matches("//"))
        };
        let url = Url::parse(&with_scheme).ok()?;
        let host = match url.host_str()?.to_ascii_lowercase().as_str() {
            "e-hentai.org" | "www.e-hentai.org" => GalleryHost::Ehentai,
            "exhentai.org" | "www.exhentai.org" => GalleryHost::Exhentai,
            _ => return None,
        };
        let (gid, token) = parse_gallery_identifiers(&url)?;
        Some(Self {
            host,
            gid,
            token: Some(token),
            url,
        })
    }
}

/// `is_mpv_url` from Swift `GalleryURLParser`: path starts with `/mpv/`.
pub fn is_mpv_url(url: &Url) -> bool {
    url.path_segments()
        .and_then(|mut segments| segments.find(|s| !s.is_empty()))
        .map(|first| first == "mpv")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_url_matches_swift_order() {
        let filter = Filter::default();
        let url = search_list_url(GalleryHost::Ehentai, "baseline", &filter);
        assert_eq!(url.as_str(), "https://e-hentai.org/?f_search=baseline");
    }

    #[test]
    fn advanced_filter_ordering() {
        let filter = Filter {
            advanced: true,
            doujinshi: true,
            min_rating_activated: true,
            min_rating: 4,
            page_range_activated: true,
            page_lower_bound: "2".into(),
            page_upper_bound: "10".into(),
            expunged_galleries: true,
            disable_tags: true,
            ..Default::default()
        };
        let url = front_page_list_url(GalleryHost::Ehentai, &filter);
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("f_cats".to_string(), "2".to_string()),
                ("f_srdd".to_string(), "4".to_string()),
                ("f_spf".to_string(), "2".to_string()),
                ("f_spt".to_string(), "10".to_string()),
                ("advsearch".to_string(), "1".to_string()),
                ("f_sh".to_string(), "on".to_string()),
                ("f_sft".to_string(), "on".to_string()),
            ]
        );
    }

    #[test]
    fn gallery_identifiers_are_extracted() {
        let url = Url::parse("https://e-hentai.org/g/123/token/").unwrap();
        assert_eq!(
            parse_gallery_identifiers(&url),
            Some(("123".to_string(), "token".to_string()))
        );
        let input =
            GalleryInput::parse("https://exhentai.org/g/456/abc/", GalleryHost::Ehentai).unwrap();
        assert_eq!(input.host, GalleryHost::Exhentai);
        assert_eq!(input.gid, "456");
        assert_eq!(input.token.as_deref(), Some("abc"));
    }
}
