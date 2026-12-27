//! The last way to a story of Știrile ProTV: addresses the Wayback Machine saved around a day that
//! the site's own lists do not show.
//!
//! The archive says when it *saved* a page, which is not when the page was *published*, and most of
//! what it saves on a day is older. So every address is opened, on stirileprotv.ro first, and kept
//! only when the page itself is dated in the period asked for. When the site no longer has it (404,
//! 410, or an answer that is some other page), the saved copy is read the same way and the story is
//! marked as recovered (`Article::archived_copy_url`). Nothing is ever dated by its copy.
//!
//! The number of pages opened is small and fixed: this completes a day, it does not crawl the site.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};

use futures::StreamExt;
use regex::Regex;

use crate::author::normalize_author;
use crate::dates::CalendarDay;
use crate::extract::extract_page_meta;
use crate::model::{Article, Precision, Source};
use crate::parse::{article_from_listing, listing_date, ListingItem};
use crate::protv;
use crate::reader::{Fetch, Refusal};
use crate::resolver::canonical_link;
use crate::subsites;
use crate::text::{canonical, plain_text};
use crate::wayback_list::{self, Capture};

/// Days after a story appeared within which the archive usually saved it.
const WINDOW: i64 = 4;
const CONCURRENT: usize = 4;
/// After a refusal the archive is left alone this long.
const PAUSE_MS: i64 = 30 * 60_000;
const DAY_MS: i64 = 24 * 3_600_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Saved addresses that no list had shown.
    pub candidates: usize,
    pub checked: usize,
    /// Stories of the period still on the site.
    pub live: usize,
    /// Stories of the period only the archive still has.
    pub copies: usize,
    /// The archive's list could be read.
    pub is_answered: bool,
}

impl Report {
    pub fn add(&mut self, other: Report) {
        self.candidates += other.candidates;
        self.checked += other.checked;
        self.live += other.live;
        self.copies += other.copies;
        self.is_answered |= other.is_answered;
    }
}

pub struct Recovery {
    /// Reads stirileprotv.ro, at the pace the caller keeps.
    pages: Arc<dyn Fetch>,
    /// Reads web.archive.org.
    wayback: Arc<dyn Fetch>,
    paused_until: Mutex<i64>,
}

impl Recovery {
    pub fn new(pages: Arc<dyn Fetch>, wayback: Arc<dyn Fetch>) -> Recovery {
        Recovery { pages, wayback, paused_until: Mutex::new(0) }
    }

    /// `known`: which of these ids are already on the list, or have a date known to be another.
    /// `limit`: most pages opened.
    pub async fn recover(&self, first: CalendarDay, last: CalendarDay, known: impl Fn(&[String]) -> HashSet<String>, limit: usize, now: i64, mut on_story: impl FnMut(Article)) -> Report {
        let mut report = Report::default();
        let paused = || self.paused_until.lock().unwrap_or_else(|e| e.into_inner());
        if limit == 0 || now < *paused() {
            return report;
        }
        let list = wayback_list::day_url("stirileprotv.ro", first, first.days_until(last) + WINDOW);
        let captures = match self.wayback.page(&list).await {
            Ok(data) => tokio::task::spawn_blocking(move || wayback_list::parse(&data, protv::is_story)).await.ok().flatten(),
            Err(_) => None,
        };
        let Some(page) = captures else {
            *paused() = now + PAUSE_MS;
            return report;
        };
        report.is_answered = true;
        let ids: Vec<String> = page.captures.iter().map(|c| canonical(&c.url)).collect();
        let skipped = known(&ids);
        let mut candidates: Vec<Capture> = page.captures.into_iter().zip(&ids).filter(|(_, id)| !skipped.contains(*id)).map(|(c, _)| c).collect();
        candidates.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
        report.candidates = candidates.len();
        let open = |capture| look(&*self.pages, Some(&*self.wayback), capture, first, last, now);
        let mut looks = futures::stream::iter(candidates.into_iter().take(limit).map(open)).buffer_unordered(CONCURRENT);
        while let Some(look) = looks.next().await {
            report.checked += 1;
            if let Look::Story(story) = look {
                if story.archived_copy_url.is_none() {
                    report.live += 1;
                } else {
                    report.copies += 1;
                }
                on_story(*story);
            }
        }
        report
    }

    /// Where the archive's copies are read; None while it is left alone.
    pub fn wayback(&self, now: i64) -> Option<&dyn Fetch> {
        (now >= *self.paused_until.lock().unwrap_or_else(|e| e.into_inner())).then_some(&*self.wayback)
    }
}

