//! Exact-day archives: where each outlet publishes "everything from one day" and how to read it.
//!
//! Verified in December 2026:
//! - HotNews: WordPress REST `wp-json/wp/v2/posts?after=…&before=…` (exact `date_gmt`, authors, images),
//!   and one sitemap per day (`sitemap.xml?yyyy=2023&mm=12&dd=05`).
//! - Digi24: a news sitemap (last two days) and monthly ones `/sitemaps/sitemap-articles-YYYY-MM.xml`
//!   (September 2012 → now), whose `lastmod` is the time of publication.
//! - Știrile ProTV: monthly sitemaps `/sitemap/YYYY.MM.xml` (2017 → now), `loc` + `lastmod` only.
//! - Observator: `sitemap-news.php` (last 36 hours) and numbered `/o_cache/sitemap/sitemap_articole_N.xml`,
//!   in the order of the stories' ids, found by binary search.
//! - Agerpres: weekday digest `/stirile-zilei/<n>` (2274 = 11 Dec 2026), and its sections page by page
//!   (`/politic/300`); links carry `/YYYY/MM/DD/`.
//! - Kanal D: yearly gzip sitemaps on `cdn.knd.ro`, one per section for this year, plus the
//!   `news-rss.xml` news sitemap for recent days.

use std::collections::HashSet;
use std::io::Read;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::dates::{month_number, parse_romanian_date, CalendarDay};
use crate::model::{Article, Source};
use crate::model::Precision;
use crate::parse::{make_article, ArticleInput};
use crate::text::{canonical, normalize, plain_text, title_from_slug};

// ---------- Sitemaps ----------

#[derive(Debug, Clone, PartialEq)]
pub struct SitemapEntry {
    pub url: String,
    /// `news:publication_date`, else `lastmod`.
    pub date: Option<i64>,
    /// `date` is when the story was published, not its last edit.
    pub is_publication: bool,
    pub title: Option<String>,
    pub image_url: Option<String>,
}

impl SitemapEntry {
    /// What `date` tells about the publication: a last edit only tells the day (the time comes
    /// from the story's own page). Digi24 writes the time of publication there.
    pub fn precision(&self, source: Source) -> Precision {
        if self.is_publication || source == Source::Digi24 { Precision::Second } else { Precision::Day }
    }
}

