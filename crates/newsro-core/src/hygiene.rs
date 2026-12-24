//! Listing hygiene for search / author / topic pages on all six outlets (Observator in
//! particular): sidebar widgets, navigation and footers are cut out BEFORE links are extracted,
//! clock stamps glued onto anchor text are stripped, app-store and logo images are never used as
//! thumbnails, and hydrated candidates that do not actually match the search are evicted.

use std::sync::LazyLock;

use regex::Regex;

use crate::author::normalize_author;
use crate::model::{Article, Source};
use crate::text::{collapse_whitespace, fold, normalize, plain_text};

// ---------- ListingRegion ----------

/// Class / id fragments of non-result blocks (case-insensitive substring match).
const WIDGET_MARKERS: &[&str] = &[
    "latest-trending", "widget-tabcontent", "widget-top", "ultimele-stiri", "ultimelestiri", "ultimele_stiri", "cele-mai-citite",
    "celemaicitite", "most-read", "mostread", "most_read", "top-stiri", "topstiri", "recomandari", "recomandate", "recommended",
    "sidebar", "side-bar", "trending", "aside-", "related", "site-header", "site-footer", "mega-menu", "menu-app-box", "appstores",
    "app-stores", "store-btn", "newsletter",
];
/// Elements removed whole, whatever their class.
const REMOVED_ELEMENTS: &[&str] = &["script", "style", "noscript", "aside", "nav", "iframe", "svg"];
const BLOCK_ELEMENTS: &[&str] = &["div", "section", "ul", "ol", "aside", "nav", "footer", "header", "article"];

static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
static CLASS_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\b(?:class|id)\s*=\s*["']([^"']*)["']"#).unwrap());

/// Removes every `<name …>…</name>` whose opening tag satisfies `tag_ok` (and whose inner HTML
/// satisfies `inner_ok`), balancing nested elements of the same name. An unclosed element is
/// removed to the end of the page.
fn remove_elements(html: &str, name: &str, tag_ok: impl Fn(&str) -> bool, inner_ok: impl Fn(&str) -> bool) -> String {
    let open = Regex::new(&format!(r"(?i)<{name}\b[^>]*>")).unwrap();
    let token = Regex::new(&format!(r"(?i)<(/?){name}\b[^>]*>")).unwrap();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    while let Some(m) = open.find_at(html, cursor) {
        out.push_str(&html[cursor..m.start()]);
        let tag = m.as_str();
        if !tag_ok(tag) {
            out.push_str(tag);
            cursor = m.end();
            continue;
        }
        if tag.ends_with("/>") {
            cursor = m.end();
            continue;
        }
        let (mut depth, mut scan, mut inner_end, mut end) = (1usize, m.end(), html.len(), html.len());
        while depth > 0 {
            let Some(t) = token.captures_at(html, scan) else { break };
            let whole = t.get(0).unwrap();
            if t[1].is_empty() {
                depth += 1;
            } else {
                depth -= 1;
            }
            scan = whole.end();
            if depth == 0 {
                inner_end = whole.start();
                end = whole.end();
            }
        }
        if !inner_ok(&html[m.end()..inner_end]) {
            out.push_str(tag);
            cursor = m.end();
            continue;
        }
        cursor = end;
    }
    out.push_str(&html[cursor..]);
    out
}

fn class_and_id(tag: &str) -> Option<String> {
    let values: Vec<String> = CLASS_ID.captures_iter(tag).map(|c| c[1].to_lowercase()).collect();
    (!values.is_empty()).then(|| values.join(" "))
}

/// The page with sidebar, navigation and footer blocks removed: everything in `<aside>`, `<nav>`,
/// `<script>`, `<style>`, the page `<footer>` and any element whose class or id names a widget
/// ("ultimele-stiri", "recomandari", "latest-trending", app-download banners…).
pub fn main_content(html: &str) -> String {
    let mut text = COMMENT.replace_all(html, "").into_owned();
    for name in REMOVED_ELEMENTS {
        text = remove_elements(&text, name, |_| true, |_| true);
    }
    // The page footer, not the short `<footer>` of a result card (its date / byline).
    text = remove_elements(&text, "footer", |_| true, |inner| inner.chars().count() > 600);
    for name in BLOCK_ELEMENTS {
        text = remove_elements(
            &text,
            name,
            |tag| class_and_id(tag).is_some_and(|attrs| WIDGET_MARKERS.iter().any(|m| attrs.contains(m))),
            |_| true,
        );
    }
    text
}

