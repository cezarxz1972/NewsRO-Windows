//! Turning feeds, homepages, listing pages and WordPress JSON into articles.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use url::Url;

use crate::author::{best_author, normalize_author};
use crate::dates::{bucharest_time, feed_date_has_seconds, parse_feed_date, now_ms, parse_romanian_date, CalendarDay};
use crate::model::{Article, Category, Precision, Source};
use crate::rss::RssItem;
use crate::text::{canonical, normalize, plain_text, resolve_url, slug};

// ---------- Classification ----------

fn path_of(url: &str) -> String {
    Url::parse(url).map(|u| u.path().to_lowercase()).unwrap_or_default()
}

pub fn classify(source: Source, raw_category: Option<&str>, url: &str) -> Category {
    classify_with_topics(source, raw_category, url, "", "")
}

/// Maps each outlet's own taxonomy (RSS `<category>` or URL path) to a [`Category`], then refines
/// general news into Sănătate / Educație from high-precision headline keywords.
///
/// Precedence (most explicit first):
/// 1. Health / education RSS category or URL section (`Sănătate`, `/sanatate`, `/educatie`, …).
/// 2. Any other RSS category, then any other URL section (`/politica`, `/sport`, …).
/// 3. Source defaults (Digi24 `/stiri/…` = Actualitate, Kanal D = Diverse).
/// 4. Only for the generic buckets (Actualitate / Diverse): headline keywords. One strong signal
///    ("Ministerul Sănătății", "bacalaureat", "vaccin") or two weak ones ("spital" + "medici",
///    "școală" + "elevi") are needed, so an accident whose victim was taken to hospital stays
///    Actualitate. Politics, economy, world, sport and tech are never reclassified by keywords.
pub fn classify_with_topics(source: Source, raw_category: Option<&str>, url: &str, title: &str, summary: &str) -> Category {
    let raw = normalize(raw_category.unwrap_or(""));
    let raw = raw.trim().to_string();
    let path = path_of(url);
    if let Some(explicit) = crate::topics::explicit_health_or_education(&raw, &path) {
        return explicit;
    }
    let base = if let Some(c) = from_raw_category(&raw) {
        c
    } else if let Some(c) = from_path(&path) {
        c
    } else if source == Source::Digi24 && path.starts_with("/stiri/") {
        Category::Actualitate
    } else if source == Source::Kanald {
        Category::Divers
    } else if raw.is_empty() && source != Source::Digi24 {
        Category::Actualitate
    } else {
        Category::Divers
    };
    if !matches!(base, Category::Actualitate | Category::Divers) {
        return base;
    }
    crate::topics::topic(title, summary).unwrap_or(base)
}

pub(crate) fn from_raw_category(raw: &str) -> Option<Category> {
    if raw.is_empty() {
        return None;
    }
    let has = |w: &str| raw.contains(w);
    Some(if has("extern") || has("mapamond") || has("international") {
        Category::Extern
    } else if has("politic") {
        Category::Politica
    } else if has("econom") || has("financ") || has("bani") {
        Category::Economie
    } else if has("sport") {
        Category::Sport
    } else if has("stiint") || has("ilikeit") || has("tech") || has("it ") {
        Category::TechStiinta
    } else if ["actual", "social", "eveniment", "vremea", "justit"].iter().any(|w| has(w)) {
        Category::Actualitate
    } else {
        Category::Divers
    })
}

fn from_path(path: &str) -> Option<Category> {
    const RULES: &[(&str, Category)] = &[
        ("/politica", Category::Politica),
        ("/politic/", Category::Politica),
        ("/externe", Category::Extern),
        ("/extern/", Category::Extern),
        ("/international", Category::Extern),
        ("/mapamond", Category::Extern),
        ("/economie", Category::Economie),
        ("/economic", Category::Economie),
        ("/financiar", Category::Economie),
        ("/sport", Category::Sport),
        ("/sci-tech", Category::TechStiinta),
        ("/stiinta", Category::TechStiinta),
        ("/ilikeit", Category::TechStiinta),
        ("/tehnologie", Category::TechStiinta),
        ("/actualitate", Category::Actualitate),
        ("/eveniment", Category::Actualitate),
        ("/social", Category::Actualitate),
    ];
    RULES.iter().find(|(p, _)| path.contains(p)).map(|(_, c)| *c)
}

