use scraper::{ElementRef, Html, Selector};

/// Small DOM helpers shared by the parsers.  All selectors are static strings;
/// an invalid selector is a programming error and panics in tests immediately.
pub(crate) fn doc_first<'a>(doc: &'a Html, css: &str) -> Option<ElementRef<'a>> {
    let selector = Selector::parse(css).expect("valid static selector");
    doc.select(&selector).next()
}

pub(crate) fn doc_all<'a>(doc: &'a Html, css: &str) -> Vec<ElementRef<'a>> {
    let selector = Selector::parse(css).expect("valid static selector");
    doc.select(&selector).collect()
}

pub(crate) fn first<'a>(node: ElementRef<'a>, css: &str) -> Option<ElementRef<'a>> {
    let selector = Selector::parse(css).expect("valid static selector");
    node.select(&selector).next()
}

pub(crate) fn all<'a>(node: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    let selector = Selector::parse(css).expect("valid static selector");
    node.select(&selector).collect()
}

/// Raw concatenated descendant text (Kanna `node.text`).
pub(crate) fn text_raw(node: ElementRef<'_>) -> String {
    node.text().collect::<String>()
}

/// Trimmed descendant text.
pub(crate) fn text(node: ElementRef<'_>) -> String {
    text_raw(node).trim().to_string()
}

pub(crate) fn attr(node: ElementRef<'_>, name: &str) -> Option<String> {
    node.value().attr(name).map(|s| s.to_string())
}

pub(crate) fn has_class_containing(node: ElementRef<'_>, fragment: &str) -> bool {
    node.value()
        .attr("class")
        .map(|c| c.contains(fragment))
        .unwrap_or(false)
}

/// First `<a href>` value on the parent or grandparent of `node`, matching the
/// Swift `glinkParentNode["href"] ?? glinkGrandParentNode["href"]` lookup.
pub(crate) fn parent_or_grandparent_href(node: ElementRef<'_>) -> Option<String> {
    let parent = node.parent()?;
    if let Some(href) = parent.value().as_element().and_then(|el| el.attr("href")) {
        return Some(href.to_string());
    }
    let grandparent = parent.parent()?;
    grandparent
        .value()
        .as_element()
        .and_then(|el| el.attr("href"))
        .map(|s| s.to_string())
}

/// Finds the first `div.glink` then `span.glink` descendant of `node`.
pub(crate) fn find_glink<'a>(node: ElementRef<'a>) -> Option<ElementRef<'a>> {
    first(node, "div.glink").or_else(|| first(node, "span.glink"))
}