fn find(hay: &[u8], needle: &[u8], from: usize, before: usize) -> Option<usize> {
    let end = before.min(hay.len());
    if from >= end || needle.len() > end - from {
        return None;
    }
    hay[from..end].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn tag_text(bytes: &[u8], open: &[u8], close: &[u8], block: (usize, usize)) -> Option<String> {
    let start = find(bytes, open, block.0, block.1)? + open.len();
    let end = find(bytes, close, start, block.1)?;
    let value = String::from_utf8_lossy(&bytes[start..end]).trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn decode(value: &str) -> String {
    let mut text = value.trim();
    if let Some(inner) = text.strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")) {
        text = inner;
    }
    if text.contains('&') {
        plain_text(text)
    } else {
        text.trim().to_string()
    }
}

/// Fast byte scanner for (multi-megabyte) sitemaps: no DOM, and a truncated document (an HTTP
/// Range probe) still yields every complete entry before the cut.
pub fn sitemap_entries(bytes: &[u8]) -> Vec<SitemapEntry> {
    const LOC: &[u8] = b"<loc>";
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(open) = find(bytes, LOC, cursor, bytes.len()) {
        let next = find(bytes, LOC, open + LOC.len(), bytes.len()).unwrap_or(bytes.len());
        let block = (open, next);
        cursor = next;
        let Some(loc) = tag_text(bytes, LOC, b"</loc>", block) else { continue };
        let url = decode(&loc);
        if !url.starts_with("http") {
            continue;
        }
        let date_in = |open, close| tag_text(bytes, open, close, block).and_then(|d| parse_romanian_date(&d)).map(|p| p.0);
        let published = date_in(&b"<news:publication_date>"[..], &b"</news:publication_date>"[..]);
        let date = published.or_else(|| date_in(b"<lastmod>", b"</lastmod>"));
        let title = [
            tag_text(bytes, b"<news:title>", b"</news:title>", block),
            tag_text(bytes, b"<image:title>", b"</image:title>", block),
            tag_text(bytes, b"<image:caption>", b"</image:caption>", block),
        ]
        .into_iter()
        .flatten()
        .map(|t| decode(&t))
        .find(|t| t.chars().count() >= 12);
        let image_url = tag_text(bytes, b"<image:loc>", b"</image:loc>", block).map(|t| decode(&t));
        out.push(SitemapEntry { url, date, is_publication: published.is_some(), title, image_url });
    }
    out
}

/// Gzip inflate with a hard output cap (sitemaps are small; a bomb is refused). None if not gzip,
/// corrupt, truncated or over the limit.
pub fn gunzip(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    if !is_gzip(data) {
        return None;
    }
    let mut out = Vec::new();
    let decoder = flate2::read::GzDecoder::new(data);
    let read = decoder.take(limit as u64 + 1).read_to_end(&mut out).ok()?;
    (read <= limit).then_some(out)
}

pub fn is_gzip(data: &[u8]) -> bool {
    data.len() >= 18 && data[0] == 0x1f && data[1] == 0x8b
}

// ---------- Endpoints ----------

const WP_FIELDS: &str = "id,date,date_gmt,modified_gmt,link,title,excerpt,jetpack_featured_media_url,parsely";
/// Most posts WordPress gives at once.
pub const WP_PAGE: u32 = 100;

/// Padded by 3 hours on both sides (WordPress interprets bounds in site time); results are then
/// filtered to the exact Bucharest day.
pub fn wordpress_day_url(home: &str, day: CalendarDay, page: u32, per_page: u32) -> String {
    let after = CalendarDay::local_stamp(day.start() - 3 * 3_600_000);
    let before = CalendarDay::local_stamp(day.next_start() + 3 * 3_600_000);
    // 9 KB a post: only other sites need it for the author and the picture.
    let yoast = if Source::of_url(home) == Some(Source::Hotnews) { "" } else { ",yoast_head_json" };
    format!(
        "{home}/wp-json/wp/v2/posts?after={after}&before={before}&per_page={per_page}&page={}&orderby=date&order=desc&_fields={WP_FIELDS}{yoast}",
        page.max(1)
    )
}

/// Every address HotNews published on a day. `lastmod` is in UTC and may be a later edit.
pub fn hotnews_day_sitemap_url(day: CalendarDay) -> String {
    format!("https://hotnews.ro/sitemap.xml?yyyy={:04}&mm={:02}&dd={:02}", day.year, day.month, day.day)
}

/// News sitemaps: the last two days, with headlines and exact times.
pub const DIGI24_NEWS_SITEMAP: &str = "https://www.digi24.ro/rss_files/google_news.xml";
pub const OBSERVATOR_NEWS_SITEMAP: &str = "https://observatornews.ro/sitemap-news.php";

pub fn is_recent(day: CalendarDay, now: i64) -> bool {
    CalendarDay::containing(now).adding(-2) <= day
}

/// Its first files (June to mid-September 2012) name programmes, and a story a week.
pub fn digi24_first_day() -> CalendarDay {
    CalendarDay::new(2012, 9, 16).unwrap()
}

/// Digi24's month files of 2012–2018 also name every part of its programmes, national and regional:
/// a quarter of the addresses, nearly all of them until September 2012. They now lead to the
/// programme's own page, which has neither the part nor its date (Dec 2026).
pub fn is_digi24_show(url: &str) -> bool {
    Source::of_url(url) == Some(Source::Digi24)
        && url::Url::parse(url).is_ok_and(|u| ["/emisiuni/", "/emisiuni-regionale/"].iter().any(|section| u.path().starts_with(section)))
}

pub fn kanald_first_day() -> CalendarDay {
    CalendarDay::new(2017, 1, 1).unwrap()
}

pub fn digi24_sitemap_url(day: CalendarDay) -> String {
    format!("https://www.digi24.ro/sitemaps/sitemap-articles-{:04}-{:02}.xml", day.year, day.month)
}

pub fn protv_sitemap_url(day: CalendarDay) -> String {
    format!("https://stirileprotv.ro/sitemap/{:04}.{:02}.xml", day.year, day.month)
}

/// When the month of a Știrile ProTV sitemap ended; None for other sitemaps and the current month.
pub fn closed_protv_month(url: &str, now: i64) -> Option<i64> {
    let (year, month) = url.strip_prefix("https://stirileprotv.ro/sitemap/")?.strip_suffix(".xml")?.split_once('.')?;
    let first = CalendarDay::new(year.parse().ok()?, month.parse().ok()?, 1)?;
    Some(first.last_of_month().next_start()).filter(|end| *end <= now)
}

pub const KANALD_NEWS_SITEMAP: &str = "https://www.kanald.ro/news-rss.xml";

/// This year's sections of Kanal D that carry news (programme, promo, film and rules are left out).
const KANALD_SECTIONS: [&str; 14] = [
    "actualitate", "stiri", "social", "politica", "economie", "international", "vremea-meteo", "inedit", "sanatate-frumusete", "monden", "vedete",
    "divertisment", "sport", "interviuri",
];

/// Yearly archive for past years; for this one the recent news sitemap and a file per section.
pub fn kanald_sitemap_urls(day: CalendarDay, now: i64) -> Vec<String> {
    let today = CalendarDay::containing(now);
    let base = "https://cdn.knd.ro/media/sitemaps/kanald.ro/";
    if day.year < today.year {
        return vec![format!("{base}sitemap_{}.xml.gz", day.year)];
    }
    let mut urls = Vec::new();
    if today.adding(-3) <= day {
        urls.push(KANALD_NEWS_SITEMAP.to_string());
    }
    urls.extend(KANALD_SECTIONS.iter().map(|section| format!("{base}sitemap_{section}.xml.gz")));
    urls
}

pub const OBSERVATOR_INDEX: &str = "https://observatornews.ro/o_cache/sitemap/sitemap.xml";

pub fn observator_first_day() -> CalendarDay {
    CalendarDay::new(2020, 1, 1).unwrap()
}

/// Numbered article sitemaps from the index, ascending (= chronological).
pub fn observator_article_sitemaps(index: &[u8]) -> Vec<(u32, String)> {
    let mut files: Vec<(u32, String)> = sitemap_entries(index)
        .into_iter()
        .filter_map(|e| {
            let name = e.url.rsplit('/').next()?.trim_end_matches(".xml").to_string();
            let number = name.strip_prefix("sitemap_articole_")?.parse().ok()?;
            Some((number, e.url))
        })
        .collect();
    files.sort_by_key(|f| f.0);
    files
}

/// Median of a sitemap's first dates, so a few edited articles do not skew the binary search.
pub fn representative_start(entries: &[SitemapEntry]) -> Option<i64> {
    let mut dates: Vec<i64> = entries.iter().take(15).filter_map(|e| e.date).collect();
    dates.sort();
    dates.get(dates.len() / 2).copied().filter(|_| !dates.is_empty())
}

/// Index of the sitemap whose range contains `day`: the last one starting before the day ends.
pub fn sitemap_index(day: CalendarDay, starts: &[i64]) -> Option<usize> {
    if starts.is_empty() {
        return None;
    }
    let end = day.next_start();
    let (mut low, mut high, mut answer) = (0i64, starts.len() as i64 - 1, None);
    while low <= high {
        let mid = (low + high) / 2;
        if starts[mid as usize] < end {
            answer = Some(mid as usize);
            low = mid + 1;
        } else {
            high = mid - 1;
        }
    }
    Some(answer.unwrap_or(0))
}

/// Known digests: number 2274 is "Ştirile zilei - 11 decembrie 2026". Weekdays without one add up to
/// more than a hundred over the years, so there is an anchor every few months.
const AGERPRES_ANCHORS: [(i64, (i32, u32, u32)); 19] = [
    (20, (2017, 11, 14)), (200, (2018, 8, 20)), (300, (2019, 1, 16)), (400, (2019, 6, 12)), (500, (2019, 11, 4)),
    (600, (2020, 4, 2)), (700, (2020, 8, 26)), (800, (2021, 1, 18)), (900, (2021, 6, 9)), (1000, (2021, 10, 28)),
    (1100, (2022, 3, 23)), (1200, (2022, 8, 17)), (1400, (2023, 6, 9)), (1600, (2024, 3, 28)), (1800, (2025, 1, 20)),
    (2000, (2025, 11, 5)), (2100, (2026, 4, 3)), (2200, (2026, 8, 27)), (2274, (2026, 12, 11)),
];

/// The oldest day of the section lists (page 4959 of "politic"): under it they hold stand-in dates
/// of 2001, and the digests of that autumn are plain text, with no links.
pub fn agerpres_first_day() -> CalendarDay {
    CalendarDay::new(2017, 12, 12).unwrap()
}

pub fn agerpres_digest_url(number: i64) -> String {
    format!("https://agerpres.ro/stirile-zilei/{number}")
}

/// Weekdays strictly after `from` up to and including `to` (negative when `to` is earlier).
pub fn weekdays_between(from: CalendarDay, to: CalendarDay) -> i64 {
    if from == to {
        return 0;
    }
    let forward = from < to;
    let (mut day, mut count, mut steps) = (from, 0i64, 0);
    while day != to && steps < 20_000 {
        day = day.adding(if forward { 1 } else { -1 });
        steps += 1;
        let counted = if forward { !day.is_weekend() } else { !day.adding(1).is_weekend() };
        if counted {
            count += 1;
        }
    }
    if forward {
        count
    } else {
        -count
    }
}

/// Estimated digest number for a weekday (holidays drift it; corrected from the digest title).
pub fn agerpres_estimate(day: CalendarDay) -> i64 {
    let anchors = AGERPRES_ANCHORS.iter().filter_map(|&(number, (y, m, d))| Some((number, CalendarDay::new(y, m, d)?)));
    let nearest = anchors.min_by_key(|(_, known)| known.days_until(day).abs());
    nearest.map_or(1, |(number, known)| (number + weekdays_between(known, day)).max(1))
}

static DIGEST_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"stirile zilei\s*[-–—:]?\s*(\d{1,2})\s+([a-z]+)\s+(\d{4})").unwrap());

