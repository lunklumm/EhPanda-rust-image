//! Record/Check: Swift fixture parity for the ported parsers.
//!
//! Every expectation below was copied from the corresponding Swift test in
//! `ehpanda-src/AppPackage/Tests` (file names in the comments).  The HTML
//! fixtures are byte-for-byte copies of the Swift TestingSupport resources.

use std::path::PathBuf;

use ehpanda_core::parser;
use ehpanda_core::{
    Category, DateSeekNavigation, EhError, FavoritesSortOrder, GalleryHost, GalleryVisibility,
    Language, TagVoteStrength,
};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/html")
        .canonicalize()
        .expect("fixture directory")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_dir().join(name)).expect("fixture readable")
}

#[test]
fn detail_fixture_matches_swift_parser_test() {
    let html = fixture("GalleryDetail.html");
    let (detail, state) = parser::parse_gallery_detail(&html, "2725078").expect("detail parses");

    assert_eq!(detail.gid, "2725078");
    assert_eq!(detail.title, "[Artist] mks");
    assert_eq!(detail.jpn_title.as_deref(), Some("[アーティスト] mks"));
    assert!(!detail.is_favorited);
    assert_eq!(detail.visibility, GalleryVisibility::Visible);
    assert!(
        (detail.rating - 4.74).abs() < 1e-3,
        "rating {}",
        detail.rating
    );
    assert_eq!(detail.user_rating, 0.0);
    assert_eq!(detail.rating_count, 110);
    assert_eq!(detail.category, Category::NonH);
    assert_eq!(detail.language, Language::from_raw("Japanese").unwrap());
    assert_eq!(detail.uploader, "Pokom");
    assert_eq!(
        detail.cover_url.as_ref().map(|u| u.as_str()),
        Some("https://ehgt.org/03/08/0308268821e99628b05a19fa54e2fc0fa9ad8f4b-1705560-1012-1470-png_250.jpg")
    );
    assert_eq!(
        detail.archive_url.as_ref().map(|u| u.as_str()),
        Some("https://e-hentai.org/archiver.php?gid=3103480&token=0000000000")
    );
    assert_eq!(
        detail.parent_url.as_ref().map(|u| u.as_str()),
        Some("https://e-hentai.org/g/2930572/daf4b9880d/")
    );
    assert_eq!(detail.favorited_count, 591);
    assert_eq!(detail.page_count, 156);
    assert!((detail.size_count - 314.3).abs() < 0.01);
    assert_eq!(detail.size_type, "MiB");
    assert_eq!(detail.torrent_count, 1);

    assert_eq!(state.tags.len(), 1);
    assert_eq!(state.preview_urls.len(), 40);
    let config = state.preview_config.expect("preview config");
    assert_eq!(config.rows, 4);
    assert!(!config.large);
    assert_eq!(state.comments.len(), 10);
}

#[test]
fn detail_variants_from_swift_rating_tests() {
    let html = fixture("GalleryDetail.html");

    let unrated = html.replace(
        r#"class="ir" style="background-position:0px -21px""#,
        r#"class="ir irr" style="background-position:-32px -21px""#,
    );
    assert_ne!(unrated, html);
    let (detail, _) = parser::parse_gallery_detail(&unrated, "2725078").unwrap();
    assert!((detail.rating - 4.74).abs() < 1e-3);
    assert!((detail.user_rating - 2.5).abs() < 0.01);

    let no_label = html.replace("Average: 4.74", "");
    let (detail, _) = parser::parse_gallery_detail(&no_label, "2725078").unwrap();
    assert!((detail.rating - 4.5).abs() < 0.01);
    assert_eq!(detail.user_rating, 0.0);

    let no_label_rated = no_label.replace(
        r#"class="ir" style="background-position:0px -21px""#,
        r#"class="ir irr" style="background-position:-32px -21px""#,
    );
    let (detail, _) = parser::parse_gallery_detail(&no_label_rated, "2725078").unwrap();
    assert_eq!(detail.rating, 0.0);
    assert!((detail.user_rating - 2.5).abs() < 0.01);
    assert_eq!(
        detail.user_rating_tint,
        Some(ehpanda_core::UserRatingTint::Red)
    );
}

#[test]
fn normal_image_page_matches_swift_parser_test() {
    let html = fixture("GalleryNormalImageURL.html");
    let info = parser::parse_gallery_normal_image_url_str(&html, 1).expect("image page parses");
    assert_eq!(info.index, 1);
    assert_eq!(
        info.image_url.as_str(),
        "https://akrtazd.spuqplybaxmf.hath.network:65000/h/ea42b28bceeae68f1f6adb414da61d186b3d126b-311480-1280-1920-jpg/keystamp=1694132700-fd778f8260;fileindex=132044713;xres=1280/87052610_5090394_0.jpg"
    );
    assert_eq!(
        info.original_image_url.as_ref().map(|u| u.as_str()),
        Some("https://e-hentai.org/fullimg.php?gid=0000000&page=1&key=000000000")
    );

    let doc = parser::parse_document(&html);
    assert_eq!(
        parser::parse_skip_server_identifier(&doc).unwrap(),
        "00000-000000"
    );
}

