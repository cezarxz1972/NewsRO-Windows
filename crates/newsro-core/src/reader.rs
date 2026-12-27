//! Reads an outlet's archive one step at a time, along the routes of [`crate::plan`]. A step never
//! invents anything: stories outside the period are left out, stories whose date the listing does
//! not print stay unknown (their own page decides), and a page that did not load is a failure that
//! can be asked for again, never "no results".

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::StreamExt;
use serde_json::Value;

use crate::archive::{self, SitemapEntry};
use crate::author::best_author;
use crate::dates::CalendarDay;
use crate::feed::{feed_articles, parse_feed};
use crate::id_range;
use crate::model::{Article, Source};
use crate::net::{Http, NetError, MAX_TEXT, NOTICEABLE_WAIT};
use crate::parse::{article_from_listing, search_listing_items, wordpress_articles};
use crate::period::{Period, EARLIEST_YEAR};
use crate::plan::{self, encode, ArchiveRoute, Cursor, Endpoint, Format, Kind, Listing, Lookups, Plan, Position, Query};
use crate::protv::{self, Volume};
use crate::resolver::{self, ListingPager};
use crate::search::{matches, terms, MatchMode, Sort};
use crate::seeker::{seek, Probe};
use crate::observator_authors;
use crate::sitemap_cache::{SitemapCache, Stored, Validators};

/// Shown next to an outlet that did not answer in time or asked us to slow down.
pub const NO_ANSWER: &str = "Sursa nu a răspuns (timp depășit sau limită de cereri)";
/// Most requests one step may spend on addresses that turn out not to exist.
const MAX_ROUTES_PER_STEP: usize = 4;
const MAX_SITEMAP: usize = 40 << 20;
/// A listing page read a moment ago is still the same page.
const PAGE_FRESH: Duration = Duration::from_secs(3 * 60);
/// How long the routes of a search nobody continued are kept: what had to be looked up for them
/// (an author page, the month being written) may be different later.
const PLAN_FRESH: Duration = Duration::from_secs(20 * 60);
const VOLUMES_FRESH: Duration = Duration::from_secs(3 * 3600);

// ---------- Requests ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Status(u16),
    BrowserCheck,
    NoAnswer,
}

impl From<NetError> for Refusal {
    fn from(e: NetError) -> Refusal {
        match e {
            NetError::Status(code) => Refusal::Status(code),
            NetError::BrowserCheck => Refusal::BrowserCheck,
            NetError::Paused => Refusal::Status(429),
            NetError::TooLarge | NetError::Request(_) => Refusal::NoAnswer,
        }
    }
}

type Answer<'a, T> = BoxFuture<'a, Result<T, Refusal>>;

/// The requests an archive needs (tests answer them without a network).
pub trait Fetch: Send + Sync {
    fn page<'a>(&'a self, url: &'a str) -> Answer<'a, Vec<u8>>;
    /// The first `max` bytes (by default of the whole answer).
    fn prefix<'a>(&'a self, url: &'a str, max: usize) -> Answer<'a, Vec<u8>> {
        Box::pin(async move {
            let mut data = self.page(url).await?;
            data.truncate(max);
            Ok(data)
        })
    }
    /// None: the copy at hand is still good (by default it never is).
    fn if_changed<'a>(&'a self, url: &'a str, _known: &'a Validators) -> Answer<'a, Option<(Vec<u8>, Validators)>> {
        Box::pin(async move { Ok(Some((self.page(url).await?, Validators::default()))) })
    }
    /// Why this site is not asked at all for now, and until when; None when it is.
    fn refusal(&self, _url: &str) -> Option<String> {
        None
    }
    /// About how long before a request for this address may start.
    fn expected_wait(&self, _url: &str) -> Duration {
        Duration::ZERO
    }

    /// How many pages of this site may be asked for before it needs a rest.
    fn room(&self, _url: &str) -> usize {
        usize::MAX
    }
}

/// Pages of an archive leave spaced out (see [`Http::wait_paced`]); the wait does not count
/// against the time a page has to answer.
pub struct Paced {
    pub http: Http,
    pub budget: Duration,
    /// Pages of a site's allowance this reader leaves to others (see [`crate::gate::COURTESY`]).
    pub spare: usize,
    /// Pages it may ask for at once before they follow each other at the site's pace.
    pub burst: i64,
}