// ---------- Titles ----------

static LEADING_CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,2}:\d{2}(?::\d{2})?\s*[·|•\-–—]?\s+").unwrap());
static TRAILING_CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[·|•\-–—]?\s+(\d{1,2}):(\d{2})(?::\d{2})?$").unwrap());
/// Words after which a clock belongs to the headline ("Meciul începe la 21:30").
const TIME_INTRODUCERS: &[&str] = &["la", "ora", "orele", "de", "pana", "până", "si", "și", "intre", "între", "din", "spre"];

/// Strips clock stamps that widgets glue onto anchor text: "21:55 4 persoane, …" (leading) and
/// "… facturile românilor 21:37" (trailing), with any separator next to them.
pub fn clean_listing_title(raw: &str) -> String {
    let mut title = collapse_whitespace(raw);
    while let Some(m) = LEADING_CLOCK.find(&title) {
        let rest = title[m.end()..].to_string();
        if rest.chars().count() < 10 {
            break;
        }
        title = rest;
    }
    while let Some(m) = TRAILING_CLOCK.captures(&title) {
        let whole = m.get(0).unwrap();
        let head = title[..whole.start()].to_string();
        let previous = head.split_whitespace().last().map(str::to_lowercase).unwrap_or_default();
        let hour: u32 = m[1].parse().unwrap_or(99);
        if hour >= 24 || TIME_INTRODUCERS.contains(&previous.as_str()) || head.chars().count() < 10 {
            break;
        }
        title = head;
    }
    title.trim().to_string()
}

// ---------- Promo images ----------

const PROMO_FRAGMENTS: &[&str] = &[
    "google-play", "googleplay", "google_play", "play-store", "playstore", "play_store", "app-store", "app_store", "appstore",
    "apple-store", "applestore", "get-it-on", "getiton", "get_it_on", "appgallery", "app-gallery", "badge", "placeholder", "sprite",
    "favicon", "store-btn", "download-app", "descarca-aplicatia",
];
const PROMO_TOKENS: &[&str] = &["logo", "logos", "avatar", "avatars", "icon", "icons", "ico", "huawei", "spacer"];
const STORE_STEMS: &[&str] = &["google", "apple", "huawei", "android", "ios"];

/// App-store badges, logos, avatars, icons, sprites and placeholders are never thumbnails.
pub fn is_promo_image(value: &str) -> bool {
    let lower = value.to_lowercase();
    if lower.starts_with("data:") {
        return true;
    }
    let path = url::Url::parse(value).map(|u| u.path().to_lowercase()).unwrap_or_else(|_| lower.clone());
    if PROMO_FRAGMENTS.iter().any(|f| path.contains(f)) {
        return true;
    }
    if path.split(|c: char| !c.is_alphanumeric()).any(|w| PROMO_TOKENS.contains(&w)) {
        return true;
    }
    let file = path.rsplit('/').next().unwrap_or("");
    let stem = file.split('.').next().unwrap_or(file);
    STORE_STEMS.contains(&stem)
}

/// An `<img>` tag announcing a store or app download in its alt / title / class.
pub fn is_promo_tag(tag: &str) -> bool {
    let lower = tag.to_lowercase();
    ["google play", "app store", "app gallery", "appgallery", "descarcă aplicația", "descarca aplicatia", "get it on", "store-btn", "class=\"logo", "class=\"icon", "class=\"avatar"]
        .iter()
        .any(|m| lower.contains(m))
}

// ---------- Relevance (post-hydration eviction) ----------

/// What a search is looking for, used to evict false positives after hydration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// A journalist (the search text is a person's name).
    Author(String),
    /// Keywords that must appear in the headline, summary, author or body.
    Topic(String),
}

fn significant_words(name: &str) -> Vec<String> {
    normalize(name).split_whitespace().filter(|w| w.chars().count() > 1).map(str::to_string).collect()
}

/// Same journalist, ignoring diacritics, case, spacing and middle initials; one name of a
/// multi-author byline is enough.
pub fn author_matches(author: Option<&str>, name: &str) -> bool {
    let Some(author) = author else { return false };
    let wanted = significant_words(name);
    if wanted.is_empty() {
        return false;
    }
    let names: Vec<String> = author.split([',', '&', ';']).flat_map(|p| p.split(" și ")).map(str::to_string).collect();
    names.iter().any(|n| significant_words(n) == wanted) || significant_words(author) == wanted
}

