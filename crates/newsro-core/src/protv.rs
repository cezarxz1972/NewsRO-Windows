//! The all-time archive of Știrile ProTV (stirileprotv.ro), checked live in December 2026, and the
//! sitemap volumes it shares with the other outlets.
//!
//! - **Author pages** `/autor/<nume-prenume>/?page=N`: 48 stories per page, newest first, exact
//!   times, back to November 2020 (older stories are signed only by the desk). Past the last page
//!   the site answers 404.
//! - **Topic pages** `/stiri-despre/<subiect>/?page=N`: same layout, back to 2008; the site's
//!   20,000 topics are in `/sitemap-tags.xml`. Reporters often have one from before their author
//!   page starts.
//! - **Sections** `/stiri/<secțiune>/?page=N`: every story of a section, 48 a page, back to 2008.
//! - **Monthly sitemaps** `/sitemap/YYYY.MM.xml`, January 2017 to today: address and time only.
//!   Words are matched in the address, which is the headline without diacritics.
//! - **Author list** `/sitemap-authors.xml`: finds "Saghin" → `sabrina-saghin`.
//! - **"Arhiva video"** `/video/arhiva/?page=N`: every clip since 2008, headline and picture only.
//! - `/cautare/…` is off limits to programs in the site's robots.txt, so it is not used.
//!
//! Its sister site in the Republic of Moldova (protv.md and everything under it) is another
//! newsroom and never part of this archive; see [`is_foreign`].

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::archive::{is_article_url, protv_sitemap_url, SitemapEntry};
use crate::dates::CalendarDay;
use crate::model::{Article, Precision, Source};
use crate::parse::{make_article, ArticleInput};
use crate::period::Period;
use crate::text::{canonical, normalize, plain_text, title_from_slug};

pub const HOME: &str = "https://stirileprotv.ro";
pub const AUTHOR_LIST: &str = "https://stirileprotv.ro/sitemap-authors.xml";
/// The site's 20,000 topics.
pub const TOPIC_LIST: &str = "https://stirileprotv.ro/sitemap-tags.xml";
const FIRST_SITEMAP_YEAR: i32 = 2017;

/// Oldest monthly sitemap.
pub fn first_sitemap_day() -> CalendarDay {
    day(FIRST_SITEMAP_YEAR, 1, 1)
}

fn day(year: i32, month: u32, day: u32) -> CalendarDay {
    CalendarDay::new(year, month, day).expect("a real day")
}

// ---------- Only stirileprotv.ro ----------

/// protv.md or any address under it, also when written as `stirileprotv.ro.protv.md`.
pub fn is_foreign_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "protv.md" || host.ends_with(".protv.md")
}

/// The address belongs to protv.md, directly or carried inside a redirect or share link
/// (`https://stirileprotv.ro/redirect?url=https%3A%2F%2Fprotv.md%2F…`).
pub fn is_foreign(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else { return false };
    if parsed.host_str().is_some_and(is_foreign_host) {
        return true;
    }
    let is_foreign_target = |value: &str| url::Url::parse(value).ok().and_then(|u| u.host_str().map(is_foreign_host)).unwrap_or(false);
    url.contains("protv.md") && parsed.query_pairs().any(|(_, value)| is_foreign_target(&value))
}

// ---------- Addresses ----------

fn paged(url: String, page: u32) -> String {
    if page > 1 { format!("{url}?page={page}") } else { url }
}

pub fn author_url(slug: &str, page: u32) -> String {
    paged(format!("{HOME}/autor/{slug}/"), page)
}

pub fn topic_url(slug: &str, page: u32) -> String {
    paged(format!("{HOME}/stiri-despre/{slug}/"), page)
}

/// `/stiri/politic/?page=N`: every story of a section, 48 a page, exact times, back to 2008.
pub fn section_url(section: &str, page: u32) -> String {
    paged(format!("{HOME}/stiri/{section}/"), page)
}

/// "Arhiva video": every clip the site ever published, 23 a page, newest first, back to 2008. Its
/// period filter is ignored by the server and it has no search, so pages are read and their
/// headlines matched.
pub fn video_archive_url(page: u32) -> String {
    paged(format!("{HOME}/video/arhiva/"), page)
}

fn slugs_under(folder: &str, entries: &[SitemapEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| !is_foreign(&e.url))
        .filter_map(|e| {
            let parsed = url::Url::parse(&e.url).ok()?;
            let parts: Vec<&str> = parsed.path().split('/').filter(|p| !p.is_empty()).collect();
            matches!(parts[..], [f, _] if f == folder).then(|| parts[1].to_string())
        })
        .collect()
}