/// How long a page waits before it is asked for once more after "too many requests", a server out
/// of breath or a dropped connection.
const SECOND_TRY: Duration = Duration::from_secs(3);

impl Paced {
    /// Asks within `limit`, and once more when the first refusal looks like a passing one. A site
    /// that names a longer pause than [`SECOND_TRY`] is not asked again here.
    async fn ask<T, W>(&self, url: &str, limit: Duration, work: impl Fn() -> W) -> Result<T, Refusal>
    where
        W: std::future::Future<Output = Result<T, NetError>>,
    {
        let mut is_first = true;
        loop {
            self.http.wait_paced(url, self.spare, self.burst).await;
            let answer = tokio::time::timeout(limit, work()).await;
            let error = match answer {
                Ok(Ok(found)) => return Ok(found),
                Ok(Err(e)) => e,
                Err(_) => return Err(Refusal::NoAnswer),
            };
            let named = self.http.breaker().remaining(url, crate::dates::now_ms()).unwrap_or_default();
            if !is_first || named > SECOND_TRY || !(error.is_passing() || matches!(error, NetError::Status(429))) {
                return Err(error.into());
            }
            is_first = false;
            tokio::time::sleep(SECOND_TRY).await;
        }
    }
}

impl Fetch for Paced {
    fn page<'a>(&'a self, url: &'a str) -> Answer<'a, Vec<u8>> {
        Box::pin(self.ask(url, self.budget, move || self.http.get_bytes(url, false, &[], MAX_TEXT)))
    }

    fn prefix<'a>(&'a self, url: &'a str, max: usize) -> Answer<'a, Vec<u8>> {
        Box::pin(self.ask(url, self.budget, move || self.http.get_prefix(url, max)))
    }

    fn if_changed<'a>(&'a self, url: &'a str, known: &'a Validators) -> Answer<'a, Option<(Vec<u8>, Validators)>> {
        Box::pin(self.ask(url, Duration::from_secs(31), move || self.http.get_if_changed(url, known, MAX_SITEMAP)))
    }

    fn refusal(&self, url: &str) -> Option<String> {
        self.http.gate().refusal(url, crate::dates::now_ms())
    }

    fn expected_wait(&self, url: &str) -> Duration {
        self.http.gate().pause(url, self.spare, crate::dates::now_ms())
    }

    fn room(&self, url: &str) -> usize {
        self.http.gate().room(url, self.spare, crate::dates::now_ms())
    }
}

// ---------- Steps ----------

/// Where one outlet stands in a search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Loading,
    HasMore,
    /// The outlet ran out of results.
    Complete,
    /// Never dropped silently ("Reîncearcă").
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Step {
    /// New stories, None when the outlet could not be read (`state` says why).
    pub articles: Option<Vec<Article>>,
    pub cursor: Cursor,
    pub state: State,
    /// What was read ("pagina 4", "arhiva 2021–2022"), for the progress line.
    pub note: Option<String>,
    /// false when nothing was left to read at this depth.
    pub did_read: bool,
}

/// One listing page as read.
#[derive(Clone)]
pub(crate) struct Loaded {
    pub articles: Vec<Article>,
    pub has_more: bool,
    pub last_page: Option<u32>,
    endpoint: usize,
    /// Known dates of all its stories, in the order of the page (newest first).
    dates: Vec<i64>,
}

impl Loaded {
    /// Listings now and then pin or re-date one story, so the extreme of the last three counts.
    pub fn oldest(&self) -> Option<i64> {
        self.dates.iter().rev().take(3).max().copied()
    }
}

enum Outcome {
    Page(Loaded),
    /// No such listing, or past its last page.
    Missing,
    Failed(String),
}

#[derive(Default)]
struct Reading {
    articles: Vec<Article>,
    note: Option<String>,
    was_missing: bool,
}

type PlanKey = (Source, Vec<String>, MatchMode, Period, bool, BTreeSet<String>, bool);

