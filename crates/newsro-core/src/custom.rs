//! User-added sites: their definitions, a process-wide registry (so the plain value [`Source`] can
//! answer its name, feed and homepage anywhere), persistence, and the network-free half of
//! discovery (addresses, feed links, names, WordPress, icons).

use std::collections::HashSet;
use std::io::Cursor;
use std::sync::{LazyLock, Mutex, RwLock};

use base64::Engine as _;
use image::{ImageFormat, ImageReader, Limits};
use regex::Regex;
use rusqlite::params;
use scraper::{Html, Selector};
use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::dates::now_ms;
use crate::feed::{Channel, Feed};
use crate::model::Source;
use crate::store::{Result, Store};
use crate::sync::Kind;
use crate::sync_store::{note_change, note_deletion};
use crate::text::{collapse_whitespace, normalize, plain_text, resolve_url};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomSource {
    /// `custom:g4media-ro`; stable for the life of the source.
    pub id: String,
    pub name: String,
    pub feed_url: String,
    pub site_url: String,
    /// Small PNG as a `data:` URL, or None (the UI shows a monogram).
    pub logo: Option<String>,
    /// White artwork: needs a dark plate behind it.
    pub logo_is_light: bool,
    pub is_wordpress: bool,
    pub is_enabled: bool,
    pub added_at: i64,
}

// ---------- Registry ----------

static REGISTRY: RwLock<Vec<CustomSource>> = RwLock::new(Vec::new());
/// Each site's name and the first word of its address, folded.
static OWN_NAMES: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());

/// Leaks each distinct string once: ids, names and addresses of a handful of sites.
pub fn intern(text: &str) -> &'static str {
    static POOL: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = pool.get(text) {
        return known;
    }
    let leaked: &'static str = Box::leak(text.to_string().into_boxed_str());
    pool.insert(leaked);
    leaked
}

pub fn set_registry(sources: Vec<CustomSource>) {
    let fold = |text: &str| collapse_whitespace(&normalize(text)).trim().to_string();
    let names = sources.iter().map(|c| (fold(&c.name), fold(&bare_host(&c.site_url)).split(' ').next().unwrap_or_default().to_string())).collect();
    *OWN_NAMES.write().unwrap_or_else(|e| e.into_inner()) = names;
    *REGISTRY.write().unwrap_or_else(|e| e.into_inner()) = sources;
}

/// Whether a (folded) byline only names one of the added sites: "G4Media.ro", "Economedia".
pub fn is_own_name(folded: &str) -> bool {
    OWN_NAMES.read().unwrap_or_else(|e| e.into_inner()).iter().any(|(name, stem)| {
        (name.len() >= 3 && folded.contains(name.as_str())) || (stem.len() >= 4 && folded.replace(' ', "").contains(stem.as_str()))
    })
}

fn read<T>(f: impl FnOnce(&[CustomSource]) -> T) -> T {
    f(&REGISTRY.read().unwrap_or_else(|e| e.into_inner()))
}

pub fn definition(id: &str) -> Option<CustomSource> {
    read(|all| all.iter().find(|c| c.id == id).cloned())
}

pub fn all_sources() -> Vec<Source> {
    read(|all| all.iter().map(|c| Source::Custom(intern(&c.id))).collect())
}

pub fn enabled_sources() -> Vec<Source> {
    read(|all| all.iter().filter(|c| c.is_enabled).map(|c| Source::Custom(intern(&c.id))).collect())
}

// ---------- Ids ----------