/// The day a digest covers, from its title "Ştirile zilei - 5 decembrie 2023".
pub fn agerpres_digest_day(html: &str) -> Option<CalendarDay> {
    let head: String = html.chars().take(400_000).collect();
    let folded = crate::text::collapse_whitespace(&normalize(&head));
    let m = DIGEST_TITLE.captures(&folded)?;
    CalendarDay::new(m[3].parse().ok()?, month_number(&m[2])?, m[1].parse().ok()?)
}

static ANCHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<a\b[^>]*?href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap());

/// Article links of `day` in an Agerpres page (`/<section>/YYYY/MM/DD/<slug>--<id>`).
pub fn agerpres_articles(html: &str, day: CalendarDay) -> Vec<Article> {
    let date_path = format!("/{:04}/{:02}/{:02}/", day.year, day.month, day.day);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in ANCHOR.captures_iter(html) {
        let mut href = m[1].replace("&amp;", "&");
        if !href.contains(&date_path) {
            continue;
        }
        if href.starts_with('/') {
            href = format!("https://agerpres.ro{href}");
        }
        if Source::of_url(&href) != Some(Source::Agerpres) || !seen.insert(canonical(&href)) {
            continue;
        }
        let anchor = plain_text(&m[2]);
        let title = if anchor.chars().count() >= 15 && !normalize(&anchor).trim_start().starts_with("citeste") {
            anchor
        } else {
            title_from_slug(&href)
        };
        out.push(day_article(&href, title, None, day.noon(), Source::Agerpres));
    }
    out
}