pub struct ArchiveReader {
    fetch: Arc<dyn Fetch>,
    sitemaps: Arc<SitemapCache>,
    plans: Mutex<Vec<(PlanKey, Instant, Arc<Plan>)>>,
    /// Pages the seeker looked at are often the ones read next.
    recent: Mutex<Vec<(String, Instant, Loaded)>>,
    observator: tokio::sync::Mutex<Option<(Instant, Arc<Vec<Volume>>)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn in_period(a: &Article, period: Period) -> bool {
    period.is_all() || !a.has_verified_date() || period.contains(a.published_at)
}

impl ArchiveReader {
    pub fn new(fetch: Arc<dyn Fetch>, sitemap_folder: Option<PathBuf>) -> ArchiveReader {
        ArchiveReader {
            fetch,
            sitemaps: Arc::new(SitemapCache::new(sitemap_folder)),
            plans: Mutex::default(),
            recent: Mutex::default(),
            observator: tokio::sync::Mutex::new(None),
        }
    }

    /// Reads the next page of the outlet's archive for this search. `signed`: stories of the
    /// outlet known to be by the journalist searched for.
    pub async fn step(&self, source: Source, query: &Query, start: &Cursor, deep: bool, signed: &[String], now: i64) -> Step {
        let mut cursor = start.clone();
        if !plan::has_archive(source) {
            return Step { articles: Some(Vec::new()), cursor, state: State::Complete, note: None, did_read: true };
        }
        let failed = |cursor: Cursor, reason: String| Step { articles: None, cursor, state: State::Failed(reason), note: None, did_read: true };
        let plan = match self.plan(source, query, signed, now).await {
            Ok(plan) => plan,
            Err(refusal) => return failed(cursor, self.reason(refusal, source)),
        };
        if cursor.positions.len() < plan.routes.len() {
            cursor.positions.resize(plan.routes.len(), Position::default());
        }
        let state = |cursor: &Cursor| if cursor.next(&plan, true).is_some() { State::HasMore } else { State::Complete };
        let mut did_read = false;
        for _ in 0..MAX_ROUTES_PER_STEP {
            let Some(index) = cursor.next(&plan, deep).map(|next| self.ready(next, &cursor, &plan, deep)) else { break };
            did_read = true;
            match self.read(&plan.routes[index], source, query.period, &mut cursor.positions[index], now).await {
                Err(reason) => return failed(cursor, reason),
                Ok(reading) => {
                    cursor.positions[index].found += reading.articles.len();
                    cursor.positions[index].reads += 1;
                    // An address that does not exist is no result of its own: the next one is tried.
                    if reading.was_missing {
                        continue;
                    }
                    return Step { articles: Some(reading.articles), state: state(&cursor), cursor, note: reading.note, did_read };
                }
            }
        }
        Step { articles: Some(Vec::new()), state: state(&cursor), cursor, note: None, did_read }
    }

    /// While the site must be left alone for a while, a route that asks nothing of its pages (the
    /// sitemaps, mostly on disk already) goes first, so the wait is not spent looking at nothing.
    fn ready(&self, next: usize, cursor: &Cursor, plan: &Plan, deep: bool) -> usize {
        let Kind::Listing(listing) = &plan.routes[next].kind else { return next };
        let waits = (listing.endpoints)(1).first().is_some_and(|e| self.fetch.expected_wait(&e.url) > NOTICEABLE_WAIT);
        let is_ready = |i: &usize| !cursor.positions[*i].is_done && (deep || !plan.routes[*i].is_deep) && matches!(plan.routes[*i].kind, Kind::Sitemaps { .. });
        if waits { (0..plan.routes.len()).find(is_ready).unwrap_or(next) } else { next }
    }

    /// A site that wants a person to pass a check is left alone, and says until when.
    fn reason(&self, refusal: Refusal, source: Source) -> String {
        match refusal {
            Refusal::BrowserCheck => self.fetch.refusal(source.home()).unwrap_or_else(|| NetError::BrowserCheck.to_string()),
            _ => NO_ANSWER.to_string(),
        }
    }