/// Advertorials, horoscopes, promo codes and press releases.
pub fn is_noise(title: &str, raw_category: Option<&str>, url: &str) -> bool {
    let t = title.trim();
    if t.starts_with("(P)") || t.starts_with("P:") || t.starts_with("(Advertorial)") {
        return true;
    }
    let nt = normalize(t);
    let cat = normalize(raw_category.unwrap_or(""));
    let path = path_of(url);
    if ["horoscop", "advertorial", "zodia ", "zodiile", "cod promotional", "reducere de", "promotie"].iter().any(|w| nt.contains(w)) {
        return true;
    }
    if nt.trim().starts_with("comunicat de presa") || path.contains("/comunicate") {
        return true;
    }
    if cat.contains("advertorial") || cat.contains("horoscop") || cat.contains("promo") {
        return true;
    }
    path.contains("advertorial") || path.contains("horoscop") || path.contains("/promo")
}

/// Cheap video signal from the title and URL only (cards never load video).
pub fn has_video_hint(url: &str, title: &str) -> bool {
    if path_of(url).contains("/video/") {
        return true;
    }
    let s = slug(url);
    let parts: Vec<&str> = s.split('-').collect();
    if parts.first() == Some(&"video") || parts.last() == Some(&"video") {
        return true;
    }
    title.split(|c: char| !c.is_alphabetic()).any(|w| w == "VIDEO")
}

pub struct ArticleInput<'a> {
    pub url: &'a str,
    pub title: String,
    pub summary: String,
    pub image_url: Option<String>,
    pub published_at: i64,
    pub source: Source,
    pub raw_category: Option<&'a str>,
    pub author: Option<String>,
}

pub fn make_article(input: ArticleInput) -> Article {
    Article {
        id: canonical(input.url),
        source: input.source,
        category: classify_with_topics(input.source, input.raw_category, input.url, &input.title, &input.summary),
        is_noise: is_noise(&input.title, input.raw_category, input.url),
        video: has_video_hint(input.url, &input.title),
        title: input.title,
        summary: input.summary,
        url: input.url.to_string(),
        image_url: input.image_url,
        published_at: input.published_at,
        author: input.author,
        precision: None,
        previous_title: None, previous_summary: None, content_updated_at: None, outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
    }
}

/// RSS items → articles (deduplicated by canonical URL, future dates clamped to now).
pub fn articles_from_items(items: &[RssItem], source: Source, now: i64) -> Vec<Article> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let link = if item.link.trim().is_empty() { item.guid.trim() } else { item.link.trim() };
        if !link.starts_with("http") {
            continue;
        }
        if !seen.insert(canonical(link)) {
            continue;
        }
        let title = plain_text(&item.title);
        if title.is_empty() {
            continue;
        }
        let summary = plain_text(if item.description.is_empty() { &item.content_encoded } else { &item.description });
        let raw = (!item.category.is_empty()).then(|| plain_text(&item.category));
        let parsed = parse_feed_date(&item.pub_date);
        let published = parsed.unwrap_or(now).min(now);
        let precision = match parsed {
            Some(_) if feed_date_has_seconds(&item.pub_date) => Precision::Second,
            // "2026-12-24": a day, not midnight or noon.
            Some(_) if !item.pub_date.contains(':') => Precision::Day,
            Some(_) => Precision::Minute,
            // Never pretend `now` is a real publish time.
            None => Precision::Unknown,
        };
        let mut article = make_article(ArticleInput {
            url: link,
            title,
            summary,
            image_url: item.image_url.clone(),
            published_at: published,
            source,
            raw_category: raw.as_deref(),
            author: normalize_author(&item.author),
        });
        article.precision = Some(precision);
        article.add_outlet_update(parse_feed_date(&item.updated).map(|u| u.min(now)));
        out.push(article);
    }
    out
}

/// Feeds whose `<pubDate>` is the time of the last edit, not of the publication. Digi24 stamps a
/// story again with every edit (78 of 208 on Dec 24 2026, some of them many hours later); its news
/// sitemap keeps the real publication time.
pub mod edit_stamped {
    use super::*;