pub(crate) fn day_article(url: &str, title: String, image: Option<String>, published: i64, source: Source) -> Article {
    let mut a = make_article(ArticleInput { url, title, summary: String::new(), image_url: image, published_at: published, source, raw_category: None, author: None });
    // The day is verified (sitemap entry filtered to it); the exact time comes from hydration.
    a.precision = Some(Precision::Day);
    a
}

/// Page N of a section listing (`/politic/300`): its own stories, the links under
/// `/<section>/YYYY/MM/DD/`. Bylines and times are only on the stories themselves.
pub fn agerpres_listing(html: &str, section: &str) -> Vec<Article> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<a\b[^>]*?href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap());
    // Today's stories stand above and beside every page, also past the last one.
    let main = html.split_once("zone-category_left_top").map_or(html, |(_, rest)| rest.split("zone-category_right_top").next().unwrap_or(rest));
    let mut seen = HashSet::new();
    LINK.captures_iter(main)
        .filter_map(|m| {
            let url = crate::text::resolve_url(&m[1], "https://agerpres.ro/")?;
            let parsed = url::Url::parse(&url).ok()?;
            let is_own = parsed.host_str().is_some_and(|h| h == "agerpres.ro" || h.ends_with(".agerpres.ro")) && parsed.path().starts_with(&format!("/{section}/"));
            let day = url_day(&url).filter(|_| is_own)?;
            if !seen.insert(canonical(&url)) {
                return None;
            }
            let anchor = plain_text(&m[2]);
            let title = if anchor.chars().count() >= 15 && !normalize(&anchor).starts_with("citeste") { anchor } else { title_from_slug(&url) };
            let mut a = day_article(&url, title, None, day.noon(), Source::Agerpres);
            a.precision = Some(Precision::Day);
            Some(a)
        })
        .collect()
}