    async fn read(&self, route: &ArchiveRoute, source: Source, period: Period, position: &mut Position, now: i64) -> Result<Reading, String> {
        match &route.kind {
            Kind::Listing(listing) => self.read_listing(listing, route, source, period, position, now).await,
            Kind::Sitemaps { volumes, per_page } => self.read_sitemaps(volumes, *per_page, route, source, period, position, now).await,
            Kind::ObservatorSitemaps => {
                let volumes = self.observator_archive(now).await?;
                let wanted: Vec<Volume> = volumes.iter().filter(|v| period.overlaps(v.first, v.last)).cloned().collect();
                self.read_sitemaps(&wanted, 2, route, source, period, position, now).await
            }
        }
    }

    // ---------- Listings ----------

    async fn read_listing(&self, listing: &Listing, route: &ArchiveRoute, source: Source, period: Period, position: &mut Position, now: i64) -> Result<Reading, String> {
        // Where the period starts, when the first pages are all newer.
        if let Some(end) = route.before.or(period.end().filter(|_| period.is_past(now))).filter(|_| !position.is_seeked) {
            let fixed = position.endpoint;
            if !(listing.endpoints)(1).get(fixed.unwrap_or(0)).is_some_and(|e| e.is_date_filtered) {
                let days = CalendarDay::containing(end).days_until(CalendarDay::containing(now));
                let estimate = listing.estimate.as_ref().map(|page_of| page_of(end, now)).or(listing.pages_per_day.map(|pace| 1 + (days as f64 * pace) as u32));
                let found = seek(end, estimate, |page| async move {
                    match self.load(page, listing, route, source, fixed, now).await {
                        Outcome::Missing => Probe::BeyondEnd,
                        Outcome::Failed(_) => Probe::Failed,
                        Outcome::Page(loaded) => match loaded.oldest() {
                            Some(oldest) => Probe::Span { oldest, last_page: loaded.last_page },
                            None if page == 1 => Probe::Failed,
                            None => Probe::BeyondEnd,
                        },
                    }
                })
                .await;
                position.is_seeked = true;
                position.page = position.page.max(found.page);
                if !found.reaches_period {
                    position.is_done = true;
                    position.is_missing = !found.exists;
                    return Ok(Reading::default());
                }
            }
        }
        let first = position.page;
        let mut articles = Vec::new();
        for _ in 0..listing.pages_per_step {
            if position.is_done {
                break;
            }
            let page = position.page;
            match self.load(page, listing, route, source, position.endpoint, now).await {
                // What the earlier pages of this step gave is kept; this one is asked for again.
                Outcome::Failed(reason) => {
                    if page == first {
                        return Err(reason);
                    }
                    break;
                }
                Outcome::Missing => {
                    position.is_done = true;
                    position.is_missing = page == 1;
                    if page == 1 {
                        return Ok(Reading { was_missing: true, ..Default::default() });
                    }
                }
                Outcome::Page(loaded) => {
                    position.endpoint = Some(loaded.endpoint);
                    position.page = page + 1;
                    // Everything from here on is older than the period.
                    let is_past_period = period.start().zip(loaded.oldest()).is_some_and(|(start, newest_left)| newest_left < start);
                    position.is_done = !loaded.has_more || is_past_period;
                    articles.extend(loaded.articles.into_iter().filter(|a| in_period(a, period)));
                }
            }
        }
        let last = position.page.saturating_sub(1).max(first);
        let pages = if last > first { format!("{first}–{last}") } else { last.to_string() };
        Ok(Reading { articles, note: Some(format!("{} {pages}", route.label)), was_missing: false })
    }