/// What an address turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum Look {
    Story(Box<Article>),
    /// The page is there, but says no date of the period.
    Undated,
    /// The site has no such page, and no copy of it could be read.
    Gone,
    /// Unreachable is not gone: nothing is claimed about it.
    Unanswered,
}

/// An address the site's month file names and its list does not (see `ProTvArchive::settle`).
/// `edited` is the time the file gives, never before the story appeared.
pub async fn look_at(pages: &dyn Fetch, wayback: Option<&dyn Fetch>, url: &str, edited: i64, now: i64) -> Look {
    let capture = Capture { url: url.to_string(), original: url.to_string(), timestamp: wayback_list::timestamp(edited), saved_at: edited };
    look(pages, wayback, capture, protv::first_day(), CalendarDay::containing(now), now).await
}

/// The site's page first; the saved copy only when the site has none.
async fn look(pages: &dyn Fetch, wayback: Option<&dyn Fetch>, capture: Capture, first: CalendarDay, last: CalendarDay, now: i64) -> Look {
    match pages.page(&capture.url).await {
        Ok(data) => {
            let html = String::from_utf8_lossy(&data).into_owned();
            if !is_elsewhere(&html) {
                // The site may file it under another address by now; the lists use that one.
                let url = canonical_link(&html).filter(|u| protv::is_story(u)).unwrap_or_else(|| capture.url.clone());
                return read(html, url, capture, first, last, now, false).await.map_or(Look::Undated, |a| Look::Story(Box::new(a)));
            }
        }
        // Gone from the site.
        Err(Refusal::Status(404 | 410)) => {}
        Err(_) => return Look::Unanswered,
    }
    let Some(wayback) = wayback else { return Look::Gone };
    let Ok(data) = wayback.page(&capture.copy_url()).await else { return Look::Gone };
    let (html, url) = (String::from_utf8_lossy(&data).into_owned(), capture.url.clone());
    read(html, url, capture, first, last, now, true).await.map_or(Look::Gone, |a| Look::Story(Box::new(a)))
}

async fn read(html: String, url: String, capture: Capture, first: CalendarDay, last: CalendarDay, now: i64, is_copy: bool) -> Option<Article> {
    tokio::task::spawn_blocking(move || article(&html, &url, &capture, first, last, now, is_copy)).await.ok().flatten()
}

/// The answer is the homepage or a section the site sent the request to instead of a story.
pub fn is_elsewhere(html: &str) -> bool {
    let Some(address) = canonical_link(html).filter(|a| subsites::is_allowed(a)) else { return false };
    let is_page = url::Url::parse(&address).is_ok_and(|u| u.path().ends_with(".html"));
    !is_page && !protv::is_video_page(&address)
}

pub fn article(html: &str, url: &str, capture: &Capture, first: CalendarDay, last: CalendarDay, now: i64, is_copy: bool) -> Option<Article> {
    let facts = extract_page_meta(html, url);
    let headline = facts.title.clone().or_else(|| heading(html));
    let (at, precision) = facts.published.or_else(|| printed_date(html, headline.as_deref().unwrap_or_default()).and_then(|d| protv::settled(d, url)))?;
    // A date after the copy was made cannot be the story's.
    if !(first..=last).contains(&CalendarDay::containing(at)) || at > capture.saved_at + DAY_MS {
        return None;
    }
    let title = headline.filter(|t| t.chars().count() >= 8)?;
    let item = ListingItem {
        url: url.to_string(),
        title,
        summary: facts.summary.unwrap_or_default(),
        image_url: facts.image,
        author: facts.author.as_deref().and_then(normalize_author),
        published: Some((at, precision.max(Precision::Day))),
        has_video: Some(facts.has_video),
    };
    let mut story = article_from_listing(&item, Source::Protv, now);
    story.video_duration = facts.video_duration;
    story.archived_copy_url = is_copy.then(|| capture.copy_url());
    Some(story)
}

static H1: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<h1\b[^>]*>(.*?)</h1>").unwrap());

/// The date an old page prints beside its headline ("Luni, 14 Mai 2012 19:32"), for copies made
/// before the site said it in its metadata.
fn printed_date(html: &str, title: &str) -> Option<(i64, Precision)> {
    let start = H1.find(html)?.start();
    let edge = |mut at: usize| {
        while !html.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let (before, after) = (edge(start.saturating_sub(1500)), edge((start + 5000).min(html.len())));
    // After the headline first: what stands above it may be today's date in the page header.
    listing_date(&html[start..after], title).or_else(|| listing_date(&html[before..start], title))
}

fn heading(html: &str) -> Option<String> {
    H1.captures(html).map(|m| plain_text(&m[1]))
}
