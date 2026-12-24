//! The all-time archive of Știrile ProTV (stirileprotv.ro), checked live in December 2026, and the
//! sitemap volumes it shares with the other outlets.
//!
//! - **Author pages** `/autor/<nume-prenume>/?page=N`: 48 stories per page, newest first, exact
//!   times, back to November 2020. Past the last page the site answers 404.
//! - **Topic pages** `/stiri-despre/<subiect>/?page=N`: same layout, back to 2014.
//! - **Monthly sitemaps** `/sitemap/YYYY.MM.xml`, January 2017 to today: address and time only.
//!   Words are matched in the address, which is the headline without diacritics.
//! - **Author list** `/sitemap-authors.xml`: finds "Saghin" → `sabrina-saghin`.
//! - `/cautare/…` is off limits to programs in the site's robots.txt, so it is not used.
//!
//! Its sister site in the Republic of Moldova (protv.md and everything under it) is another
//! newsroom and never part of this archive; see [`is_foreign`].

use std::collections::HashSet;

use crate::archive::{is_article_url, protv_sitemap_url, SitemapEntry};
use crate::dates::CalendarDay;
use crate::model::{Article, Precision, Source};
use crate::parse::{make_article, ArticleInput};
use crate::period::Period;
use crate::text::{canonical, normalize, title_from_slug};

pub const HOME: &str = "https://stirileprotv.ro";
pub const AUTHOR_LIST: &str = "https://stirileprotv.ro/sitemap-authors.xml";
const FIRST_SITEMAP_YEAR: i32 = 2017;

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

/// Slugs of `/autor/<slug>/` addresses in the author list.
pub fn author_slugs(entries: &[SitemapEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| !is_foreign(&e.url))
        .filter_map(|e| {
            let parsed = url::Url::parse(&e.url).ok()?;
            let parts: Vec<&str> = parsed.path().split('/').filter(|p| !p.is_empty()).collect();
            matches!(parts[..], ["autor", _]).then(|| parts[1].to_string())
        })
        .collect()
}

/// The monthly sitemaps that overlap a period, newest first.
pub fn sitemap_volumes(period: Period, now: i64) -> Vec<Volume> {
    let (today, first) = (CalendarDay::containing(now), CalendarDay::new(FIRST_SITEMAP_YEAR, 1, 1).unwrap());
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
