use scraper::Html;
use url::Url;

use crate::error::EhError;
use crate::models::NormalImageInfo;

use super::dom::*;

/// `parseGalleryNormalImageURL(doc:index:)`: `#i3 img[src]` is the display
/// image, `#i7 a[href]` (when present) is the original download link.
pub fn parse_gallery_normal_image_url(doc: &Html, index: u32) -> Result<NormalImageInfo, EhError> {
    let i3 = doc_first(doc, "div#i3").ok_or_else(|| EhError::ParseFailed("i3 missing".into()))?;
    let img = first(i3, "img").ok_or_else(|| EhError::ParseFailed("i3 image missing".into()))?;
    let src = attr(img, "src").ok_or_else(|| EhError::ParseFailed("i3 src missing".into()))?;
    let image_url = Url::parse(&src).map_err(|e| EhError::ParseFailed(format!("i3 url: {e}")))?;

    let original_image_url = doc_first(doc, "div#i7").and_then(|i7| {
        first(i7, "a")
            .and_then(|a| attr(a, "href"))
            .and_then(|href| Url::parse(&href).ok())
    });

    Ok(NormalImageInfo {
        index,
        image_url,
        original_image_url,
    })
}

pub fn parse_gallery_normal_image_url_str(
    html: &str,
    index: u32,
) -> Result<NormalImageInfo, EhError> {
    let doc = Html::parse_document(html);
    parse_gallery_normal_image_url(&doc, index)
}