#[test]
fn mpv_keys_fixture_matches_swift_parser_test() {
    let html = fixture("GalleryMPVKeys.html");
    let doc = parser::parse_document(&html);
    let list = parser::parse_mpv_keys(&doc).expect("mpv keys parse");
    assert_eq!(list.key, "00000000000");
    assert_eq!(list.image_keys.len(), 194);
    assert_eq!(list.original_sizes.len(), 194);
    assert_eq!(list.original_sizes.get(&1).unwrap().width, 2048);
    assert_eq!(list.original_sizes.get(&1).unwrap().height, 3072);
}

#[test]
fn inline_mpv_pages_without_thumbnail_keep_keys() {
    let html = r#"
        <html><body><script type='text/javascript'>
        var mpvkey = "inline-mpv-key";
        var imagelist = [
        {"n":"001.png","k":"first-image-key",
        "t":"https:\/\/ehgt.org\/9d\/71\/9d71dd93bbf5cae13e9b5f9a1086b41600c9ce7e-6430614-2048-3072-png_l.jpg"},
        {"n":"002.png","k":"second-image-key","t":"https:\/\/ehgt.org\/g\/blank.gif"},
        {"n":"003.png","k":"third-image-key"}]
        </script></body></html>
    "#;
    let doc = parser::parse_document(html);
    let list = parser::parse_mpv_keys(&doc).unwrap();
    assert_eq!(list.key, "inline-mpv-key");
    assert_eq!(list.image_keys.len(), 3);
    assert_eq!(list.image_keys.get(&1).unwrap(), "first-image-key");
    assert_eq!(list.image_keys.get(&2).unwrap(), "second-image-key");
    assert_eq!(list.image_keys.get(&3).unwrap(), "third-image-key");
    assert_eq!(list.original_sizes.len(), 1);
    assert_eq!(
        list.original_sizes.get(&1),
        Some(&ehpanda_core::PagePixelSize {
            width: 2048,
            height: 3072
        })
    );
}

#[test]
fn list_fixtures_match_swift_counts() {
    let cases = [
        ("FrontPageCompactList.html", 100usize, true),
        ("FrontPageMinimalList.html", 100, true),
        ("FrontPageMinimalPlusList.html", 100, true),
        ("FrontPageExtendedList.html", 100, true),
        ("FrontPageThumbnailList.html", 100, false),
        ("PopularCompactList.html", 100, true),
        ("ToplistsCompactList.html", 50, true),
    ];
    for (name, expected_count, has_uploader) in cases {
        let html = fixture(name);
        let galleries = parser::parse_galleries(&html).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(galleries.len(), expected_count, "{name}");
        if has_uploader {
            let uploaders = galleries
                .iter()
                .filter_map(|g| g.uploader.as_deref())
                .filter(|u| !u.is_empty())
                .count();
            assert_eq!(uploaders, expected_count, "{name} uploader count");
        }
        assert!(
            galleries
                .iter()
                .all(|g| !g.gid.is_empty() && !g.token.is_empty()),
            "{name} identifiers"
        );
        assert!(
            galleries.iter().all(|g| g.gallery_url.is_some()),
            "{name} gallery URL"
        );
    }

    let extended = parser::parse_galleries(&fixture("FrontPageExtendedList.html")).unwrap();
    let first = &extended[0];
    assert_eq!(first.gid, "2668617");
    assert_eq!(first.token, "2f0bbb38f9");
    assert_eq!(first.uploader.as_deref(), Some("hobohobo"));
    assert_eq!(first.page_count, 48);
    assert_eq!(first.category, Category::Doujinshi);
    assert_eq!(first.posted_date.to_string(), "2023-09-08 00:35:00");
    assert!(first.tags.iter().any(|tag| tag.raw_namespace == "group"));
}

#[test]
fn minimal_does_not_parse_tags_but_minimal_plus_does() {
    let minimal = parser::parse_galleries(&fixture("FrontPageMinimalList.html")).unwrap();
    let minimal_plus = parser::parse_galleries(&fixture("FrontPageMinimalPlusList.html")).unwrap();
    assert!(minimal.iter().all(|g| g.tags.is_empty()));
    assert!(
        minimal_plus.iter().any(|g| !g.tags.is_empty()),
        "Minimal+ parses tags from div.gltm"
    );
    let some_tags = minimal_plus.iter().flat_map(|g| g.tags.iter()).count();
    assert!(some_tags > 0);
}

