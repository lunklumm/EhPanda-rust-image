use serde::{Deserialize, Serialize};
use url::Url;

/// Search filter, ported field-for-field from Swift `Filter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub doujinshi: bool,
    pub manga: bool,
    pub artist_cg: bool,
    pub game_cg: bool,
    pub western: bool,
    pub non_h: bool,
    pub image_set: bool,
    pub cosplay: bool,
    pub asian_porn: bool,
    pub misc: bool,
    pub advanced: bool,
    pub only_with_torrents: bool,
    pub expunged_galleries: bool,
    pub min_rating_activated: bool,
    pub min_rating: u8,
    pub page_range_activated: bool,
    pub page_lower_bound: String,
    pub page_upper_bound: String,
    pub disable_language: bool,
    pub disable_uploader: bool,
    pub disable_tags: bool,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            doujinshi: false,
            manga: false,
            artist_cg: false,
            game_cg: false,
            western: false,
            non_h: false,
            image_set: false,
            cosplay: false,
            asian_porn: false,
            misc: false,
            advanced: false,
            only_with_torrents: false,
            expunged_galleries: false,
            min_rating_activated: false,
            min_rating: 2,
            page_range_activated: false,
            page_lower_bound: String::new(),
            page_upper_bound: String::new(),
            disable_language: false,
            disable_uploader: false,
            disable_tags: false,
        }
    }
}

impl Filter {
    /// Applies the filter to `url` exactly like Swift `URL.applyingFilter`.
    ///
    /// Order matters for byte-exact URL comparison:
    /// - basic: `f_cats` then `f_sto`/`f_sh`
    /// - advanced: `f_cats`, `f_srdd`, `f_spf`, `f_spt`, then
    ///   `advsearch`, `f_sto`, `f_sh`, `f_sfl`, `f_sfu`, `f_sft`.
    pub fn apply_to_url(&self, url: &mut Url) {
        let category_value: u32 = [
            (self.doujinshi, 2u32),
            (self.manga, 4),
            (self.artist_cg, 8),
            (self.game_cg, 16),
            (self.western, 512),
            (self.non_h, 256),
            (self.image_set, 32),
            (self.cosplay, 64),
            (self.asian_porn, 128),
            (self.misc, 1),
        ]
        .iter()
        .filter(|(enabled, _)| *enabled)
        .map(|(_, bit)| *bit)
        .sum();

        let mut query1: Vec<(String, String)> = Vec::new();
        let mut query2: Vec<(String, String)> = Vec::new();

        if category_value != 0 && category_value != 1023 {
            query1.push(("f_cats".to_string(), category_value.to_string()));
        }

        if !self.advanced {
            if self.only_with_torrents {
                query2.push(("f_sto".to_string(), "on".to_string()));
            }
            if self.expunged_galleries {
                query2.push(("f_sh".to_string(), "on".to_string()));
            }
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query1.into_iter().chain(query2) {
                pairs.append_pair(&k, &v);
            }
            return;
        }

        query2.push(("advsearch".to_string(), "1".to_string()));
        if self.only_with_torrents {
            query2.push(("f_sto".to_string(), "on".to_string()));
        }
        if self.expunged_galleries {
            query2.push(("f_sh".to_string(), "on".to_string()));
        }
        if self.min_rating_activated && (2..=5).contains(&self.min_rating) {
            query1.push(("f_srdd".to_string(), self.min_rating.to_string()));
        }
        if self.page_range_activated {
            let min = self.page_lower_bound.trim().parse::<u32>().ok();
            let max = self.page_upper_bound.trim().parse::<u32>().ok();
            match (min, max) {
                (Some(min), Some(max)) if min > 0 && max > 0 && min <= max => {
                    query1.push(("f_spf".to_string(), min.to_string()));
                    query1.push(("f_spt".to_string(), max.to_string()));
                }
                (Some(min), _) if min > 0 => {
                    query1.push(("f_spf".to_string(), min.to_string()));
                }
                (_, Some(max)) if max > 0 => {
                    query1.push(("f_spt".to_string(), max.to_string()));
                }
                _ => {}
            }
        }
        if self.disable_language {
            query2.push(("f_sfl".to_string(), "on".to_string()));
        }
        if self.disable_uploader {
            query2.push(("f_sfu".to_string(), "on".to_string()));
        }
        if self.disable_tags {
            query2.push(("f_sft".to_string(), "on".to_string()));
        }

        let mut pairs = url.query_pairs_mut();
        for (k, v) in query1.into_iter().chain(query2) {
            pairs.append_pair(&k, &v);
        }
    }
}
