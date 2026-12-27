//! The address of a story's picture, however the page carries it: `og:image` and its siblings, a
//! lazy-loaded `<img>`, a `srcset`, or the `<source>` of a `<picture>`. Site-wide share cards,
//! logos, store badges and tracking pixels are never a story's picture.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html, Selector};

use crate::hygiene::is_promo_image;

/// Where lazy-loading scripts keep the real address; `src` is then only a stand-in.
const ADDRESSES: [&str; 5] = ["data-src", "data-lazy-src", "data-original", "data-lazy", "src"];
const SETS: [&str; 3] = ["data-srcset", "data-lazy-srcset", "srcset"];
/// Wide enough for a Reader window on a sharp display; the thumbnails are shrunk from it.
const WIDEST: u32 = 1600;
/// `<meta>` names that carry a page's picture, best first.
const PAGE_NAMES: [&str; 5] = ["og:image", "og:image:secure_url", "og:image:url", "twitter:image", "twitter:image:src"];

fn is_stand_in(address: &str) -> bool {
    let lower = address.to_ascii_lowercase();
    // AVIF cannot be decoded here, so it is as good as no picture.
    lower.is_empty() || lower.starts_with("data:") || lower.starts_with("about:") || lower.split(['?', '#']).next().is_some_and(|p| p.ends_with(".avif"))
        || ["1x1", "blank.", "spacer.", "placeholder", "pixel."].iter().any(|m| lower.contains(m))
}

/// The best address of a `srcset`: the widest up to [`WIDEST`], else the narrowest above it. The
/// addresses themselves may hold commas (image services), so only a comma at a border separates.
pub fn from_srcset(set: &str) -> Option<String> {
    let mut found: Vec<(u32, &str)> = Vec::new();
    let mut rest = set.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        let address = word.trim_end_matches(',');
        let (descriptor, next) = if address.len() < word.len() { ("", after) } else { after.split_once(',').unwrap_or((after, "")) };
        let descriptor = descriptor.trim();
        let width = match descriptor.strip_suffix('w').and_then(|w| w.parse::<u32>().ok()) {
            Some(width) => width,
            // "2x": sharper displays get the same picture at more pixels; the plain one will do.
            None => descriptor.strip_suffix('x').and_then(|x| x.parse::<f32>().ok()).map_or(WIDEST, |x| (WIDEST as f32 / x.max(1.0)) as u32),
        };
        if !is_stand_in(address) {
            found.push((width, address));
        }
        rest = next.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }
    let fits = found.iter().filter(|f| f.0 <= WIDEST).max_by_key(|f| f.0);
    fits.or_else(|| found.iter().min_by_key(|f| f.0)).map(|f| f.1.to_string())
}

fn of_attributes<'a>(attribute: impl Fn(&str) -> Option<&'a str>) -> Option<String> {
    let plain = ADDRESSES.iter().filter_map(|a| attribute(a)).map(str::trim).find(|v| !is_stand_in(v)).map(str::to_string);
    plain.or_else(|| SETS.iter().filter_map(|a| attribute(a)).find_map(from_srcset))
}

/// The address an `<img>` element shows once its page has loaded, as written on the page.
pub fn of_element(img: ElementRef) -> Option<String> {
    of_attributes(|name| img.value().attr(name)).or_else(|| {
        let picture = img.ancestors().take(2).filter_map(ElementRef::wrap).find(|e| e.value().name() == "picture")?;
        let sources = picture.children().filter_map(ElementRef::wrap).filter(|c| c.value().name() == "source" && c.value().attr("type") != Some("image/avif"));
        sources.into_iter().find_map(|s| of_attributes(|name| s.value().attr(name)))
    })
}

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<(img|source)\b[^>]*>").unwrap());