/// Slugs of `/autor/<slug>/` addresses in the author list.
pub fn author_slugs(entries: &[SitemapEntry]) -> Vec<String> {
    slugs_under("autor", entries)
}

/// Slugs of `/stiri-despre/<slug>/` addresses in the topic list.
pub fn topic_slugs(entries: &[SitemapEntry]) -> Vec<String> {
    slugs_under("stiri-despre", entries)
}

// ---------- Topics ----------

/// Topics that answer a search, best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topics {
    /// Topics that carry every word, whatever the order ("basescu" → `traian-basescu`).
    pub whole: Vec<String>,
    /// false when the site lists no topic with every word, and `whole` is only a guess.
    pub is_listed: bool,
    /// Topics made only of some of the words ("accident brasov" → `accident`, `brasov`): their
    /// stories still have to carry all of them in the headline.
    pub partial: Vec<String>,
}

pub fn topics(known: &[String], words: &[String]) -> Topics {
    if words.is_empty() {
        return Topics { is_listed: true, ..Default::default() };
    }
    let (mut whole, mut partial) = (Vec::new(), Vec::new());
    for slug in known {
        let parts: Vec<&str> = slug.split('-').filter(|p| !p.is_empty()).collect();
        if words.iter().all(|w| parts.iter().any(|p| p == w || (w.chars().count() >= 5 && p.starts_with(w.as_str())))) {
            whole.push((slug, parts.len()));
        } else if parts.iter().all(|p| p.chars().count() >= 3 && words.iter().any(|w| w == p)) {
            partial.push((slug, parts.len()));
        }
    }
    let typed = words.join("-");
    whole.sort_by_key(|(slug, parts)| (**slug != typed, *parts, *slug));
    partial.sort_by_key(|(slug, parts)| (std::cmp::Reverse(*parts), *slug));
    let first = |list: Vec<(&String, usize)>, count: usize| list.into_iter().take(count).map(|(slug, _)| slug.clone()).collect();
    Topics { is_listed: !whole.is_empty(), whole: first(whole, 3), partial: first(partial, 2) }
}

// ---------- Where a day is in the long listings ----------

/// The sections that hold most of the stories from before the sitemaps, with their length in
/// December 2026.
pub const SECTIONS: [(&str, u32); 3] = [("actualitate", 3050), ("international", 2805), ("politic", 653)];
/// Every section, for reading a whole month from before the sitemaps.
pub const ALL_SECTIONS: [(&str, u32); 6] = [SECTIONS[0], SECTIONS[1], SECTIONS[2], ("social", 664), ("financiar", 494), ("sport", 206)];

fn measured_day() -> i64 {
    day(2026, 12, 24).start()
}

/// About where an instant is in a section, so that finding it takes a few pages, not ten. Measured
/// on "actualitate": December 2014 is on page 2400 of 3050, summer 2008 on the last one.
pub fn section_page(at: i64, pages: u32, now: i64) -> u32 {
    let (measured, middle, first) = (measured_day() as f64, day(2014, 12, 9).start() as f64, day(2008, 7, 1).start() as f64);
    let (at, now, pages) = (at as f64, now as f64, f64::from(pages));
    let share = if at >= middle { 0.787 * (measured - at) / (measured - middle) } else { 0.787 + 0.213 * (middle - at) / (middle - first) };
    // New stories push every page further back.
    let new_pages = pages * 0.787 * (now - measured) / (measured - middle);
    ((pages * share.clamp(0.0, 1.0) + new_pages.max(0.0)) as u32).max(1)
}

/// The same for the video archive: 2017 begins about page 7020, and every earlier year takes 754.
pub fn video_archive_page(at: i64, now: i64) -> u32 {
    let turn = first_sitemap_day().start();
    let pace = 7020.0 / (measured_day() - turn) as f64;
    let recent = pace * (now - at.max(turn)) as f64;
    let earlier = 754.0 * (turn - at).max(0) as f64 / (365.25 * 86_400_000.0);
    ((recent + earlier) as u32).max(1)
}

// ---------- Clips ----------

/// `https://stirileprotv.ro/video/play/<slug>/`
pub fn is_video_page(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.path().starts_with("/video/play/") && u.host_str().is_some_and(is_own_host)) && !is_foreign(url)
}

/// stirileprotv.ro itself or a site under it.
pub fn is_own_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "stirileprotv.ro" || host.ends_with(".stirileprotv.ro")
}

/// Clip pages print "Video - " before the headline.
pub fn headline<'a>(title: &'a str, url: &str) -> &'a str {
    title.strip_prefix("Video - ").filter(|_| is_video_page(url)).unwrap_or(title)
}