/// Sitemaps also list sections, tags and static pages; keep article-looking URLs only.
pub fn is_article_url(url: &str, source: Source) -> bool {
    static NUM_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-\d{4,}/?$").unwrap());
    if source == Source::Protv {
        return crate::protv::is_story(url);
    }
    let Ok(parsed) = url::Url::parse(url) else { return false };
    let path = parsed.path();
    if path.len() <= 12 {
        return false;
    }
    match source {
        Source::Observator => path.ends_with(".html"),
        Source::Digi24 => NUM_TAIL.is_match(path) && !is_digi24_show(url),
        Source::Kanald => NUM_TAIL.is_match(path),
        Source::Protv | Source::Agerpres | Source::Hotnews | Source::Custom(_) | Source::Web(_) => true,
    }
}

/// Sitemap entries dated within `day` (Bucharest), as articles.
pub fn articles_from_entries(entries: &[SitemapEntry], day: CalendarDay, source: Source) -> Vec<Article> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|e| {
            let date = e.date?;
            if !day.contains(date) || !is_article_url(&e.url, source) || !seen.insert(canonical(&e.url)) {
                return None;
            }
            let title = e.title.clone().unwrap_or_else(|| title_from_slug(&e.url));
            let mut article = day_article(&e.url, title, e.image_url.clone(), date, source);
            article.precision = Some(e.precision(source));
            Some(article)
        })
        .collect()
}

static URL_DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/((?:19|20)\d{2})/(\d{2})/(\d{2})/").unwrap());

/// A `/YYYY/MM/DD/` segment in the URL path, if any.
pub fn url_day(url: &str) -> Option<CalendarDay> {
    let path = url::Url::parse(url).ok()?.path().to_string();
    let m = URL_DAY.captures(&path)?;
    CalendarDay::new(m[1].parse().ok()?, m[2].parse().ok()?, m[3].parse().ok()?)
}

/// Strict Bucharest-day filter: a URL date wins, otherwise the timestamp must fall in the day.
pub fn filter_to_day(articles: Vec<Article>, day: CalendarDay) -> Vec<Article> {
    articles
        .into_iter()
        .filter(|a| match url_day(&a.url) {
            _ if is_digi24_show(&a.url) => false,
            Some(d) => d == day,
            // An unknown date is only when the story was found, not when it was published.
            None => a.has_verified_date() && day.contains(a.published_at),
        })
        .collect()
}

/// How one outlet answered a date-archive request (shown as a subtle note, never an alert).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ArchiveStatus {
    /// Still being read.
    Loading,
    Found { count: usize },
    /// Some stories arrived, then the outlet ran out of time ("Reîncearcă" goes on).
    Partial { count: usize },
    /// "Oprește" was pressed while it was read: only "Reîncearcă" asks it again.
    Stopped { count: usize },
    Empty,
    /// Unreachable, out of time or unreadable.
    Failed,
    /// The site asks for its browser check; what it gave before that, and when it is asked again.
    Refused { reason: String, count: usize },
    /// The outlet has no public archive for this day.
    Unavailable { reason: String },
}

