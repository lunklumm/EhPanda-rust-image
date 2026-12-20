use chrono::NaiveDateTime;
use scraper::{Html, Selector};
use url::Url;

use crate::models::GalleryComment;

use super::dom::*;

/// Port of `Parser.parseComments` (metadata + plain-text body).
///
/// The Swift version also preserves inline formatting as `CommentContent`
/// runs; the Rust MVP keeps the body as plain text, which is enough for the
/// detail page's comment count and text display.  All other fields (author,
/// member id, score, vote state, editable flag) follow the Swift parser.
pub fn parse_comments(doc: &Html) -> Vec<GalleryComment> {
    let mut comments = Vec::new();
    let Ok(c1_selector) = Selector::parse("div.c1") else {
        return comments;
    };

    for cdiv in doc_all(doc, "div#cdiv") {
        for c1 in cdiv.select(&c1_selector) {
            let Some(c3) = first(c1, "div.c3") else {
                continue;
            };
            let c3_text = text_raw(c3);
            let Some(c6) = first(c1, "div.c6") else {
                continue;
            };
            let Some(comment_id) = attr(c6, "id").map(|id| id.replace("comment_", "")) else {
                continue;
            };
            let Some(posted_start) = c3_text.find("Posted on ") else {
                continue;
            };
            let Some(by_marker) = c3_text.find(" by:") else {
                continue;
            };
            if posted_start + "Posted on ".len() > by_marker {
                continue;
            }
            let comment_time = &c3_text[posted_start + "Posted on ".len()..by_marker];
            let author = c3_text[by_marker + " by:".len()..]
                .trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}')
                .to_string();

            let score = first(c1, "div.c5.nosel")
                .and_then(|c5| first(c5, "span"))
                .map(text);

            let author_member_id = c3
                .select(&Selector::parse("a").expect("static selector"))
                .filter_map(|link| attr(link, "href"))
                .find_map(|href| {
                    let url = Url::parse(&href).ok()?;
                    if url.scheme() != "https"
                        || url.host_str() != Some("forums.e-hentai.org")
                        || url.path() != "/index.php"
                    {
                        return None;
                    }
                    let value = url
                        .query_pairs()
                        .find(|(k, _)| k == "showuser")
                        .map(|(_, v)| v.into_owned())?;
                    if !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()) {
                        Some(value)
                    } else {
                        None
                    }
                });

            let mut voted_up = false;
            let mut voted_down = false;
            let mut votable = false;
            let mut editable = false;
            if let Some(c4) = first(c1, "div.c4.nosel") {
                for link in all(c4, "a") {
                    match (attr(link, "id"), attr(link, "style")) {
                        (Some(id), Some(style)) => {
                            if id.contains("vote_up") {
                                votable = true;
                            }
                            if id.contains("vote_up") && style.contains("blue") {
                                voted_up = true;
                            }
                            if id.contains("vote_down") && style.contains("blue") {
                                voted_down = true;
                            }
                        }
                        _ => {
                            if attr(link, "onclick")
                                .map(|oc| oc.contains("edit_comment"))
                                .unwrap_or(false)
                            {
                                editable = true;
                            }
                        }
                    }
                }
            }

            let Ok(comment_date) =
                NaiveDateTime::parse_from_str(comment_time.trim(), "%d %B %Y, %H:%M")
            else {
                continue;
            };

            comments.push(GalleryComment {
                id: comment_id,
                author,
                author_member_id,
                posted_at: comment_date,
                score,
                content: c6.text().collect::<Vec<_>>().join(" ").trim().to_string(),
                voted_up,
                voted_down,
                votable,
                editable,
            });
        }
    }
    comments
}