/// The value of a tag's attribute, whatever its quotes.
pub fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)\s([A-Za-z][\w:-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    ATTRIBUTE.captures_iter(tag).find(|c| c[1].eq_ignore_ascii_case(name)).and_then(|c| c.get(2).or_else(|| c.get(3))).map(|m| m.as_str())
}

/// The first picture of a piece of HTML that `accept` (its address and its tag) lets through:
/// `<img>` tags first, then the sources of a `<picture>` whose `<img>` has no address of its own.
pub fn first_in(html: &str, accept: impl Fn(&str, &str) -> bool) -> Option<String> {
    let find = |kind: &str| {
        TAG.captures_iter(html).filter(|c| c[1].eq_ignore_ascii_case(kind)).find_map(|c| {
            let tag = c.get(0).unwrap().as_str();
            if attribute(tag, "type").is_some_and(|t| t == "image/avif" || t.starts_with("video/") || t.starts_with("audio/")) {
                return None;
            }
            of_attributes(|name| attribute(tag, name)).map(|a| a.replace("&amp;", "&")).filter(|a| accept(a, tag))
        })
    };
    find("img").or_else(|| find("source"))
}

/// The picture a page names for itself. `structured` is its JSON-LD image. None when all it has is
/// the site's own share card.
pub fn of_page(doc: &Html, structured: Option<&str>, base: &str) -> Option<String> {
    static META: LazyLock<Selector> = LazyLock::new(|| Selector::parse("meta[content]").unwrap());
    static LINK: LazyLock<Selector> = LazyLock::new(|| Selector::parse("link[rel=image_src][href]").unwrap());
    let metas: Vec<(&str, &str)> = doc
        .select(&META)
        .filter_map(|m| Some((m.value().attr("property").or_else(|| m.value().attr("name"))?, m.value().attr("content")?)))
        .collect();
    let named = |name: &'static str| metas.iter().filter(move |m| m.0.eq_ignore_ascii_case(name)).map(|m| m.1);
    let base = url::Url::parse(base).ok()?;
    PAGE_NAMES
        .iter()
        .flat_map(|name| named(name))
        .chain(structured)
        .chain(doc.select(&LINK).filter_map(|l| l.value().attr("href")))
        .map(str::trim)
        .filter(|a| !is_stand_in(a))
        .filter_map(|a| base.join(a).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.path().len() > 1)
        .map(String::from)
        .find(|u| !is_promo_image(u))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_srcset_gives_the_widest_that_is_still_useful() {
        let set = "https://a.ro/w_320,h_200/a.jpg 320w, https://a.ro/w_1280,h_800/a.jpg 1280w,\n https://a.ro/w_3000/a.jpg 3000w";
        assert_eq!(from_srcset(set).as_deref(), Some("https://a.ro/w_1280,h_800/a.jpg"));
        assert_eq!(from_srcset("/mare.jpg 2400w, /uriasa.jpg 4000w").as_deref(), Some("/mare.jpg"));
        assert_eq!(from_srcset("/a@2x.jpg 2x, /a.jpg 1x").as_deref(), Some("/a.jpg"));
        assert_eq!(from_srcset("/a.jpg, /b.jpg 2x").as_deref(), Some("/a.jpg"));
        assert_eq!(from_srcset(" , ").as_deref(), None);
        assert_eq!(from_srcset("data:image/gif;base64,R0lGOD 1w, /real.webp 640w").as_deref(), Some("/real.webp"));
        assert_eq!(from_srcset("/a.avif 1200w, /a.webp 800w").as_deref(), Some("/a.webp"));
    }

    #[test]
    fn lazy_pictures_and_picture_sources_are_found() {
        let any = |_: &str, _: &str| true;
        let lazy = r#"<img class="lazy" src="data:image/gif;base64,R0l" data-src='/foto/a.jpg?x=1&amp;y=2'>"#;
        assert_eq!(first_in(lazy, any).as_deref(), Some("/foto/a.jpg?x=1&y=2"));
        assert_eq!(first_in(r#"<img src="/img/1x1.png" srcset="/b-300.jpg 300w, /b-900.jpg 900w">"#, any).as_deref(), Some("/b-900.jpg"));
        let picture = r#"<picture><source type="image/avif" srcset="/c.avif"><source type="image/webp" srcset="/c.webp 800w"><img alt="" src="data:,"></picture>"#;
        assert_eq!(first_in(picture, any).as_deref(), Some("/c.webp"));
        let doc = Html::parse_document(picture);
        assert_eq!(of_element(doc.select(&Selector::parse("img").unwrap()).next().unwrap()).as_deref(), Some("/c.webp"));
        assert_eq!(first_in(r#"<video><source type="video/mp4" src="/film.mp4"></video>"#, any), None);
    }

    #[test]
    fn a_site_wide_share_card_leaves_the_place_to_the_next_candidate() {
        let page = |meta: &str| Html::parse_document(&format!("<html><head>{meta}</head></html>"));
        let site = "https://stirileprotv.ro/stiri/actualitate/o-stire.html";
        let doc = page(r#"<meta property="og:image" content="https://stirileprotv.ro/assets/img/Stirileprotv-og.png"><meta name="twitter:image" content="/2012/05/foto.jpg">"#);
        assert_eq!(of_page(&doc, None, site).as_deref(), Some("https://stirileprotv.ro/2012/05/foto.jpg"));
        let doc = page(r#"<meta property="og:image" content="">"#);
        assert_eq!(of_page(&doc, Some("https://media.stirileprotv.ro/a.jpg"), site).as_deref(), Some("https://media.stirileprotv.ro/a.jpg"));
        let doc = page(r#"<meta property="og:image" content="https://x.ro/logo.png">"#);
        assert_eq!(of_page(&doc, None, site), None);
    }
}