    /// Where the outlet lists real publication times, for the feeds that need it.
    pub fn sitemap(source: Source) -> Option<&'static str> {
        (source == Source::Digi24).then_some("https://www.digi24.ro/rss_files/google_news.xml")
    }

    /// Canonical URL → publication time.
    pub fn publication_times(xml: &str) -> HashMap<String, i64> {
        let mut out: HashMap<String, i64> = HashMap::new();
        for e in crate::archive::sitemap_entries(xml.as_bytes()) {
            let Some(date) = e.date else { continue };
            out.entry(canonical(&e.url)).and_modify(|d| *d = date.min(*d)).or_insert(date);
        }
        out
    }

    /// Feed items with the edit time where it belongs and the publication time from the sitemap.
    /// A story the sitemap does not list has an unknown date: its page is read, and until then the
    /// edit time only places it in the list and is never shown as a publication time.
    pub fn corrected(articles: &mut [Article], published: &HashMap<String, i64>, now: i64) {
        for a in articles.iter_mut().filter(|a| a.has_verified_date()) {
            a.add_outlet_update(Some(a.published_at));
            match published.get(&a.id) {
                Some(date) => {
                    a.published_at = (*date).min(now);
                    a.precision = Some(Precision::Second);
                }
                None => a.precision = Some(Precision::Unknown),
            }
        }
    }
}

// ---------- Homepages ----------