    /// One page of a listing: the first of its addresses that answers.
    async fn load(&self, page: u32, listing: &Listing, route: &ArchiveRoute, source: Source, fixed: Option<usize>, now: i64) -> Outcome {
        let endpoints = (listing.endpoints)(page);
        // Later pages keep to the address that gave the first one: another route counts its pages
        // differently, and stories would be skipped.
        let order: Vec<usize> = fixed.map_or_else(|| (0..endpoints.len()).collect(), |i| vec![i]);
        let mut failure: Option<Refusal> = None;
        let mut is_missing = false;
        for &index in &order {
            let Some(endpoint) = endpoints.get(index) else { continue };
            if let Some((.., known)) = lock(&self.recent).iter().find(|(url, read, _)| *url == endpoint.url && read.elapsed() < PAGE_FRESH) {
                return Outcome::Page(known.clone());
            }
            if let Some(pause) = route.pause.filter(|_| page > 1) {
                tokio::time::sleep(pause).await;
            }
            match self.fetch.page(&endpoint.url).await {
                Ok(data) => {
                    let (l, e, r) = (listing.clone(), endpoint.clone(), route.clone());
                    let parsed = tokio::task::spawn_blocking(move || parse(&data, page, &l, &e, &r, source, now)).await.ok().flatten();
                    // The outlet answered with some other page: it has no such listing.
                    let Some(mut loaded) = parsed else {
                        is_missing = true;
                        continue;
                    };
                    loaded.endpoint = index;
                    // A route that answers but finds nothing leaves the word to the next one.
                    if loaded.articles.is_empty() && page == 1 && Some(&index) != order.last() {
                        is_missing = true;
                        continue;
                    }
                    if !endpoint.is_date_filtered && !loaded.dates.is_empty() {
                        let mut recent = lock(&self.recent);
                        recent.retain(|(url, ..)| *url != endpoint.url);
                        recent.push((endpoint.url.clone(), Instant::now(), loaded.clone()));
                        if recent.len() > 6 {
                            recent.remove(0);
                        }
                    }
                    return Outcome::Page(loaded);
                }
                // Past the last page (404; WordPress says 400), or no such topic or author.
                Err(Refusal::Status(404 | 410)) if page > 1 || !listing.is_search => is_missing = true,
                Err(Refusal::Status(400)) if page > 1 => is_missing = true,
                Err(refusal) => {
                    failure = Some(if refusal == Refusal::BrowserCheck { refusal } else { failure.unwrap_or(refusal) });
                }
            }
        }
        match failure {
            None if is_missing => Outcome::Missing,
            failure => Outcome::Failed(self.reason(failure.unwrap_or(Refusal::NoAnswer), source)),
        }
    }

    // ---------- Sitemaps ----------

    /// A sitemap's stories: from the copy on disk while it is good, else asked for again. A copy
    /// that is too old still beats no answer.
    pub async fn sitemap(&self, url: &str, closed_since: Option<i64>, now: i64) -> Result<Vec<SitemapEntry>, Refusal> {
        let mut entries = self.listed(url, closed_since, now).await?;
        if !id_range::lists_last_edits(url) {
            return Ok(entries);
        }
        tokio::task::spawn_blocking(move || {
            id_range::settle_last_edits(&mut entries);
            entries
        })
        .await
        .map_err(|_| Refusal::NoAnswer)
    }