/// The cards of an "Arhiva video" page. They print no date; the picture's address holds the day it
/// was uploaded (`/img/2018/05/28/…`), trusted to the day until the clip's page is read.
pub fn video_archive_articles(html: &str, now: i64) -> Vec<Article> {
    static CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<div class="video-card">(.*?)</h3>"#).unwrap());
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"href="(https://stirileprotv\.ro/video/play/[^"]+)""#).unwrap());
    static PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<img\s[^>]*?src="([^"]+)""#).unwrap());
    CARD.captures_iter(html)
        .filter_map(|card| {
            let card = card.get(1)?.as_str();
            let url = LINK.captures(card)?[1].to_string();
            let title = plain_text(&card[card.rfind("<h3>")? + 4..]);
            // "20fazebeta050908": raw footage, not a story.
            if !is_video_page(&url) || title.chars().count() < 15 || !title.contains(' ') {
                return None;
            }
            let picture = PICTURE.captures(card).map(|m| m[1].replace("&amp;", "&"));
            let day = picture.as_deref().and_then(upload_day);
            let mut a = make_article(ArticleInput {
                url: &url,
                author: crate::signoff::journalist(&title),
                title,
                summary: String::new(),
                image_url: picture,
                published_at: day.map_or(now, |d| d.noon().min(now)),
                source: Source::Protv,
                raw_category: None,
            });
            a.precision = Some(if day.is_some() { Precision::Day } else { Precision::Unknown });
            a.has_video = Some(true);
            Some(a)
        })
        .collect()
}

/// The day in a picture's address: `/img/2018/05/28/…`.
pub fn upload_day(picture: &str) -> Option<CalendarDay> {
    static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/img/(\d{4})/(\d{2})/(\d{2})/").unwrap());
    let m = DAY.captures(picture)?;
    CalendarDay::new(m[1].parse().ok()?, m[2].parse().ok()?, m[3].parse().ok()?)
}

/// The monthly sitemaps that overlap a period, newest first.
pub fn sitemap_volumes(period: Period, now: i64) -> Vec<Volume> {
    let (today, first) = (CalendarDay::containing(now), first_sitemap_day());
    let newest = period.last_day().map_or(today, |d| d.min(today));
    let oldest = period.first_day().map_or(first, |d| d.max(first));
    let mut out = Vec::new();
    let mut month = CalendarDay { day: 1, ..newest };
    while month.last_of_month() >= oldest {
        out.push(Volume { urls: vec![protv_sitemap_url(month)], first: month, last: month.last_of_month() });
        month = CalendarDay { day: 1, ..month.adding(-1) };
    }
    out
}

// ---------- Volumes ----------

/// One stretch of time covered by an outlet's sitemap file (or a few files read together).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub urls: Vec<String>,
    pub first: CalendarDay,
    pub last: CalendarDay,
}

impl Volume {
    /// When the stretch ended, None while it is still being written.
    pub fn closed_since(&self, now: i64) -> Option<i64> {
        Some(self.last.next_start()).filter(|end| *end <= now)
    }

    /// Finds stories by the words of their address or headline: every word starts some word.
    pub fn matches(entry: &SitemapEntry, words: &[String]) -> bool {
        let found_in = |text: &str| {
            let parts: Vec<&str> = text.split(|c: char| c == '-' || c == '_' || c.is_whitespace()).collect();
            words.iter().all(|w| parts.iter().any(|p| p.starts_with(w.as_str())))
        };
        words.is_empty() || found_in(&crate::text::slug(&entry.url)) || entry.title.as_deref().is_some_and(|t| found_in(&normalize(t)))
    }

    /// `lastmod` is the publication time for most stories and the time of a later edit for some.
    /// Within the volume's own days it is trusted to the day (the page gives the exact time);
    /// outside them the date is unknown, never guessed.
    pub fn articles(&self, entries: &[SitemapEntry], source: Source) -> Vec<Article> {
        let mut seen = HashSet::new();
        entries
            .iter()
            .filter(|e| is_article_url(&e.url, source) && !is_foreign(&e.url) && seen.insert(canonical(&e.url)))
            .map(|e| {
                let known = e.date.filter(|d| (self.first..=self.last).contains(&CalendarDay::containing(*d)));
                let mut a = make_article(ArticleInput {
                    url: &e.url,
                    title: e.title.clone().unwrap_or_else(|| title_from_slug(&e.url)),
                    summary: String::new(),
                    image_url: e.image_url.clone(),
                    published_at: known.unwrap_or_else(|| self.last.start()),
                    source,
                    raw_category: None,
                    author: None,
                });
                a.precision = Some(if known.is_some() { Precision::Day } else { Precision::Unknown });
                a
            })
            .collect()
    }
}