static PATTERNS: LazyLock<HashMap<Source, Regex>> = LazyLock::new(|| {
    let p = |s| Regex::new(s).unwrap();
    HashMap::from([
        (Source::Digi24, p(r##"href="((?:https://www\.digi24\.ro)?/stiri/[^"#?]+-\d{6,})""##)),
        (Source::Protv, p(r##"href="(https://stirileprotv\.ro/[a-z0-9\-/]+/[a-z0-9-]{12,}\.html)""##)),
        (Source::Observator, p(r##"href="((?:https://observatornews\.ro)?/[a-z-]+/[^"#?]+-\d{5,}\.html)""##)),
        (Source::Agerpres, p(r##"href="(https://(?:www\.)?agerpres\.ro/[a-z-]+/\d{4}/\d{2}/\d{2}/[^"#?]+--\d{5,})""##)),
        (Source::Kanald, p(r##"href="(https://www\.kanald\.ro/[a-z0-9-]{12,}-\d{7,})""##)),
        (Source::Hotnews, p(r##"href="(https://hotnews\.ro/[a-z0-9-]{12,}-\d{6,})""##)),
    ])
});

/// Digi24 lists stories of every section on its search and author pages; the feed keeps to `/stiri/`.
static DIGI24_ALL_SECTIONS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r##"href="((?:https://www\.digi24\.ro)?/(?:stiri|magazin|fara-categorie|special|opinii)/[^"#?]+-\d{6,})""##).unwrap());

/// Byte-safe slice (indices moved down to char boundaries).
fn cut(s: &str, mut a: usize, mut b: usize) -> &str {
    b = b.min(s.len());
    a = a.min(b);
    while a > 0 && !s.is_char_boundary(a) {
        a -= 1;
    }
    while b < s.len() && !s.is_char_boundary(b) {
        b += 1;
    }
    &s[a..b]
}

#[derive(Debug, Clone)]
pub struct Span {
    pub url: String,
    pub slug: String,
    pub ranges: Vec<(usize, usize)>,
}

/// Splits HTML into spans owned by article links (up to the next link to a different article).
pub fn article_spans(html: &str, source: Source) -> Vec<Span> {
    PATTERNS.get(&source).map(|p| spans_of(html, source, p)).unwrap_or_default()
}

fn spans_of(html: &str, source: Source, pattern: &Regex) -> Vec<Span> {
    let base = source.home();
    let occ: Vec<(String, String, usize)> = pattern
        .captures_iter(html)
        .filter_map(|m| {
            let url = resolve_url(&m[1], base)?;
            let s = slug(&url);
            (s.len() > 12).then(|| (url, s, m.get(0).unwrap().start()))
        })
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut by_slug: HashMap<String, Span> = HashMap::new();
    for (i, (url, s, start)) in occ.iter().enumerate() {
        let next = occ[i + 1..].iter().find(|o| &o.1 != s).map(|o| o.2).unwrap_or(html.len());
        let span = by_slug.entry(s.clone()).or_insert_with(|| {
            order.push(s.clone());
            Span { url: url.clone(), slug: s.clone(), ranges: Vec::new() }
        });
        span.ranges.push((*start, next));
    }
    order.into_iter().filter_map(|s| by_slug.remove(&s)).collect()
}

/// Slugs in homepage order (index 0 = lead story).
pub fn ordered_slugs(html: &str, source: Source, limit: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let Some(pattern) = PATTERNS.get(&source) else { return out };
    for m in pattern.captures_iter(html) {
        let Some(url) = resolve_url(&m[1], source.home()) else { continue };
        let s = slug(&url);
        if s.len() <= 12 || !seen.insert(s.clone()) {
            continue;
        }
        out.push(s);
        if out.len() == limit {
            break;
        }
    }
    out
}

static BG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"background-image:\s*url\(['"]?([^'")]+)['"]?\)"#).unwrap());

fn is_icon(v: &str) -> bool {
    let l = v.to_lowercase();
    l.contains("logo") || l.ends_with(".svg") || l.contains("favicon") || l.contains("avatar") || crate::hygiene::is_promo_image(v)
}

fn first_image(text: &str) -> Option<String> {
    crate::picture::first_in(text, |address, _| (address.starts_with("http") || address.starts_with('/')) && !is_icon(address))
}

fn upscale_wordpress(url: String) -> String {
    let Ok(mut u) = Url::parse(&url) else { return url };
    let w: Option<u32> = u.query_pairs().find(|(k, _)| k == "w").and_then(|(_, v)| v.parse().ok());
    if !u.path().contains("/wp-content/uploads/") || !w.is_some_and(|w| w < 600) {
        return url;
    }
    u.set_query(Some("w=1024"));
    u.to_string()
}

/// slug → thumbnail URL shown next to the article on the homepage.
pub fn homepage_images(html: &str, source: Source, spans: &[Span]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for a in spans {
        for &(start, end) in &a.ranges {
            let before = cut(html, start.saturating_sub(900), start);
            let image = first_image(cut(html, start, end)).or_else(|| BG.captures_iter(before).last().map(|c| c[1].to_string()));
            let Some(url) = image.and_then(|i| resolve_url(&i, source.home())) else { continue };
            out.insert(a.slug.clone(), upscale_wordpress(url));
            break;
        }
    }
    out
}

static ANCHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<a\b[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap());

static LINK_HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<h[1-4]\b[^>]*>(.*?)</h[1-4]>").unwrap());

/// Longest anchor text per absolute URL, with its byte position. When a link wraps the whole card
/// (Știrile ProTV archive pages), only the headline in it counts, not the photo credit or the date.
pub fn anchor_titles(html: &str, source: Source) -> HashMap<String, (String, usize)> {
    let mut best: HashMap<String, ((bool, usize), String, usize)> = HashMap::new();
    for m in ANCHOR.captures_iter(html) {
        let Some(url) = resolve_url(&m[1], source.home()) else { continue };
        let headline = LINK_HEADING.captures(&m[2]).map(|h| plain_text(&h[1])).filter(|t| t.chars().count() >= 15);
        let is_headline = headline.is_some();
        let text = headline.unwrap_or_else(|| plain_text(&m[2]));
        let rank = (is_headline, text.chars().count());
        if text.is_empty() || best.get(&url).is_some_and(|b| rank <= b.0) {
            continue;
        }
        best.insert(url, (rank, text, m.get(0).unwrap().start()));
    }
    best.into_iter().map(|(url, (_, text, at))| (url, (text, at))).collect()
}

static PARA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<p\b[^>]*>(.*?)</p>").unwrap());

fn first_paragraph(text: &str) -> Option<String> {
    let m = PARA.captures(text)?;
    let plain = plain_text(&m[1]);
    (plain.chars().count() >= 30).then_some(plain)
}

static STAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d{2})-(\d{2})-(\d{4})\s+(\d{2}):(\d{2})").unwrap());
static URL_DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/((?:19|20)\d{2})/(\d{2})/(\d{2})/").unwrap());

/// "12-12-2026 23:08" (Agerpres) as Bucharest local time.
fn stamp_date(text: &str) -> Option<i64> {
    let m = STAMP.captures(text)?;
    bucharest_time(m[3].parse().ok()?, m[2].parse().ok()?, m[1].parse().ok()?, m[4].parse().ok()?, m[5].parse().ok()?, 0)
}

/// Noon (Bucharest) of a `/YYYY/MM/DD/` URL date.
pub fn url_date(url: &str) -> Option<i64> {
    let m = URL_DATE.captures(url)?;
    bucharest_time(m[1].parse().ok()?, m[2].parse().ok()?, m[3].parse().ok()?, 12, 0, 0)
}

/// Where one card of a page ends and the next begins. Some cards print their date before the
/// headline and some print none at all: without this a card took the date of its neighbour
/// (Digi24's undated card the one above it, Agerpres' the one below).
static CARD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<(?:article|li)\b|<div\b[^>]*\bclass="(?:card|col-12|main-article|[^" ]*news-item)[" ]"#).unwrap());

/// The text from an article's link up to the next card.
fn own_card(text: &str) -> &str {
    CARD.find(text).map_or(text, |m| &text[..m.start()])
}

/// Up to `reach` bytes before a link, from where its own card opens.
fn before_link(html: &str, link: usize, reach: usize) -> &str {
    let text = cut(html, link.saturating_sub(reach), link);
    CARD.find_iter(text).last().map_or(text, |m| &text[m.start()..])
}

/// Articles built from a homepage (Agerpres has no usable RSS).
pub fn homepage_articles(html: &str, source: Source, now: i64) -> Vec<Article> {
    let spans = article_spans(html, source);
    let images = homepage_images(html, source, &spans);
    let titles = anchor_titles(html, source);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for a in &spans {
        let Some((title, location)) = titles.get(&a.url) else { continue };
        if title.chars().count() < 15 || !seen.insert(canonical(&a.url)) {
            continue;
        }
        let owning: Vec<_> = a.ranges.iter().filter(|(s, e)| location >= s && location < e).copied().collect();
        let ranges = if owning.is_empty() { a.ranges.clone() } else { owning };
        let texts: Vec<&str> = ranges.iter().map(|&(s, e)| cut(html, s, e)).collect();
        let section = Url::parse(&a.url).ok().and_then(|u| u.path_segments().and_then(|mut p| p.next().map(str::to_string))).unwrap_or_default();
        let stamped = ranges.iter().find_map(|&(s, e)| stamp_date(own_card(cut(html, s, e))).or_else(|| stamp_date(before_link(html, s, 400))));
        let dated = stamped.map(|ms| (ms, Precision::Minute)).or_else(|| url_date(&a.url).map(|ms| (ms, Precision::Day)));
        let published = dated.map(|d| d.0).unwrap_or(now).min(now);
        let mut article = make_article(ArticleInput {
            url: &a.url,
            title: title.clone(),
            summary: texts.iter().find_map(|t| first_paragraph(t)).unwrap_or_default(),
            image_url: images.get(&a.slug).cloned(),
            published_at: published,
            source,
            raw_category: Some(&section),
            author: None,
        });
        article.precision = Some(dated.map(|d| d.1).unwrap_or(Precision::Unknown));
        out.push(article);
    }
    out
}

// ---------- Listing pages (search results, "ultimele știri") ----------

static TIME_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<time\b[^>]*datetime="([^"]+)""#).unwrap());
static DATA_DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)data-(?:date|time|published)="([^"]+)""#).unwrap());
static VISIBLE_NUMERIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{1,2}[.\-/]\d{1,2}[.\-/]\d{4}(?:[^\d]{1,12}?\d{1,2}:\d{2}(?::\d{2})?)?").unwrap());
static VISIBLE_LONG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\d{1,2}\s+(?:ianuarie|februarie|martie|aprilie|mai|iunie|iulie|august|septembrie|octombrie|noiembrie|decembrie)\s+\d{4}(?:[^\d]{1,8}\d{1,2}:\d{2})?").unwrap()
});
static BYLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<(?:span|div|p|a)\b[^>]*class="[^"]*(?:author|autor|byline)[^"]*"[^>]*>(.*?)</(?:span|div|p|a)>"#).unwrap()
});

static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<h[1-6]\b.*?</h[1-6]>").unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r">\s*(\d{2}):(\d{2})\s*-\s*<a\s+$").unwrap());

/// "15:15 - <a href=…/2026/12/24/…>" (Agerpres lists): the hour printed right before the link, on
/// the day its URL names.
fn clock_before(html: &str, link: usize, url: &str) -> Option<(i64, Precision)> {
    let m = CLOCK.captures(cut(html, link.saturating_sub(40), link))?;
    let d = URL_DATE.captures(url)?;
    let ms = bucharest_time(d[1].parse().ok()?, d[2].parse().ok()?, d[3].parse().ok()?, m[1].parse().ok()?, m[2].parse().ok()?, 0)?;
    Some((ms, Precision::Minute))
}

/// The short texts between tags, without headings and the headline itself. "Cresc pensiile de la
/// 1 ianuarie 2027" names a date in a headline or teaser; it is not when the story appeared.
fn labels(text: &str, title: &str) -> String {
    TAG.split(&HEADING.replace_all(cut(text, 0, 6000), " "))
        .map(plain_text)
        .filter(|t| !t.is_empty() && t.chars().count() <= 60 && t != title)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The date printed around a headline: `<time>`, a `data-` attribute, or a short label of its own.
pub(crate) fn listing_date(text: &str, title: &str) -> Option<(i64, Precision)> {
    if let Some(m) = TIME_TAG.captures(text) {
        if let Some(p) = parse_romanian_date(&m[1]) {
            return Some(p);
        }
    }
    for d in DATA_DATE.captures_iter(text) {
        if let Some(p) = parse_romanian_date(&d[1]) {
            return Some(p);
        }
    }
    let visible = labels(text, title);
    if let Some(m) = VISIBLE_NUMERIC.find(&visible) {
        return parse_romanian_date(m.as_str());
    }
    VISIBLE_LONG.find(&visible).and_then(|m| parse_romanian_date(m.as_str()))
}

fn listing_byline(text: &str) -> Option<String> {
    BYLINE.captures(text).and_then(|m| normalize_author(&m[1]))
}

#[derive(Debug, Clone)]
pub struct ListingItem {
    pub url: String,
    pub title: String,
    pub summary: String,
    pub image_url: Option<String>,
    pub author: Option<String>,
    pub published: Option<(i64, Precision)>,
    /// Whether the card says the story has a video; None when the outlet's cards do not tell.
    pub has_video: Option<bool>,
}

/// Search / author / topic result pages: sidebar widgets, navigation, footers and app-download
/// banners are removed before any link is extracted (see [`crate::hygiene::main_content`]).
pub fn search_listing_items(html: &str, source: Source) -> Vec<ListingItem> {
    // Every list of Știrile ProTV is made of the same cards; its homepage is not.
    if source == Source::Protv {
        let cards = crate::protv_list::cards(html, now_ms());
        if !cards.is_empty() {
            return cards;
        }
    }
    let html = crate::hygiene::main_content(html);
    let spans = match source {
        Source::Digi24 => spans_of(&html, source, &DIGI24_ALL_SECTIONS),
        _ => article_spans(&html, source),
    };
    // Știrile ProTV marks every card of an archive page whose story has its own video. A page
    // without a single mark proves nothing: the design may have changed.
    let marks_videos = source == Source::Protv && html.contains(crate::hygiene::VIDEO_ICON);
    items_of(&html, source, spans, marks_videos)
}

/// Search-result and "latest" listing pages → items with dates and bylines where shown.
pub fn listing_items(html: &str, source: Source) -> Vec<ListingItem> {
    if source == Source::Protv {
        let cards = crate::protv_list::cards(html, now_ms());
        if !cards.is_empty() {
            return cards;
        }
    }
    items_of(html, source, article_spans(html, source), false)
}

fn items_of(html: &str, source: Source, spans: Vec<Span>, marks_videos: bool) -> Vec<ListingItem> {
    let titles = anchor_titles(html, source);
    let images = homepage_images(html, source, &spans);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for a in spans.iter().filter(|a| source != Source::Protv || crate::protv::is_story(&a.url)) {
        let Some((title, _)) = titles.get(&a.url) else { continue };
        let title = &crate::hygiene::clean_listing_title(title);
        if title.chars().count() < 15 || !seen.insert(canonical(&a.url)) {
            continue;
        }
        let ranges: Vec<_> = a.ranges.iter().take(2).copied().collect();
        let own: Vec<&str> = ranges.iter().map(|&(s, e)| cut(html, s, e)).collect();
        let settled = |d| if source == Source::Protv { crate::protv::settled(d, &a.url) } else { Some(d) };
        let printed = |t: &str| listing_date(t, title).and_then(settled).filter(|d| CalendarDay::containing(d.0) <= CalendarDay::containing(now_ms()));
        // Many cards print the date above the headline: look a little before the link too.
        let wide = |&(s, e): &(usize, usize)| {
            let start = s - before_link(html, s, 400).len();
            printed(cut(html, start, s + own_card(cut(html, s, e)).len().min(2500)))
        };
        let published = own
            .iter()
            .find_map(|t| printed(own_card(t)))
            .or_else(|| ranges.iter().find_map(wide))
            .or_else(|| a.ranges.iter().find_map(|&(s, _)| clock_before(html, s, &a.url)))
            .or_else(|| url_date(&a.url).map(|ms| (ms, Precision::Day)));
        out.push(ListingItem {
            url: a.url.clone(),
            title: title.clone(),
            summary: own.iter().find_map(|t| first_paragraph(t)).unwrap_or_default(),
            image_url: images.get(&a.slug).cloned(),
            author: own.iter().find_map(|t| listing_byline(t)),
            published,
            has_video: marks_videos.then(|| own.iter().any(|t| own_card(t).contains(crate::hygiene::VIDEO_ICON))),
        });
    }
    out
}

pub fn article_from_listing(item: &ListingItem, source: Source, now: i64) -> Article {
    let mut a = make_article(ArticleInput {
        url: &item.url,
        title: item.title.clone(),
        summary: item.summary.clone(),
        image_url: item.image_url.clone(),
        published_at: item.published.map(|p| p.0).unwrap_or(now).min(now),
        source,
        raw_category: None,
        author: item.author.clone(),
    });
    a.precision = Some(item.published.map(|p| p.1).unwrap_or(Precision::Unknown));
    a.has_video = item.has_video;
    a
}

// ---------- WordPress REST (HotNews, user-added WordPress sites) ----------

fn name_from(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let names: Vec<String> = items.iter().filter_map(name_from).collect();
            (!names.is_empty()).then(|| names.join(", "))
        }
        Value::Object(o) => o.get("name").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

pub fn wordpress_articles(json: &str, source: Source, now: i64) -> Vec<Article> {
    let Ok(Value::Array(posts)) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    posts
        .iter()
        .filter_map(|post| {
            let link = post.get("link")?.as_str()?;
            let title = plain_text(post.pointer("/title/rendered").and_then(Value::as_str).unwrap_or(""));
            if title.is_empty() {
                return None;
            }
            let summary = plain_text(post.pointer("/excerpt/rendered").and_then(Value::as_str).unwrap_or(""));
            let stamp = |name: &str| post.get(name).and_then(Value::as_str);
            // Posts HotNews migrated in 2024 carry the local time in `date_gmt` too; read as UTC
            // they would show two or three hours late.
            let published = stamp("date_gmt")
                .filter(|gmt| source != Source::Hotnews || Some(*gmt) != stamp("date"))
                .and_then(|d| parse_romanian_date(&format!("{d}Z")))
                .or_else(|| stamp("date").and_then(parse_romanian_date))
                .map(|p| p.0);
            let verified = published.is_some();
            let published = published.unwrap_or(now);
            let meta = post.pointer("/parsely/meta");
            let a1 = meta.and_then(|m| m.get("author")).and_then(name_from);
            let a2 = meta.and_then(|m| m.get("creator")).and_then(name_from);
            let a3 = post.pointer("/yoast_head_json/author").and_then(name_from);
            // `_embed=author,wp:featuredmedia`: the post author's public name and the picture.
            let a4 = post.pointer("/_embedded/author").and_then(name_from);
            let author = best_author([a1.as_deref(), a2.as_deref(), a3.as_deref(), a4.as_deref()]);
            let media = post.pointer("/_embedded/wp:featuredmedia/0");
            let sizes = ["medium_large", "large", "medium"].map(|size| format!("/media_details/sizes/{size}/source_url"));
            let embedded = sizes.iter().map(String::as_str).chain(["/source_url"]).find_map(|path| media?.pointer(path)?.as_str());
            let image = post.get("jetpack_featured_media_url").and_then(Value::as_str).filter(|s| !s.is_empty()).or(embedded).map(str::to_string);
            let mut a = make_article(ArticleInput {
                url: link,
                title,
                summary,
                image_url: image,
                published_at: published.min(now),
                source,
                raw_category: None,
                author,
            });
            a.precision = Some(if verified { Precision::Second } else { Precision::Unknown });
            let modified = post.get("modified_gmt").and_then(Value::as_str).and_then(|d| parse_romanian_date(&format!("{d}Z")));
            a.add_outlet_update(modified.map(|m| m.0.min(now)));
            Some(a)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_from_rss_tags_and_url_paths() {
        assert_eq!(classify(Source::Protv, Some("Știri externe"), "https://x"), Category::Extern);
        assert_eq!(classify(Source::Protv, Some("Știri Politice"), "https://x"), Category::Politica);
        assert_eq!(classify(Source::Protv, Some("iLikeIT"), "https://x"), Category::TechStiinta);
        assert_eq!(classify(Source::Digi24, None, "https://www.digi24.ro/stiri/economie/a-1"), Category::Economie);
        assert_eq!(classify(Source::Digi24, None, "https://www.digi24.ro/stiri/a-1"), Category::Actualitate);
        assert_eq!(classify(Source::Kanald, None, "https://www.kanald.ro/a-1"), Category::Divers);
    }

    #[test]
    fn advertorials_and_horoscopes_are_noise() {
        assert!(is_noise("P: Oferta lunii", None, "https://a.ro/x"));
        assert!(is_noise("(P) Cel mai bun credit", None, "https://a.ro/x"));
        assert!(is_noise("Horoscop 13 decembrie", None, "https://a.ro/x"));
        assert!(!is_noise("Guvernul a adoptat bugetul", Some("Politică"), "https://a.ro/x"));
    }

    #[test]
    fn video_hint_from_title_and_url_only() {
        assert!(has_video_hint("https://stirileprotv.ro/stiri/a.html", "VIDEO Explozie la Belgrad"));
        assert!(has_video_hint("https://stirileprotv.ro/stiri/explozie-belgrad-video", "Explozie la Belgrad"));
        assert!(!has_video_hint("https://www.digi24.ro/stiri/videochat", "Videochat cu ministrul"));
        assert!(!has_video_hint("https://hotnews.ro/bugetul-pe-2027", "Bugetul pe 2027"));
    }

    #[test]
    fn wordpress_posts_have_exact_dates_authors_and_images() {
        let json = r#"[{"date":"2023-12-05T10:00:00","date_gmt":"2023-12-05T08:00:00","link":"https://hotnews.ro/a-b-c-d-e-f-1234567",
            "title":{"rendered":"Bugetul &#8211; votat"},"excerpt":{"rendered":"<p>Rezumat</p>"},
            "jetpack_featured_media_url":"https://hotnews.ro/i.jpg","parsely":{"meta":{"author":[{"name":"Ion Pop"}]}}}]"#;
        let a = &wordpress_articles(json, Source::Hotnews, i64::MAX)[0];
        assert_eq!(a.title, "Bugetul – votat");
        assert_eq!(a.published_at, 1_701_763_200_000);
        assert_eq!(a.author.as_deref(), Some("Ion Pop"));
        assert_eq!(a.precision, Some(Precision::Second));
        assert!(wordpress_articles("not json", Source::Hotnews, 0).is_empty());
    }

    #[test]
    fn listing_items_read_time_tags_and_bylines() {
        let html = r#"<div class="art"><a href="https://hotnews.ro/guvernul-a-adoptat-bugetul-pe-2027-1234567">Guvernul a adoptat bugetul pe 2027 în ședința de azi</a>
            <time datetime="2026-12-12T21:05:09+02:00">acum</time><span class="author-name">de Ana Pop</span>
            <p>Un rezumat suficient de lung pentru a fi considerat paragraf.</p></div>"#;
        let items = listing_items(html, Source::Hotnews);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].author.as_deref(), Some("Ana Pop"));
        assert_eq!(items[0].published, Some((1_797_102_309_000, Precision::Second)));
        assert!(items[0].summary.starts_with("Un rezumat"));
    }
}