    async fn listed(&self, url: &str, closed_since: Option<i64>, now: i64) -> Result<Vec<SitemapEntry>, Refusal> {
        let (cache, address) = (self.sitemaps.clone(), url.to_string());
        let known = tokio::task::spawn_blocking(move || cache.read(&address)).await.ok().flatten();
        if let Some(copy) = known.as_ref().filter(|k| k.is_fresh(closed_since, now)) {
            return Ok(copy.entries.clone());
        }
        let validators = known.as_ref().map(|k| k.validators.clone()).unwrap_or_default();
        let answer = self.fetch.if_changed(url, &validators).await;
        let (cache, address) = (self.sitemaps.clone(), url.to_string());
        let fresh = match (answer, known) {
            (Err(refusal), None) => return Err(refusal),
            (Err(_), Some(copy)) => return Ok(copy.entries),
            (Ok(None), Some(copy)) => Stored { read_at: now, ..copy },
            (Ok(None), None) => return Err(Refusal::NoAnswer),
            (Ok(Some((data, validators))), known) => {
                let entries = tokio::task::spawn_blocking(move || {
                    let data = if archive::is_gzip(&data) { archive::gunzip(&data, 80 << 20)? } else { data };
                    Some(archive::sitemap_entries(&data)).filter(|e| !e.is_empty())
                });
                match (entries.await.ok().flatten(), known) {
                    (Some(entries), _) => Stored { validators, read_at: now, entries },
                    (None, Some(copy)) => return Ok(copy.entries),
                    (None, None) => return Err(Refusal::NoAnswer),
                }
            }
        };
        tokio::task::spawn_blocking(move || {
            cache.write(&address, &fresh);
            fresh.entries
        })
        .await
        .map_err(|_| Refusal::NoAnswer)
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_sitemaps(&self, volumes: &[Volume], per_page: usize, route: &ArchiveRoute, source: Source, period: Period, position: &mut Position, now: i64) -> Result<Reading, String> {
        let from = (position.page as usize - 1) * per_page;
        let is_second_pass = from >= volumes.len();
        let batch: Vec<usize> = if is_second_pass { position.missed.iter().copied().take(per_page).collect() } else { (from..(from + per_page).min(volumes.len())).collect() };
        let (Some(newest), Some(oldest)) = (batch.first().map(|i| volumes[*i].last), batch.last().map(|i| volumes[*i].first)) else {
            position.is_done = true;
            return Ok(Reading { was_missing: true, ..Default::default() });
        };
        let jobs: Vec<(usize, Volume, String)> = batch.iter().flat_map(|&i| volumes[i].urls.iter().map(move |u| (i, volumes[i].clone(), u.clone()))).collect();
        let results: Vec<(usize, Result<Vec<Article>, Refusal>)> = futures::stream::iter(jobs.into_iter().map(|(index, volume, url)| {
            let words = route.words.clone();
            async move {
                let found = async {
                    let mut entries = self.sitemap(&url, volume.closed_since(now), now).await?;
                    tokio::task::spawn_blocking(move || {
                        entries.retain(|e| Volume::matches(e, &words));
                        volume.articles(&entries, source)
                    })
                    .await
                    .map_err(|_| Refusal::NoAnswer)
                };
                (index, found.await)
            }
        }))
        .buffered(4)
        .collect()
        .await;
        let failed: Vec<usize> = batch.iter().copied().filter(|i| results.iter().any(|(r, answer)| r == i && answer.is_err())).collect();
        if results.iter().all(|(_, answer)| answer.is_err()) {
            return Err(self.reason(results.into_iter().find_map(|(_, answer)| answer.err()).unwrap_or(Refusal::NoAnswer), source));
        }
        // A file that did not answer is a hole in the results: it is read again at the end, and
        // the outlet is not "read to the end" before that.
        position.missed.retain(|i| !batch.contains(i));
        position.missed.extend(failed);
        position.page += u32::from(!is_second_pass);
        position.is_done = (position.page as usize - 1) * per_page >= volumes.len() && position.missed.is_empty();
        let articles = results.into_iter().filter_map(|(_, answer)| answer.ok()).flatten().filter(|a| in_period(a, period)).collect();
        Ok(Reading { articles, note: Some(format!("arhiva {}", span(oldest, newest))), was_missing: false })
    }

    /// Observator's files hold 10,000 stories each in the order of their ids. What each covers is
    /// read from its first few entries (16 KB), a few times a day at most.
    async fn observator_archive(&self, now: i64) -> Result<Arc<Vec<Volume>>, String> {
        let mut known = self.observator.lock().await;
        if let Some((_, volumes)) = known.as_ref().filter(|k| k.0.elapsed() < VOLUMES_FRESH) {
            return Ok(volumes.clone());
        }
        let index = self.fetch.page(archive::OBSERVATOR_INDEX).await.map_err(|refusal| self.reason(refusal, Source::Observator))?;
        let files = archive::observator_article_sitemaps(&index);
        let starts: Vec<Option<i64>> = futures::stream::iter(files.clone().into_iter().map(|(_, url)| async move {
            let head = self.fetch.prefix(&url, 16_384).await.ok()?;
            archive::representative_start(&archive::sitemap_entries(&head))
        }))
        .buffered(3)
        .collect()
        .await;
        if starts.iter().all(Option::is_none) {
            return Err(NO_ANSWER.into());
        }
        let mut volumes = Vec::new();
        let mut last = CalendarDay::containing(now);
        for (i, (_, url)) in files.iter().enumerate().rev() {
            // The first file gathers everything from before 2020 under later edit dates.
            let first = if i == 0 { CalendarDay::new(EARLIEST_YEAR, 1, 1) } else { starts[i].map(CalendarDay::containing) };
            if let Some(first) = first.filter(|f| *f <= last) {
                volumes.push(Volume { urls: vec![url.clone()], first, last });
                last = first;
            }
        }
        let volumes = Arc::new(volumes);
        *known = Some((Instant::now(), volumes.clone()));
        Ok(volumes)
    }

    // ---------- Plans and lookups ----------

    async fn plan(&self, source: Source, query: &Query, signed: &[String], now: i64) -> Result<Arc<Plan>, Refusal> {
        let key: PlanKey = (source, terms(&query.text), query.mode, query.period, query.sort == Sort::Relevance, query.subsites.clone(), query.is_browsing);
        // The routes must stay the same while a search goes on: a cursor counts them.
        if let Some((_, read, plan)) = lock(&self.plans).iter_mut().find(|(k, read, _)| *k == key && read.elapsed() < PLAN_FRESH) {
            *read = Instant::now();
            return Ok(plan.clone());
        }
        let is_author = query.mode == MatchMode::Author;
        let lookups = if !query.is_browsing && (is_author || source == Source::Protv) { self.look_up(source, query.text.trim(), is_author, signed, now).await? } else { Lookups::default() };
        let plan = Arc::new(plan::plan(source, query, &lookups, now));
        let mut plans = lock(&self.plans);
        plans.retain(|(k, ..)| *k != key);
        plans.push((key, Instant::now(), plan.clone()));
        if plans.len() > 40 {
            plans.drain(..10);
        }
        Ok(plan)
    }

    async fn look_up(&self, source: Source, name: &str, is_author: bool, signed: &[String], now: i64) -> Result<Lookups, Refusal> {
        let mut lookups = Lookups::default();
        let e = encode(name);
        match source {
            Source::Hotnews => {
                let json = self.fetch.page(&format!("https://hotnews.ro/wp-json/wp/v2/posts?search={e}&per_page=30&_fields=id,autori,parsely")).await?;
                lookups.hotnews_author = hotnews_term(&json, name);
            }
            Source::Protv => {
                // The topic list changes little: read once a month. Without it the words typed are
                // tried as they are.
                if let Ok(list) = self.sitemap(protv::TOPIC_LIST, Some(protv::first_sitemap_day().start()), now).await {
                    let words = terms(name);
                    let mut topics = protv::topics(&protv::topic_slugs(&list), &words);
                    // Not every topic is on the list.
                    let typed = words.join("-");
                    if !topics.whole.contains(&typed) {
                        topics.whole.insert(0, typed);
                    }
                    lookups.topics = Some(topics);
                }
                if !is_author {
                    return Ok(lookups);
                }
                // Finds people by surname alone; full names work without it, so a failure is no
                // obstacle.
                let entries = self.sitemap(protv::AUTHOR_LIST, None, now).await.unwrap_or_default();
                lookups.known_slugs = resolver::known_slugs(&protv::author_slugs(&entries), name);
            }
            // The address ends in a number: from the known ones, or for somebody newer from one of
            // their stories.
            Source::Observator => {
                lookups.observator_pages = observator_authors::pages(name);
                let stories = if lookups.observator_pages.is_empty() { signed } else { &[] };
                for story in stories.iter().take(2) {
                    let Ok(page) = self.fetch.page(story).await else { continue };
                    lookups.observator_pages.extend(resolver::observator_author_page(&String::from_utf8_lossy(&page), name));
                    if !lookups.observator_pages.is_empty() {
                        break;
                    }
                }
            }
            // Many sites close their author list: the author's feed is used then.
            Source::Custom(_) => {
                let url = format!("{}/wp-json/wp/v2/users?search={e}&per_page=20&_fields=id,name,slug", source.home().trim_end_matches('/'));
                if let Ok(json) = self.fetch.page(&url).await {
                    let users: Vec<Value> = serde_json::from_slice(&json).unwrap_or_default();
                    lookups.wordpress_author = users.iter().find(|u| resolver::matches(u["name"].as_str(), name)).and_then(|u| u["id"].as_i64());
                }
            }
            _ => {}
        }
        Ok(lookups)
    }
}

/// The `autori` term of the first post signed by the journalist alone.
fn hotnews_term(json: &[u8], name: &str) -> Option<i64> {
    let posts: Vec<Value> = serde_json::from_slice(json).ok()?;
    posts.iter().find_map(|post| {
        let names = |key: &str| {
            let v = &post["parsely"]["meta"][key];
            let one = |v: &Value| v.as_str().or_else(|| v["name"].as_str()).map(str::to_string);
            v.as_array().map(|list| list.iter().filter_map(one).collect::<Vec<_>>().join(", ")).or_else(|| one(v))
        };
        let author = best_author([names("author").as_deref(), names("creator").as_deref()]);
        let [term] = post["autori"].as_array()?.as_slice() else { return None };
        resolver::matches(author.as_deref(), name).then(|| term.as_i64()).flatten()
    })
}

/// "sep – dec 2021", "2023", "2021–2022".
pub(crate) fn span(first: CalendarDay, last: CalendarDay) -> String {
    match (first, last) {
        _ if first.year != last.year => format!("{}–{}", first.year, last.year),
        _ if (first.month, last.month) == (1, 12) => first.year.to_string(),
        _ if first.month == last.month => format!("{} {}", first.short_month(), first.year),
        _ => format!("{} – {} {}", first.short_month(), last.short_month(), first.year),
    }
}

/// None when the answer is not the listing asked for.
pub(crate) fn parse(data: &[u8], page: u32, listing: &Listing, endpoint: &Endpoint, route: &ArchiveRoute, source: Source, now: i64) -> Option<Loaded> {
    let text = String::from_utf8_lossy(data);
    let (mut last_page, mut has_more) = (None, None);
    let mut credited = None;
    let mut articles = match endpoint.format {
        Format::Json => wordpress_articles(&text, source, now),
        Format::Rss => parse_feed(&text).map(|f| feed_articles(&f, source, now)).unwrap_or_default(),
        Format::Html => {
            if let Some((parameter, path)) = &listing.pager {
                let pager = ListingPager::read(&text, parameter, path);
                // Observator sends an unknown topic to its homepage.
                if pager.canonical.as_deref().and_then(|c| url::Url::parse(c).ok()).is_some_and(|c| c.path().len() <= 1) {
                    return None;
                }
                if let Some(last) = pager.last {
                    (last_page, has_more) = (Some(last.max(page)), Some(page < last));
                } else if source == Source::Protv {
                    // This layout always links its other pages: no links, no other page.
                    has_more = Some(false);
                }
            }
            if let Some(name) = &route.author {
                let heading = resolver::heading(&text, name);
                if listing.checks_heading && heading.is_none() {
                    return None;
                }
                credited = Some(heading.unwrap_or_else(|| resolver::typed_name(name)));
            }
            match listing.agerpres_section {
                Some(section) => archive::agerpres_listing(&text, section),
                None if listing.is_video_archive => protv::video_archive_articles(&text, now),
                None => {
                    let own: Vec<Article> = search_listing_items(&text, source).iter().map(|i| article_from_listing(i, source, now)).collect();
                    if own.is_empty() {
                        // The outlet changed its page: read every story link on it instead. Such a
                        // page also holds other lists, so nothing on it is credited to the
                        // journalist and only stories with the subject's words are kept.
                        credited = None;
                        let mut found = crate::generic::articles(&text, source, now);
                        found.retain(|a| listing.subject.is_empty() || matches(a, &listing.subject, MatchMode::All));
                        found
                    } else {
                        own
                    }
                }
            }
        }
    };
    let on_page = articles.len();
    let dates = articles.iter().filter(|a| a.has_verified_date()).map(|a| a.published_at).collect();
    articles.retain(|a| !protv::is_foreign(&a.url));
    if !route.words.is_empty() {
        let words = route.words.join(" ");
        articles.retain(|a| matches(a, &words, MatchMode::All));
    }
    if endpoint.format != Format::Html {
        credited = route.author.as_deref().map(resolver::typed_name);
    }
    if let Some(name) = credited {
        resolver::attribute(&mut articles, &name);
    }
    if route.tagged_person.is_some() {
        articles.iter_mut().for_each(|a| a.tagged_person.clone_from(&route.tagged_person));
    }
    let full_page = if endpoint.format == Format::Rss { 8 } else { listing.full_page };
    Some(Loaded { articles, has_more: has_more.unwrap_or(on_page >= full_page), last_page, endpoint: 0, dates })
}