/// True when the query looks like a person's name (2–4 capitalised-or-lowercase words, no digits).
pub fn looks_like_person(query: &str) -> bool {
    let words: Vec<&str> = query.split_whitespace().collect();
    (2..=4).contains(&words.len()) && words.iter().all(|w| w.chars().all(|c| c.is_alphabetic() || c == '-' || c == '.') && w.chars().count() > 1)
}

/// Post-hydration relevance filter: keeps a hydrated candidate only when its real byline (for an
/// author search) or its text (for a topic search) matches. Un-hydrated candidates are kept.
pub fn is_relevant(a: &Article, hydrated: bool, wanted: &Wanted, body: Option<&str>) -> bool {
    match wanted {
        Wanted::Author(name) => {
            if !hydrated && a.author.is_none() {
                return true;
            }
            author_matches(a.author.as_deref(), name) || fold(&a.title).contains(&fold(name))
        }
        Wanted::Topic(query) => {
            let terms: Vec<String> = fold(query).split(' ').filter(|t| !t.is_empty()).map(str::to_string).collect();
            if terms.is_empty() {
                return true;
            }
            let hay = fold(&format!("{} {} {} {}", a.title, a.summary, a.author.as_deref().unwrap_or(""), body.unwrap_or("")));
            terms.iter().all(|t| hay.contains(t.as_str()))
        }
    }
}

/// Convenience: drop evicted candidates from a result list (`hydrated(id)` says whether the page
/// was fetched already).
pub fn evict_irrelevant(list: Vec<Article>, wanted: &Wanted, hydrated: impl Fn(&str) -> bool) -> Vec<Article> {
    list.into_iter().filter(|a| is_relevant(a, hydrated(&a.id), wanted, None)).collect()
}

/// Byline text from a listing block, normalized.
pub fn byline(raw: &str) -> Option<String> {
    normalize_author(&plain_text(raw))
}

/// Which outlets print an author archive: `/autor/<slug>` style pages (Digi24, ProTV, Observator
/// `/autori/<slug>-id<N>.html`), HotNews via the WordPress REST API. Diacritic-safe slug.
pub fn author_slug(name: &str) -> String {
    fold(name).split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-")
}