#[test]
fn response_error_fixtures() {
    let banned = parser::parse_document(&fixture("IPBanned.html"));
    let error = parser::parse_response_error(&banned).expect("ban parsed");
    assert!(
        matches!(error, EhError::IpBanned(ref text) if text.contains("59 minutes") && text.contains("48 seconds"))
    );

    let detail_doc = parser::parse_document(&fixture("GalleryDetail.html"));
    assert!(parser::parse_response_error(&detail_doc).is_none());

    for name in [
        "FrontPageCompactList.html",
        "FrontPageMinimalList.html",
        "FrontPageMinimalPlusList.html",
        "FrontPageExtendedList.html",
        "FrontPageThumbnailList.html",
        "PopularCompactList.html",
        "ToplistsCompactList.html",
        "GalleryMPVKeys.html",
        "GalleryNormalImageURL.html",
        "GalleryDetailWithGreeting.html",
    ] {
        let doc = parser::parse_document(&fixture(name));
        assert!(parser::parse_response_error(&doc).is_none(), "{name}");
    }

    let login_html = r#"
        <html><body>
          <a href="https://forums.e-hentai.org/index.php?act=Login&CODE=00&return=bounce_login.php"></a>
          <img src="https://exhentai.org/img/kokomade.jpg">
          <p>Access to ExHentai.org is restricted.</p>
        </body></html>
    "#;
    assert_eq!(
        parser::parse_response_error(&parser::parse_document(login_html)),
        Some(EhError::AuthRequired)
    );

    let not_found_html = "<html><body><h1>Invalid page</h1><p>Gallery not found.</p><p>Key missing.</p><p>Keep trying.</p></body></html>";
    assert_eq!(
        parser::parse_response_error(&parser::parse_document(not_found_html)),
        Some(EhError::NotFound)
    );
    assert_eq!(
        parser::parse_response_error_content("Gallery Not Available"),
        None
    );
    assert_eq!(
        parser::parse_response_error_content("Gallery not found"),
        Some(EhError::NotFound)
    );
    assert_eq!(
        parser::parse_response_error_content("Keep trying"),
        Some(EhError::NotFound)
    );
}

#[test]
fn list_error_banner_wins_over_empty_result() {
    let html = r#"<html><body><div class="d"><p>Gallery not found.</p></div></body></html>"#;
    assert_eq!(parser::parse_galleries(html), Err(EhError::NotFound));

    let empty = r#"
        <html><body>
        <div class="searchnav">
          <select onchange="document.location='?inline_set=dm_c'">
            <option value="1" selected="selected">Compact</option>
          </select>
        </div>
        <table class="itg glte"></table>
        </body></html>
    "#;
    assert_eq!(parser::parse_galleries(empty), Ok(Vec::new()));
}

#[test]
fn pager_and_date_seek_from_swift_tests() {
    let doc = parser::parse_document(&fixture("FrontPageMinimalList.html"));
    let page = parser::parse_page_number(&doc);
    assert!(page.has_next_page());
    assert_eq!(page.next_cursor.as_deref(), Some("2668517"));
    let navigation = parser::parse_date_seek_navigation(&doc, &GalleryHost::Ehentai.base_url())
        .expect("date seek navigation");
    assert_eq!(navigation.newer_url, None);
    assert_eq!(
        navigation.older_url.as_ref().map(|u| u.as_str()),
        Some("https://e-hentai.org/?next=2668517")
    );
    assert_eq!(navigation.minimum_date.to_string(), "2007-03-20");
    assert_eq!(navigation.maximum_date.to_string(), "2023-09-08");

    let custom = r#"
        <html><body><script>
        var prevurl="https://e-hentai.org/?prev=123&amp;page=1";
        var nexturl="/?next=456";
        var mindate="2007-03-20";
        var maxdate="2023-09-08";
        </script>
        <div class="searchnav"><a href="https://exhentai.org/?next=456-2668517">Next</a></div>
        </body></html>
    "#;
    let custom_doc = parser::parse_document(custom);
    let navigation =
        parser::parse_date_seek_navigation(&custom_doc, &GalleryHost::Exhentai.base_url()).unwrap();
    assert_eq!(
        navigation.newer_url.as_ref().unwrap().host_str(),
        Some("exhentai.org")
    );
    assert_eq!(
        navigation.older_url.as_ref().unwrap().host_str(),
        Some("exhentai.org")
    );
    let older = navigation.older_url.unwrap();
    assert_eq!(
        older
            .query_pairs()
            .find(|(k, _)| k == "next")
            .map(|(_, v)| v.to_string()),
        Some("456".to_string())
    );
    let newer = navigation.newer_url.unwrap();
    assert_eq!(
        newer
            .query_pairs()
            .find(|(k, _)| k == "page")
            .map(|(_, v)| v.to_string()),
        Some("1".to_string())
    );

    let cursor = r#"
        <html><body><div class="searchnav">
        <a href="https://e-hentai.org/favorites.php?prev=1001-1792029000">Prev</a>
        <a href="https://e-hentai.org/favorites.php?next=1024-1792022400">Next</a>
        </div></body></html>
    "#;
    let page = parser::parse_page_number(&parser::parse_document(cursor));
    assert_eq!(page.next_cursor.as_deref(), Some("1024-1792022400"));
    assert!(page.has_next_page());

    let no_next = r#"
        <html><body><div class="searchnav">
        <a href="https://e-hentai.org/?prev=123">Prev</a><span>Next</span>
        </div></body></html>
    "#;
    let page = parser::parse_page_number(&parser::parse_document(no_next));
    assert_eq!(page.next_cursor, None);
    assert!(!page.has_next_page());

    let numbered = r#"
        <html><body><table class="ptt"><tr>
        <td class="ptds"><a>1</a></td><td><a>2</a></td><td><a>3</a></td>
        </tr></table></body></html>
    "#;
    let page = parser::parse_page_number(&parser::parse_document(numbered));
    assert_eq!(page.current, 0);
    assert_eq!(page.maximum, 2);
    assert!(page.has_next_page());
}