impl ArchiveStatus {
    /// Asking again may bring more.
    pub fn is_failure(&self) -> bool {
        matches!(self, ArchiveStatus::Failed | ArchiveStatus::Partial { .. } | ArchiveStatus::Stopped { .. } | ArchiveStatus::Refused { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_152_400_000;

    fn day(y: i32, m: u32, d: u32) -> CalendarDay {
        CalendarDay::new(y, m, d).unwrap()
    }

    const DIGI_SITEMAP: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:image="http://www.google.com/schemas/sitemap-image/1.1">
<url><loc>https://www.digi24.ro/stiri/actualitate/ciolacu-lockheed-martin-f16-2633479</loc>
  <xhtml:link rel="alternate" media="only screen and (max-width: 640px)" href="https://m.digi24.ro/x"/>
  <lastmod>2023-12-05T23:52:00+02:00</lastmod><changefreq>daily</changefreq>
  <image:image><image:loc>https://s.iw.ro/f16.jpg</image:loc><image:title><![CDATA[Ciolacu, în SUA: discuții cu Lockheed Martin despre F-16]]></image:title></image:image>
</url>
<url><loc>https://www.digi24.ro/stiri/externe/stire-de-pe-6-decembrie-2633600</loc><lastmod>2023-12-06T00:10:00+02:00</lastmod></url>
<url><loc>https://www.digi24.ro/stiri/economie/rujeola-epidemie-nationala-2633400</loc><lastmod>2023-12-05T00:00:00+02:00</lastmod>
  <image:image><image:loc>https://s.iw.ro/r.jpg</image:loc><image:caption>Ministerul S&#259;n&#259;t&#259;&#539;ii &amp; epidemia</image:caption></image:image></url>
<url><loc>https://www.digi24.ro/stiri/economie/stire-de-pe-4-decembrie-2633300</loc><lastmod>2023-12-04T23:59:59+02:00</lastmod></url>
<url><loc>https://www.digi24.ro/stiri/actualitate</loc><lastmod>2023-12-05T12:00:00+02:00</lastmod></url>
<url><loc>https://www.digi24.ro/stiri/actualitate/stire-in-utc-2633500</loc><lastmod>2023-12-05T21:30:00Z</lastmod></url>
</urlset>"#;

    #[test]
    fn sitemap_scanner_reads_entries_and_filters_the_exact_bucharest_day() {
        let entries = sitemap_entries(DIGI_SITEMAP.as_bytes());
        assert_eq!(entries.len(), 6);
        assert_eq!(entries[0].title.as_deref(), Some("Ciolacu, în SUA: discuții cu Lockheed Martin despre F-16"));
        assert_eq!(entries[0].image_url.as_deref(), Some("https://s.iw.ro/f16.jpg"));
        assert_eq!(entries[2].title.as_deref(), Some("Ministerul Sănătății & epidemia"));
        let articles = articles_from_entries(&entries, day(2023, 12, 5), Source::Digi24);
        let slugs: HashSet<String> = articles.iter().map(|a| crate::text::slug(&a.url)).collect();
        assert_eq!(
            slugs,
            HashSet::from(["ciolacu-lockheed-martin-f16-2633479", "rujeola-epidemie-nationala-2633400", "stire-in-utc-2633500"].map(String::from))
        );
        assert_eq!(articles.iter().find(|a| a.url.ends_with("2633500")).unwrap().title, "Stire in utc");
    }

    #[test]
    fn parts_of_digi24s_programmes_never_stand_in_a_day() {
        let d = day(2015, 5, 14);
        let (show, story) = ("https://www.digi24.ro/emisiuni/pasaport-diplomatic/pasaport-diplomatic-cu-invitati-122960", "https://www.digi24.ro/stiri/actualitate/un-pasaport-diplomatic-pierdut-122970");
        assert!(is_digi24_show(show) && is_digi24_show("https://www.digi24.ro/emisiuni-regionale/brasov/vocile-brasovului-393002"));
        assert!(!is_article_url(show, Source::Digi24) && is_article_url(story, Source::Digi24));
        let both = [show, story].map(|url| day_article(url, "Pașaport diplomatic".into(), None, d.noon(), Source::Digi24)).into();
        assert_eq!(filter_to_day(both, d).iter().map(|a| a.url.as_str()).collect::<Vec<_>>(), [story]);
        // Another outlet's section of that name is its own matter.
        assert!(!is_digi24_show("https://stirileprotv.ro/emisiuni/romania-te-iubesc/x.html"));
    }

    #[test]
    fn truncated_sitemap_still_yields_complete_entries() {
        let entries = sitemap_entries(&DIGI_SITEMAP.as_bytes()[..700]);
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|e| e.url.starts_with("https://www.digi24.ro/")));
    }

    #[test]
    fn slug_titles_for_sitemaps_without_titles() {
        assert_eq!(title_from_slug("https://stirileprotv.ro/stiri/actualitate/tragedie-la-iasi-vatman.html"), "Tragedie la iasi vatman");
        assert_eq!(title_from_slug("https://observatornews.ro/extern/roman-mort-madrid-369795.html"), "Roman mort madrid");
        assert_eq!(title_from_slug("https://agerpres.ro/2026/12/11/busoi---noul-ministru--1621439"), "Busoi noul ministru");
    }

    #[test]
    fn hotnews_window_brackets_the_bucharest_day() {
        let url = wordpress_day_url("https://hotnews.ro", day(2023, 12, 5), 2, 50);
        assert!(url.starts_with("https://hotnews.ro/wp-json/wp/v2/posts?"));
        assert!(url.contains("after=2023-12-04T21:00:00"));
        assert!(url.contains("before=2023-12-06T03:00:00"));
        assert!(url.contains("per_page=50") && url.contains("page=2") && url.contains("orderby=date") && url.contains("date_gmt"));
    }

    #[test]
    fn monthly_yearly_and_digest_urls() {
        let d = day(2023, 12, 5);
        assert_eq!(digi24_sitemap_url(d), "https://www.digi24.ro/sitemaps/sitemap-articles-2023-12.xml");
        assert_eq!(protv_sitemap_url(d), "https://stirileprotv.ro/sitemap/2023.12.xml");
        assert_eq!(kanald_sitemap_urls(d, NOW), vec!["https://cdn.knd.ro/media/sitemaps/kanald.ro/sitemap_2023.xml.gz"]);
        assert_eq!(kanald_sitemap_urls(day(2026, 12, 12), NOW)[0], KANALD_NEWS_SITEMAP);
        assert!(!kanald_sitemap_urls(day(2026, 3, 2), NOW).contains(&KANALD_NEWS_SITEMAP.to_string()));
        assert_eq!(agerpres_digest_url(2274), "https://agerpres.ro/stirile-zilei/2274");
    }

    #[test]
    fn agerpres_digest_numbers_follow_weekdays() {
        assert_eq!(agerpres_estimate(day(2026, 12, 10)), 2273);
        assert_eq!(agerpres_estimate(day(2026, 12, 7)), 2270);
        assert_eq!(agerpres_estimate(day(2026, 12, 4)), 2269);
        // Holidays without a digest never add up to more than a few.
        assert_eq!([(2025, 11, 5), (2020, 4, 2), (2018, 8, 20)].map(|(y, m, d)| agerpres_estimate(day(y, m, d))), [2000, 600, 200]);
        assert_eq!(agerpres_estimate(day(2020, 4, 3)), 601);
        assert_eq!(weekdays_between(day(2026, 12, 4), day(2026, 12, 7)), 1);
        assert_eq!(weekdays_between(day(2026, 12, 7), day(2026, 12, 4)), -1);
    }

    #[test]
    fn agerpres_digest_day_and_links() {
        let html = r#"<html><head><title>Ştirile zilei - 5 decembrie 2023 | AGERPRES</title></head><body>
<h1>Ştirile zilei - 5 decembrie 2023</h1>
<a href="https://agerpres.ro/politic/2023/12/05/ciolacu-in-sua-joint-venture-pentru-mentenanta-f-16--1211001">Citeşte ştirea</a>
<a href="/2023/12/05/ministerul-sanatatii-declara-epidemie-de-rujeola--1211002">Ministerul Sănătății declară epidemie de rujeolă</a>
<a href="https://agerpres.ro/sport/2023/12/06/fotbal-meci-de-miercuri--1211100">Fotbal: meci de miercuri seara</a>
<a href="https://agerpres.ro/politic/2023/12/05/ciolacu-in-sua-joint-venture-pentru-mentenanta-f-16--1211001">duplicate</a>
</body></html>"#;
        let d = day(2023, 12, 5);
        assert_eq!(agerpres_digest_day(html), Some(d));
        let articles = agerpres_articles(html, d);
        assert_eq!(articles.len(), 2);
        assert_eq!(articles[0].title, "Ciolacu in sua joint venture pentru mentenanta f 16");
        assert_eq!(articles[1].title, "Ministerul Sănătății declară epidemie de rujeolă");
        assert!(articles[1].url.starts_with("https://agerpres.ro/2023/12/05/"));
        assert!(articles.iter().all(|a| d.contains(a.published_at) && a.source == Source::Agerpres));
    }

    #[test]
    fn observator_numbered_sitemaps_and_binary_search() {
        let index = r#"<sitemapindex><sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_25.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_categories.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_1.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_3.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_2.xml</loc></sitemap></sitemapindex>"#;
        let files = observator_article_sitemaps(index.as_bytes());
        assert_eq!(files.iter().map(|f| f.0).collect::<Vec<_>>(), vec![1, 2, 3, 25]);
        let d = |s: &str| parse_romanian_date(s).unwrap().0;
        let starts = [d("2020-01-01T00:00:00+02:00"), d("2020-06-11T13:00:00+03:00"), d("2023-11-28T08:00:00+02:00"), d("2023-12-12T09:00:00+02:00")];
        assert_eq!(sitemap_index(day(2023, 12, 5), &starts), Some(2));
        assert_eq!(sitemap_index(day(2026, 12, 12), &starts), Some(3));
        assert_eq!(sitemap_index(day(2020, 3, 1), &starts), Some(0));
        let probe = r#"<url><loc>https://observatornews.ro/social/a-368771.html</loc><lastmod>2020-06-11T14:43:50+03:00</lastmod></url>
<url><loc>https://observatornews.ro/social/b-368772.html</loc><lastmod>2021-08-04T10:00:00+03:00</lastmod></url>
<url><loc>https://observatornews.ro/social/c-368773.html</loc><lastmod>2020-06-11T14:46:38+03:00</lastmod></url>"#;
        let start = representative_start(&sitemap_entries(probe.as_bytes())).unwrap();
        assert_eq!(CalendarDay::containing(start), day(2020, 6, 11));
    }

    #[test]
    fn kanald_gzip_sitemap_with_strict_day_boundaries() {
        let gz = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sitemap_kanald_2023.xml.gz")).unwrap();
        let xml = gunzip(&gz, 50 << 20).unwrap();
        let entries = sitemap_entries(&xml);
        assert_eq!(entries.len(), 45);
        let titles: Vec<String> = articles_from_entries(&entries, day(2023, 12, 5), Source::Kanald).into_iter().map(|a| a.title).collect();
        assert_eq!(titles, ["Stire dupa miezul noptii", "Bugetul pe 2024 adoptat de guvern", "Ultima stire a zilei"]);
        assert!(gunzip(&gz, 1000).is_none(), "output cap enforced");
        assert!(gunzip(&gz[..gz.len() / 2], 50 << 20).is_none(), "truncated input refused");
        assert!(gunzip(b"not gzip at all, plain xml", 1 << 20).is_none());
        let stored = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gzip_stored.gz")).unwrap();
        assert_eq!(gunzip(&stored, 1 << 20).unwrap(), b"<urlset>stored block</urlset>");
    }

    #[test]
    fn strict_day_filter_uses_url_dates_then_timestamps() {
        let d = day(2023, 12, 5);
        let mk = |url: &str, at: i64| day_article(url, "Titlu suficient de lung".into(), None, at, Source::Hotnews);
        let inside = mk("https://hotnews.ro/a-1", d.start() + 60_000);
        let late_utc = mk("https://hotnews.ro/b-2", 1_701_813_000_000);
        let next_day = mk("https://hotnews.ro/c-3", d.next_start());
        let url_other = mk("https://agerpres.ro/x/2023/12/06/stire--1", d.start() + 3_600_000);
        let url_this = mk("https://agerpres.ro/x/2023/12/05/stire--2", d.start() - 3_600_000);
        let kept: Vec<String> = filter_to_day(vec![inside.clone(), late_utc.clone(), next_day, url_other, url_this.clone()], d).into_iter().map(|a| a.id).collect();
        assert_eq!(kept, vec![inside.id, late_utc.id, url_this.id]);
        assert_eq!(url_day("https://hotnews.ro/buget-2023-12345"), None);
    }

    #[test]
    fn hotnews_day_json_is_filtered_to_the_day() {
        let json = r#"[{"date":"2023-12-05T23:54:00","date_gmt":"2023-12-05T21:54:00","link":"https://hotnews.ro/oms-taxe-alcool-29528",
  "title":{"rendered":"OMS recomandă creșterea taxelor pe alcool"},"excerpt":{"rendered":"<p>Rezumat</p>"},
  "parsely":{"meta":{"author":[{"name":"Ionuț Baiaș"}]}}},
 {"date":"2023-12-06T00:30:00","date_gmt":"2023-12-05T22:30:00","link":"https://hotnews.ro/stire-de-miercuri-29600","title":{"rendered":"Știre publicată miercuri după miezul nopții"}},
 {"date":"2023-12-04T23:30:00","date_gmt":"2023-12-04T21:30:00","link":"https://hotnews.ro/stire-de-luni-29400","title":{"rendered":"Știre publicată luni seara târziu în noapte"}}]"#;
        let kept = filter_to_day(crate::parse::wordpress_articles(json, Source::Hotnews, NOW), day(2023, 12, 5));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].author.as_deref(), Some("Ionuț Baiaș"));
    }
}