pub fn author_endpoints(source: Source, name: &str, page: u32) -> Vec<String> {
    let slug = author_slug(name);
    let page = page.max(1);
    match source {
        Source::Digi24 => vec![format!("https://www.digi24.ro/autor/{slug}{}", if page > 1 { format!("?p={page}") } else { String::new() })],
        Source::Protv => vec![format!("https://stirileprotv.ro/autor/{slug}/{}", if page > 1 { format!("?page={page}") } else { String::new() })],
        Source::Observator => vec![format!("https://observatornews.ro/autori/{slug}.html")],
        Source::Hotnews | Source::Custom(_) | Source::Web(_) => Vec::new(), // resolved through the REST author term (see service)
        Source::Agerpres | Source::Kanald => Vec::new(), // no public author archive: topic search + hydration filter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBSERVATOR_PAGE: &str = r#"<html><body>
      <header><nav><a href="/politica/meniu-articol-fals-de-meniu-12345.html">Meniu fals</a></nav></header>
      <div class="results"><div class="article"><a href="/politica/marko-pavlovici-a-vorbit-despre-alegeri-98765.html">Marko Pavlovici a vorbit despre alegeri</a></div></div>
      <div class="widget latest-trending"><ul><li><a href="/economie/facturile-romanilor-vor-creste-din-ianuarie-55555.html">Facturile românilor 21:37</a></li></ul></div>
      <aside><a href="/sport/meci-din-sidebar-aflat-in-aside-77777.html">Aside</a></aside>
      <div id="recomandari-box"><div><a href="/social/recomandat-nesters-articol-lung-11111.html">Recomandat</a></div></div>
      <div class="appstores"><img src="/images/appstores/google.png" alt="Google Play"></div>
      <footer><p>Footer lung {FOOT}</p></footer>
    </body></html>"#;

    #[test]
    fn observator_sidebar_nav_footer_and_app_banners_are_stripped_first() {
        let page = OBSERVATOR_PAGE.replace("{FOOT}", &"link de footer ".repeat(60));
        let clean = main_content(&page);
        assert!(clean.contains("marko-pavlovici-a-vorbit"));
        for gone in ["facturile-romanilor", "meniu-articol", "meci-din-sidebar", "recomandat-nesters", "appstores", "Footer lung"] {
            assert!(!clean.contains(gone), "{gone} should be cut");
        }
        let items = crate::parse::listing_items(&clean, Source::Observator);
        assert_eq!(items.len(), 1);
        assert!(items[0].title.starts_with("Marko Pavlovici"));
    }

    #[test]
    fn nested_widgets_are_balanced_and_short_card_footers_survive() {
        let html = r#"<div class="a"><div class="sidebar"><div>x<div>y</div></div></div><p>keep</p></div><footer>21:37</footer><div>after</div>"#;
        let clean = main_content(html);
        assert!(clean.contains("keep") && clean.contains("after") && clean.contains("21:37"));
        assert!(!clean.contains(">x<"));
    }

    #[test]
    fn glued_clock_times_are_stripped_but_real_times_in_headlines_stay() {
        assert_eq!(clean_listing_title("Cât vor plăti românii facturile în ianuarie 21:37"), "Cât vor plăti românii facturile în ianuarie");
        assert_eq!(clean_listing_title("21:55 4 persoane, rănite într-un accident pe A1"), "4 persoane, rănite într-un accident pe A1");
        assert_eq!(clean_listing_title("Meciul începe la 21:30"), "Meciul începe la 21:30");
        assert_eq!(clean_listing_title("Titlu normal fără oră"), "Titlu normal fără oră");
    }

    #[test]
    fn app_store_badges_logos_and_avatars_are_rejected_as_thumbnails() {
        for bad in [
            "https://observatornews.ro/images/appstores/google.png",
            "https://cdn.x.ro/google-play-badge.png",
            "https://cdn.x.ro/get-it-on-google-play.svg",
            "https://cdn.x.ro/app-store.png",
            "https://cdn.x.ro/img/logo.png",
            "https://cdn.x.ro/avatar/ion.jpg",
            "https://cdn.x.ro/img/placeholder.jpg",
            "data:image/gif;base64,AAAA",
        ] {
            assert!(is_promo_image(bad), "{bad}");
        }
        assert!(!is_promo_image("https://cdn.observatornews.ro/2026/12/15/marko-pavlovici.jpg"));
        assert!(is_promo_tag(r#"<img alt="Descarcă aplicația Observator" src="x.png">"#));
    }

    fn article(title: &str, author: Option<&str>) -> Article {
        Article {
            id: title.into(),
            source: Source::Observator,
            title: title.into(),
            summary: String::new(),
            url: format!("https://observatornews.ro/{title}"),
            image_url: None,
            published_at: 1,
            category: crate::model::Category::Actualitate,
            is_noise: false,
            author: author.map(str::to_string),
            video: false,
            precision: None,
            previous_title: None,
            previous_summary: None,
            content_updated_at: None, outlet_updated_at: None,
        }
    }

    #[test]
    fn hydrated_false_positives_are_evicted_for_author_and_topic_searches() {
        let wanted = Wanted::Author("Andreea Groza".into());
        let list = vec![
            article("Real", Some("Andreea Groza")),
            article("Alt autor", Some("Ion Popescu")),
            article("Neverificat", None),
            article("Inițială", Some("Andreea M. Groza")),
        ];
        let kept = evict_irrelevant(list, &wanted, |id| id != "Neverificat");
        let titles: Vec<&str> = kept.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["Real", "Neverificat", "Inițială"], "un-hydrated candidates stay, evicted only after their page is read");
        // Un-hydrated candidates stay until their page is read.
        assert!(is_relevant(&article("x", None), false, &wanted, None));
        let topic = Wanted::Topic("Guvern".into());
        assert!(!is_relevant(&article("Meci de fotbal", Some("A B")), true, &topic, None));
        assert!(is_relevant(&article("Meci de fotbal", Some("A B")), true, &topic, Some("Premierul a vorbit despre Guvern")), "hydrated text counts");
        assert!(is_relevant(&article("Guvernul se reunește", None), true, &topic, None));
        assert!(looks_like_person("Andreea Groza") && !looks_like_person("guvern"));
    }

    #[test]
    fn author_archive_endpoints_are_diacritic_safe() {
        assert_eq!(author_endpoints(Source::Digi24, "Ștefan Țurcanu", 1), ["https://www.digi24.ro/autor/stefan-turcanu"]);
        assert_eq!(author_endpoints(Source::Digi24, "Ștefan Țurcanu", 3), ["https://www.digi24.ro/autor/stefan-turcanu?p=3"]);
        assert!(author_endpoints(Source::Hotnews, "X Y", 1).is_empty());
    }
}