pub fn is_custom_id(id: &str) -> bool {
    id.strip_prefix("custom:").is_some_and(|s| !s.is_empty() && s.len() <= 73 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

fn bare_host(url: &str) -> String {
    let host = Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

/// `custom:g4media-ro` from `https://www.g4media.ro/`; a number avoids collisions.
pub fn make_id(site_url: &str, existing: &[CustomSource]) -> String {
    let host = bare_host(site_url);
    let slug = host.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let base = format!("custom:{}", if slug.is_empty() { "sursa" } else { &slug[..slug.len().min(60)] });
    std::iter::once(base.clone()).chain((2..).map(|n| format!("{base}-{n}"))).find(|id| !existing.iter().any(|c| c.id == *id)).unwrap()
}

/// Name for the rows of a removed site: `custom:g4media-ro` → "g4media.ro".
pub fn fallback_name(id: &str) -> String {
    let slug = id.trim_start_matches("custom:");
    match slug.rsplit_once('-') {
        Some((name, tld)) if ["ro", "com", "net", "org", "eu", "md", "info"].contains(&tld) => format!("{name}.{tld}"),
        _ => slug.to_string(),
    }
}

// ---------- Discovery (pure) ----------

/// Probed in order on the site root when a page names no feed.
pub const PROBE_PATHS: [&str; 6] = ["/feed", "/rss", "/rss.xml", "/feed.xml", "/index.xml", "/atom.xml"];

/// "g4media.ro" → `https://g4media.ro/`; None for text that is not a web address.
pub fn normalize_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let text = text.strip_prefix("feed://").unwrap_or(text);
    let with_scheme = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let mut url = Url::parse(&with_scheme).ok()?;
    let valid = matches!(url.scheme(), "http" | "https") && url.domain().is_some_and(|d| d.contains('.') && !d.starts_with('.') && !d.ends_with('.'));
    url.set_fragment(None);
    valid.then(|| url.to_string())
}

pub fn site_root(url: &str) -> Option<String> {
    Url::parse(url).ok()?.join("/").ok().map(|mut u| {
        u.set_query(None);
        u.to_string()
    })
}

/// `http://www.x.ro/feed/` and `https://x.ro/feed` are the same feed.
pub fn feed_key(url: &str) -> String {
    let query = Url::parse(url).ok().and_then(|u| u.query().map(|q| format!("?{q}"))).unwrap_or_default();
    (crate::text::canonical(url) + &query).to_lowercase()
}

fn select(html: &Html, selector: &str, attribute: &str) -> Option<String> {
    html.select(&Selector::parse(selector).ok()?).find_map(|e| e.value().attr(attribute)).map(plain_text).filter(|v| !v.is_empty())
}

/// What a homepage says about its site.
#[derive(Debug, Default)]
pub struct PageFacts {
    pub feeds: Vec<String>,
    pub name: Option<String>,
    pub icons: Vec<String>,
    pub is_wordpress: bool,
}

pub fn page_facts(html: &str, base: &str) -> PageFacts {
    let doc = Html::parse_document(html);
    let mut facts = PageFacts::default();
    let mut icons: Vec<(u32, String)> = Vec::new();
    for link in doc.select(&Selector::parse("link[rel][href]").unwrap()) {
        let get = |n: &str| link.value().attr(n).unwrap_or("").to_lowercase();
        let Some(href) = link.value().attr("href").and_then(|h| resolve_url(h, base)) else { continue };
        let (rel, kind) = (get("rel"), get("type"));
        if rel.contains("alternate") && ["rss", "atom", "rdf"].iter().any(|k| kind.contains(k)) {
            let title = get("title");
            if !title.contains("comment") && !title.contains("comentarii") && !href.contains("/comments/") && !facts.feeds.contains(&href) {
                facts.feeds.push(href);
            }
        } else if rel.contains("icon") && !kind.contains("svg") && !href.to_lowercase().ends_with(".svg") {
            let declared = get("sizes").split(['x', ' ']).filter_map(|n| n.parse::<u32>().ok()).max();
            icons.push((declared.unwrap_or(if rel.contains("apple-touch") { 180 } else { 32 }), href));
        }
    }
    icons.sort_by_key(|i| std::cmp::Reverse(i.0));
    facts.icons = icons.iter().filter(|i| i.0 >= 64).map(|i| i.1.clone()).collect();
    facts.icons.extend(publisher_logo(&doc).and_then(|l| resolve_url(&l, base)));
    facts.icons.extend(icons.into_iter().filter(|i| i.0 < 64).map(|i| i.1));
    facts.name = select(&doc, r#"meta[property="og:site_name"]"#, "content").or_else(|| select(&doc, r#"meta[name="application-name"]"#, "content"));
    let lower = html.to_lowercase();
    facts.is_wordpress = ["api.w.org", "/wp-json/", "/wp-content/", "/wp-includes/"].iter().any(|m| lower.contains(m));
    facts
}

/// JSON-LD organization / publisher logo.
fn publisher_logo(doc: &Html) -> Option<String> {
    fn logo(v: &Value) -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Array(a) => a.iter().find_map(logo),
            Value::Object(o) => o.get("url").or_else(|| o.get("contentUrl")).and_then(Value::as_str).map(str::to_string),
            _ => None,
        }
    }
    fn walk(v: &Value) -> Option<String> {
        match v {
            Value::Array(a) => a.iter().find_map(walk),
            Value::Object(o) => o.get("logo").and_then(logo).or_else(|| o.get("publisher").and_then(walk)).or_else(|| o.get("@graph").and_then(walk)),
            _ => None,
        }
    }
    doc.select(&Selector::parse(r#"script[type="application/ld+json"]"#).unwrap())
        .find_map(|s| serde_json::from_str::<Value>(s.text().collect::<String>().trim()).ok().as_ref().and_then(walk))
}

/// Icon addresses to try, best first: large square icons, the feed's own icon (WordPress keeps
/// bigger copies of it), the publisher logo, `/favicon.ico` last.
pub fn icon_candidates(facts: &PageFacts, channel: &Channel, site_url: &str) -> Vec<String> {
    static WP_ICON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*/cropped-.*)-\d{2,3}x\d{2,3}(\.\w+)$").unwrap());
    let mut out = Vec::new();
    if let Some(image) = channel.image.as_deref().and_then(|i| resolve_url(i, site_url)) {
        if let Some(m) = WP_ICON.captures(&image) {
            out.push(format!("{}-192x192{}", &m[1], &m[2]));
            out.push(format!("{}-180x180{}", &m[1], &m[2]));
        }
        out.extend(facts.icons.iter().cloned());
        out.push(image);
    } else {
        out.extend(facts.icons.iter().cloned());
    }
    out.extend(resolve_url("/favicon.ico", site_url));
    let mut seen = HashSet::new();
    out.retain(|u| seen.insert(u.clone()));
    out.truncate(8);
    out
}

/// "G4Media.ro - Ultimele știri" → "G4Media.ro", "Economedia.ro RSS Feed" → "Economedia.ro".
pub fn clean_name(raw: &str, site_url: &str) -> String {
    static CLUTTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(rss|atom)\b(\s*[12]\.0)?|\bfeed\b|\bflux(ul)?\b|\b(ultimele|toate)\s+([sșş]tiri(le)?)|[sșş]tirile de azi").unwrap());
    let mut name = plain_text(raw);
    for separator in [" | ", " - ", " – ", " — ", " :: ", " » "] {
        if let Some((head, _)) = name.split_once(separator) {
            if head.trim().chars().count() >= 3 {
                name = head.trim().to_string();
            }
        }
    }
    let name = collapse_whitespace(&CLUTTER.replace_all(&name, " "));
    let name = name.trim_matches(|c: char| " -–—|:,".contains(c));
    if name.chars().count() >= 2 {
        name.chars().take(60).collect()
    } else {
        bare_host(site_url)
    }
}

pub fn feed_is_wordpress(feed: &Feed) -> bool {
    feed.channel.generator.to_lowercase().contains("wordpress") || feed.items.iter().take(20).any(|i| i.image_url.as_deref().unwrap_or("").contains("/wp-content/"))
}

/// Downloaded icon → small PNG `data:` URL + "is white artwork". None when it is not a picture.
pub fn encode_logo(bytes: &[u8]) -> Option<(String, bool)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(32 * 1024 * 1024);
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    if image.width() < 16 || image.height() < 16 {
        return None;
    }
    let small = if image.width().max(image.height()) > 96 { image.thumbnail(96, 96) } else { image }.to_rgba8();
    let (mut clear, mut opaque, mut light) = (0u32, 0u32, 0u32);
    for p in small.pixels() {
        if p[3] < 128 {
            clear += 1;
        } else {
            opaque += 1;
            light += u32::from(p[0].min(p[1]).min(p[2]) > 225);
        }
    }
    if opaque == 0 {
        return None;
    }
    let mut png = Cursor::new(Vec::new());
    small.write_to(&mut png, ImageFormat::Png).ok()?;
    let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    Some((format!("data:image/png;base64,{data}"), clear > opaque / 5 && light * 10 > opaque * 9))
}

// ---------- Persistence ----------

impl Store {
    pub fn custom_sources(&self) -> Result<Vec<CustomSource>> {
        Self::read_custom_sources(&self.conn())
    }

    pub(crate) fn read_custom_sources(conn: &rusqlite::Connection) -> Result<Vec<CustomSource>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, feed_url, site_url, logo, logo_is_light, is_wordpress, is_enabled, added_at FROM custom_sources ORDER BY added_at, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CustomSource {
                id: r.get(0)?,
                name: r.get(1)?,
                feed_url: r.get(2)?,
                site_url: r.get(3)?,
                logo: r.get(4)?,
                logo_is_light: r.get(5)?,
                is_wordpress: r.get(6)?,
                is_enabled: r.get(7)?,
                added_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn put_custom_source(&self, c: &CustomSource) -> Result<()> {
        {
            let conn = self.conn();
            Self::write_custom_source(&conn, c)?;
            note_change(&conn, Kind::Source, &c.id, now_ms())?;
        }
        self.changed_by_person();
        Ok(())
    }

    /// The picture belongs to this computer: finding it is not a change to sync.
    pub(crate) fn set_logo(&self, id: &str, logo: Option<&str>, is_light: bool) -> Result<()> {
        self.conn().execute("UPDATE custom_sources SET logo = ?2, logo_is_light = ?3 WHERE id = ?1", params![id, logo, is_light])?;
        Ok(())
    }

    pub(crate) fn write_custom_source(conn: &rusqlite::Connection, c: &CustomSource) -> rusqlite::Result<()> {
        conn.execute(
            "INSERT INTO custom_sources (id, name, feed_url, site_url, logo, logo_is_light, is_wordpress, is_enabled, added_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, feed_url=excluded.feed_url, site_url=excluded.site_url, logo=excluded.logo,
                logo_is_light=excluded.logo_is_light, is_wordpress=excluded.is_wordpress, is_enabled=excluded.is_enabled",
            params![c.id, c.name, c.feed_url, c.site_url, c.logo, c.logo_is_light, c.is_wordpress, c.is_enabled, c.added_at],
        )?;
        Ok(())
    }

    /// Removes the site; its saved articles and history stay readable.
    pub fn delete_custom_source(&self, id: &str) -> Result<()> {
        {
            let mut conn = self.conn();
            // All or none: a site half removed would leave rows the search index points to.
            let tx = conn.transaction()?;
            let added = Self::read_custom_sources(&tx)?.into_iter().find(|c| c.id == id).map(|c| c.added_at);
            Self::remove_custom_source(&tx, id)?;
            note_deletion(&tx, Kind::Source, id, added, now_ms())?;
            tx.commit()?;
        }
        self.changed_by_person();
        Ok(())
    }

    /// The library keeps its own copy, so saved articles stay.
    pub(crate) fn remove_custom_source(conn: &rusqlite::Connection, id: &str) -> Result<()> {
        conn.execute("DELETE FROM articles_fts WHERE rowid IN (SELECT rowid FROM articles WHERE source = ?1)", params![id])?;
        conn.execute("DELETE FROM articles WHERE source = ?1", params![id])?;
        conn.execute("DELETE FROM custom_sources WHERE id = ?1", params![id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str) -> CustomSource {
        CustomSource {
            id: id.into(),
            name: "G4Media".into(),
            feed_url: "https://www.g4media.ro/feed".into(),
            site_url: "https://www.g4media.ro/".into(),
            logo: None,
            logo_is_light: false,
            is_wordpress: true,
            is_enabled: true,
            added_at: 5,
        }
    }

    #[test]
    fn addresses_ids_and_names() {
        assert_eq!(normalize_address(" g4media.ro ").as_deref(), Some("https://g4media.ro/"));
        assert_eq!(normalize_address("https://x.ro/feed#a").as_deref(), Some("https://x.ro/feed"));
        for bad in ["", "două cuvinte", "javascript:alert(1)", "file:///c:/x", "localhost", "http://127.0.0.1/x"] {
            assert_eq!(normalize_address(bad), None, "{bad}");
        }
        assert_eq!(feed_key("http://www.X.ro/feed/"), feed_key("https://x.ro/feed"));
        assert_eq!(make_id("https://www.g4media.ro/", &[]), "custom:g4media-ro");
        assert_eq!(make_id("https://www.g4media.ro/", &[source("custom:g4media-ro")]), "custom:g4media-ro-2");
        assert_eq!(fallback_name("custom:spot-media-ro"), "spot-media.ro");
        assert!(is_custom_id("custom:a-1") && !is_custom_id("custom:") && !is_custom_id("custom:a' OR 1") && !is_custom_id("digi24"));
        assert_eq!(clean_name("G4Media.ro - Ultimele știri", ""), "G4Media.ro");
        assert_eq!(clean_name("Economedia.ro RSS Feed", ""), "Economedia.ro");
        assert_eq!(clean_name("RSS", "https://www.spotmedia.ro/"), "spotmedia.ro");
    }

    #[test]
    fn a_source_serializes_as_its_id_and_reads_the_registry() {
        let s = Source::from_id("custom:registru-test-ro").unwrap();
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"custom:registru-test-ro\"");
        assert_eq!(serde_json::from_str::<Source>("\"custom:registru-test-ro\"").unwrap(), s);
        assert_eq!(serde_json::from_str::<Source>("\"digi24\"").unwrap(), Source::Digi24);
        assert!(serde_json::from_str::<Source>("\"altceva\"").is_err());
        assert_eq!((s.display_name(), s.rss()), ("registru-test.ro", None), "removed site: a readable name, no feed");
    }

    #[test]
    fn homepage_facts_and_icon_order() {
        let html = r#"<head><meta property="og:site_name" content="Economedia">
          <link rel="alternate" type="application/rss+xml" title="Comentarii" href="/comments/feed/">
          <link rel="alternate" type="application/rss+xml" href="/feed/">
          <link rel="icon" href="/i-32.png" sizes="32x32"><link rel="icon" href="/i-192.png" sizes="192x192"><link rel="icon" href="/i.svg" type="image/svg+xml">
          <script type="application/ld+json">{"@graph":[{"@type":"Organization","logo":{"url":"/logo.png"}}]}</script></head><img src="/wp-content/a.jpg">"#;
        let f = page_facts(html, "https://economedia.ro/");
        assert_eq!(f.feeds, ["https://economedia.ro/feed/"]);
        assert_eq!((f.name.as_deref(), f.is_wordpress), (Some("Economedia"), true));
        let channel = Channel { image: Some("https://economedia.ro/u/cropped-e-32x32.png".into()), ..Default::default() };
        let icons = icon_candidates(&f, &channel, "https://economedia.ro/");
        assert_eq!(icons[0], "https://economedia.ro/u/cropped-e-192x192.png");
        assert_eq!(icons[2], "https://economedia.ro/i-192.png");
        assert_eq!(icons.last().unwrap(), "https://economedia.ro/favicon.ico");
    }

    #[test]
    fn logos_are_small_pngs_and_white_art_is_noticed() {
        let png = |pixel: [u8; 4]| {
            let img = image::RgbaImage::from_fn(200, 200, |x, _| if x < 100 { image::Rgba([0, 0, 0, 0]) } else { image::Rgba(pixel) });
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let (url, light) = encode_logo(&png([255, 255, 255, 255])).unwrap();
        assert!(url.starts_with("data:image/png;base64,") && light);
        assert!(!encode_logo(&png([200, 0, 0, 255])).unwrap().1);
        assert!(encode_logo(b"<html>404</html>").is_none());
    }

    #[test]
    fn stored_and_removed() {
        let store = Store::in_memory().unwrap();
        let mut c = source("custom:g4media-ro");
        store.put_custom_source(&c).unwrap();
        c.name = "G4".into();
        c.is_enabled = false;
        store.put_custom_source(&c).unwrap();
        assert_eq!(store.custom_sources().unwrap(), [c]);
        let article = |url: &str, source| crate::parse::make_article(crate::parse::ArticleInput { url, title: "Guvernul decide".into(), summary: String::new(), image_url: None, published_at: 1, source, raw_category: None, author: None });
        store.upsert_articles(&mut [article("https://www.g4media.ro/a", Source::Custom("custom:g4media-ro")), article("https://hotnews.ro/a", Source::Hotnews)]).unwrap();
        store.delete_custom_source("custom:g4media-ro").unwrap();
        assert!(store.custom_sources().unwrap().is_empty());
        assert_eq!(store.article_count().unwrap(), 1, "only the removed site's articles go");
    }
}