#[test]
fn date_seek_url_appends_seek_query() {
    let doc = parser::parse_document(&fixture("FrontPageMinimalList.html"));
    let navigation =
        parser::parse_date_seek_navigation(&doc, &GalleryHost::Ehentai.base_url()).unwrap();
    let url = navigation
        .seek_url(navigation.maximum_date, false)
        .expect("older link");
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("next".to_string(), "2668517".to_string())));
    assert!(pairs.contains(&("seek".to_string(), "2023-09-08".to_string())));
    assert!(navigation.seek_url(navigation.maximum_date, true).is_none());

    let _: fn(&DateSeekNavigation) = |_| {};
}

#[test]
fn favorites_sort_order_is_parsed_from_inline_set_select() {
    // Copies the searchnav sort select used by the Swift request baseline.
    let html = r#"
        <div class="searchnav"><div>Order: <select onchange="document.location='?inline_set=fs_'+this.value+''">
          <option value="p">Published Time</option><option value="f" selected="selected">Favorited Time</option>
        </select></div></div>
    "#;
    let doc = parser::parse_document(html);
    assert_eq!(
        parser::parse_favorites_sort_order(&doc),
        Some(FavoritesSortOrder::FavoritedTime)
    );

    let html_p = html.replace(
        r#"<option value="p">Published Time</option><option value="f" selected="selected">Favorited Time</option>"#,
        r#"<option value="p" selected="selected">Published Time</option><option value="f">Favorited Time</option>"#,
    );
    assert_eq!(
        parser::parse_favorites_sort_order(&parser::parse_document(&html_p)),
        Some(FavoritesSortOrder::LastUpdateTime)
    );

    let plain = parser::parse_document(&fixture("FrontPageCompactList.html"));
    assert_eq!(parser::parse_favorites_sort_order(&plain), None);
}

#[test]
fn thumbnail_urls_from_detail_fixture_are_mpv_page_links() {
    let html = fixture("GalleryDetail.html");
    let urls = parser::parse_thumbnail_urls(&html).unwrap();
    assert_eq!(urls.len(), 40);
    let first = urls.get(&1).unwrap();
    assert_eq!(&urls[&1].path()[..5], "/mpv/");
    assert!(first.as_str().contains("#page1"));
}

#[test]
fn list_tag_vote_strength_and_background_colour() {
    let galleries = parser::parse_galleries(&fixture("FrontPageExtendedList.html")).unwrap();
    let mut saw_active = false;
    let mut saw_strong = false;
    let mut saw_colour = false;
    for tag in galleries.iter().flat_map(|g| g.tags.iter()) {
        for content in &tag.contents {
            if content.vote_strength == Some(TagVoteStrength::Active) {
                saw_active = true;
            }
            if content.vote_strength == Some(TagVoteStrength::Strong) {
                saw_strong = true;
            }
            if content.background_color.is_some() {
                saw_colour = true;
            }
        }
    }
    assert!(saw_active, "gtl maps to Active vote strength");
    assert!(saw_strong, "gt maps to Strong vote strength");
    assert!(
        saw_colour,
        "radial-gradient last stop becomes backgroundColor"
    );
}

#[test]
fn detail_page_response_error_does_not_fire_on_normal_fixture() {
    assert!(
        parser::parse_response_error(&parser::parse_document(&fixture(
            "GalleryDetailWithGreeting.html"
        )))
        .is_none()
    );
}
