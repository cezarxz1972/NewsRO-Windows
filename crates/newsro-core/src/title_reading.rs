//! Gathering the headlines: which lists are read, in which order, and how far each got.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::archive::{self, SitemapEntry};
use crate::dates::{now_ms, CalendarDay};
use crate::id_range;
use crate::model::{Precision, Source};
use crate::period::{Period, EARLIEST_YEAR};
use crate::plan::{self, ArchiveRoute, Endpoint, Format, Kind, Listing};
use crate::protv::{self, Volume};
use crate::protv_list;
use crate::reader::{parse, span, Loaded, Refusal};
use crate::seeker::{seek, Probe};
use crate::sitemap_cache::Validators;
use crate::text::slug;
use crate::titles::{Story, TitleArchive, SOURCES};
use crate::wayback_list;

/// Lists that still grow are read again after a day.
const REREAD_MS: i64 = 24 * 3_600_000;
pub(crate) const FINISHED: &str = "gata";
/// Agerpres has no list of its older stories, only sections of 15 a page: a year back.
const AGERPRES_REACH_MS: i64 = 365 * 24 * 3_600_000;
/// A site that refused or did not answer is left alone this long.
const REFUSED_PAUSE: Duration = Duration::from_secs(1800);
/// What may not be read now is looked at again in a few minutes; a whole archive only needs the
/// newest lists, once in a while.
const NEXT_LOOK: Duration = Duration::from_secs(300);
const NEXT_ROUND: Duration = Duration::from_secs(3600);
/// How soon a search of the person's is looked at again, to go on once it ended.
const NEXT_TURN: Duration = Duration::from_secs(30);
/// A site that asks for a longer pause than this (Știrile ProTV, most of the time) is come back to,
/// and the lists of the others are read meanwhile.
const PATIENCE: Duration = Duration::from_secs(5);
const MAX_UNPACKED: usize = 80 << 20;

pub(crate) enum JobKind {
    /// Sitemap files read together.
    Sitemaps(Volume),
    /// The outlet's numbered files, named by an index.
    Observator,
    /// Pages of a section or of a REST list: from where `before` is (looked up once, near the
    /// listing's own estimate), else from the first, back to `until` or the last.
    Listing { listing: Listing, before: Option<i64>, until: Option<i64> },
    /// What the Wayback Machine saved in one year.
    Wayback(i32),
}

/// One list to read to its end.
pub(crate) struct Job {
    pub key: String,
    pub source: Source,
    pub label: String,
    pub kind: JobKind,
    /// Thousands of pages: read only on the charger. The rest is a few minutes for all outlets.
    pub is_long: bool,
    /// When the list stopped growing, None while it still does.
    pub closed: Option<i64>,
    /// Pause after each request, beside the site's own pace.
    pub pause: Duration,
}

impl Job {
    /// The site a job asks, for leaving it alone after a refusal.
    fn site(&self) -> String {
        if matches!(self.kind, JobKind::Wayback(_)) { "web.archive.org".into() } else { self.source.id().to_string() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Finished,
    Stopped,
    Refused,
    /// The site wants no more pages for now; the list goes on from there at its next turn.
    Waiting,
}

/// Whether a quick (false) or a long (true) list may be read right now.
pub type MayRead = dyn Fn(bool) -> bool + Send + Sync;

fn day(year: i32, month: u32, day: u32) -> CalendarDay {
    CalendarDay::new(year, month, day).expect("a real day")
}

fn sitemap_jobs(source: Source, volumes: Vec<Volume>, pause: Duration, now: i64) -> Vec<Job> {
    let job = |volume: Volume| Job {
        key: format!("sitemap-{}-{}-{}", source.id(), volume.first.year, volume.first.month),
        source,
        label: span(volume.first, volume.last),
        closed: volume.closed_since(now),
        kind: JobKind::Sitemaps(volume),
        is_long: false,
        pause,
    };
    volumes.into_iter().map(job).collect()
}

fn wayback_jobs(source: Source, now: i64) -> impl Iterator<Item = Job> {
    (EARLIEST_YEAR..=CalendarDay::containing(now).year.max(EARLIEST_YEAR)).map(move |year| Job {
        key: format!("wayback-{}-{year}", source.id()),
        source,
        label: format!("Wayback Machine {year}"),
        kind: JobKind::Wayback(year),
        is_long: true,
        closed: Some(day(year, 12, 31).next_start()).filter(|end| *end <= now),
        pause: Duration::from_secs(4),
    })
}

/// Everything there is to read: Știrile ProTV whole, then the quick lists of the other outlets,
/// then their long ones.
pub(crate) fn jobs(now: i64) -> Vec<Job> {
    let long = |key: String, source: Source, label: String, listing: Listing, before: Option<i64>, until: Option<i64>, closed: Option<i64>| Job {
        key,
        source,
        label,
        kind: JobKind::Listing { listing, before, until },
        is_long: true,
        closed,
        pause: Duration::ZERO,
    };

    // Știrile ProTV: a file per month since 2017, before that the list of everything, back to 2008.
    let mut out = sitemap_jobs(Source::Protv, protv::sitemap_volumes(Period::All, now), Duration::ZERO, now);
    let turn = protv::first_sitemap_day().start();
    let everything = Listing { estimate: Some(Arc::new(protv_list::estimate)), ..plan::listing(plan::html(protv_list::url), Some(("page", protv_list::PATH)), 40) };
    out.push(long("lista-protv".into(), Source::Protv, "Ultimele știri".into(), everything, Some(turn), None, Some(turn)));
    out.extend(wayback_jobs(Source::Protv, now));

    out.extend(sitemap_jobs(Source::Digi24, protv::months(archive::digi24_first_day(), Period::All, now, archive::digi24_sitemap_url), Duration::ZERO, now));
    out.push(Job {
        key: "sitemap-observator".into(),
        source: Source::Observator,
        label: "arhiva".into(),
        kind: JobKind::Observator,
        is_long: false,
        closed: None,
        pause: Duration::ZERO,
    });
    // robots.txt asks for ten seconds between requests.
    out.extend(sitemap_jobs(Source::Kanald, plan::kanald_volumes(Period::All, now), Duration::from_secs(10), now));

    for month in protv::months(day(EARLIEST_YEAR, 1, 1), Period::All, now, |_| String::new()) {
        let window = plan::window(Period::Range { from: month.first, to: month.last });
        let pages: plan::Pages = Arc::new(move |page| {
            vec![Endpoint::new(Format::Json, format!("https://hotnews.ro/wp-json/wp/v2/posts?per_page=100&page={page}&orderby=date&order=desc{window}&_fields=date,date_gmt,link,title"))]
        });
        let key = format!("luna-hotnews-{}-{}", month.first.year, month.first.month);
        out.push(long(key, Source::Hotnews, span(month.first, month.last), plan::listing(pages, None, 100), None, None, month.closed_since(now)));
    }
    for (section, _) in plan::AGERPRES_SECTIONS {
        // Newer stories reach NewsRO through the feed.
        let listing = Listing { agerpres_section: Some(section), ..plan::listing(plan::html(move |page| format!("https://agerpres.ro/{section}/{page}")), None, 5) };
        out.push(long(format!("sectiune-agerpres-{section}"), Source::Agerpres, section.into(), listing, None, Some(now - AGERPRES_REACH_MS), Some(0)));
    }
    for source in SOURCES.into_iter().filter(|s| *s != Source::Protv) {
        out.extend(wayback_jobs(source, now));
    }
    out
}

/// A story's address, with a headline in it: at least three words.
fn is_story(url: &str, source: Source) -> bool {
    archive::is_article_url(url, source)
        && !protv::is_foreign(url)
        && slug(url).split(['-', '_']).filter(|part| part.chars().any(char::is_alphabetic)).count() >= 3
}

/// None when the file holds no stories at all (an error page).
fn stories_of_file(data: Vec<u8>, file: &str, volume: &Volume, source: Source) -> Option<Vec<Story>> {
    let data = if archive::is_gzip(&data) { archive::gunzip(&data, MAX_UNPACKED)? } else { data };
    let mut entries = archive::sitemap_entries(&data);
    if entries.is_empty() {
        return None;
    }
    if id_range::lists_last_edits(file) {
        id_range::settle_last_edits(&mut entries);
    }
    let now = now_ms();
    let story = |entry: SitemapEntry| {
        // Outside the file's own days the date is a later edit.
        let known = entry.date.filter(|at| (volume.first..=volume.last).contains(&CalendarDay::containing(*at)));
        let precision = if known.is_some() { entry.precision(source) } else { Precision::Unknown };
        Story { published: known.unwrap_or(now), precision, url: entry.url, title: entry.title }
    };
    Some(entries.into_iter().filter(|e| is_story(&e.url, source)).map(story).collect())
}

/// Says that nothing is being read any more, also when the reading is dropped.
struct Quiet<'a>(&'a TitleArchive);

impl Drop for Quiet<'_> {
    fn drop(&mut self) {
        self.0.reading().current = None;
    }
}

impl TitleArchive {
    pub(crate) fn is_done(&self, job: &Job, now: i64) -> bool {
        let Some((value, at)) = self.progress(&job.key) else { return false };
        // A copy taken before the list was closed (plus a day of late edits) is still an open one.
        value == FINISHED && (job.closed.is_some_and(|closed| at > closed + REREAD_MS) || now - at < REREAD_MS)
    }

    fn says(&self, job: &Job, page: Option<u32>) {
        let page = page.map(|n| format!(", pagina {n}")).unwrap_or_default();
        self.reading().current = Some(format!("{}, {}{page}", job.source.display_name(), job.label));
    }

    /// How long the site of this list wants to be left alone before its next page.
    fn turn(&self, job: &Job) -> Duration {
        if matches!(job.kind, JobKind::Wayback(_)) { Duration::ZERO } else { self.fetch.expected_wait(job.source.home()) }
    }

    /// The first list whose site may be asked now, a quick one if there is any; else how long until
    /// one may be.
    fn next(&self, left: &[Job]) -> Result<usize, Duration> {
        let mut waits: HashMap<String, Duration> = HashMap::new();
        let mut first_long = None;
        for (index, job) in left.iter().enumerate() {
            let wait = *waits.entry(job.site()).or_insert_with(|| self.turn(job));
            if wait > PATIENCE {
                continue;
            }
            if !job.is_long {
                return Ok(index);
            }
            first_long.get_or_insert(index);
        }
        first_long.ok_or_else(|| waits.into_values().min().unwrap_or(PATIENCE))
    }

    /// Reads one page at a time until dropped. `rounds`: how often the plan is gone through (tests).
    pub async fn build(self: &Arc<Self>, rounds: usize, may_read: &MayRead) {
        let _quiet = Quiet(self);
        let mut paused: HashMap<String, Instant> = HashMap::new();
        for round in 0..rounds {
            let now = now_ms();
            let archive = self.clone();
            let Ok(mut left) = tokio::task::spawn_blocking(move || {
                let all = jobs(now);
                let total = all.len();
                let open: Vec<Job> = all.into_iter().filter(|job| !archive.is_done(job, now)).collect();
                let mut reading = archive.reading();
                (reading.total, reading.done) = (total, total - open.len());
                drop(reading);
                open
            })
            .await
            else {
                return;
            };
            let (mut is_complete, mut is_held_back) = (true, false);
            while !left.is_empty() {
                let index = match self.next(&left) {
                    Ok(index) => index,
                    Err(wait) => {
                        self.reading().current = Some(format!("{}, își așteaptă rândul", left[0].source.display_name()));
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                };
                let job = left.remove(index);
                if paused.get(&job.site()).is_some_and(|until| *until > Instant::now()) {
                    is_complete = false;
                    continue;
                }
                if !may_read(job.is_long) {
                    is_complete = false;
                    is_held_back |= !job.is_long;
                    continue;
                }
                match self.read(&job, may_read).await {
                    Outcome::Finished => self.reading().done += 1,
                    Outcome::Stopped => is_complete = false,
                    Outcome::Waiting => left.insert(index, job),
                    Outcome::Refused => {
                        is_complete = false;
                        paused.insert(job.site(), Instant::now() + REFUSED_PAUSE);
                    }
                }
            }
            self.reading().current = None;
            if round + 1 == rounds {
                return;
            }
            if is_held_back {
                // The person searched: on with it soon after they finish.
                while {
                    tokio::time::sleep(NEXT_TURN).await;
                    !may_read(false)
                } {}
            } else {
                tokio::time::sleep(if is_complete { NEXT_ROUND } else { NEXT_LOOK }).await;
            }
        }
    }

    pub(crate) async fn read(self: &Arc<Self>, job: &Job, may_read: &MayRead) -> Outcome {
        self.says(job, None);
        match &job.kind {
            JobKind::Sitemaps(volume) => {
                let mut stories = Vec::new();
                for (index, file) in volume.urls.iter().enumerate() {
                    if index > 0 {
                        tokio::time::sleep(job.pause).await;
                    }
                    if !may_read(job.is_long) {
                        return Outcome::Stopped;
                    }
                    let Some(found) = self.file(file, volume, job.source).await else { return Outcome::Refused };
                    stories.extend(found);
                }
                let is_kept = self.add_gently(stories, job.source, &job.key, FINISHED).await;
                tokio::time::sleep(job.pause).await;
                if is_kept { Outcome::Finished } else { Outcome::Stopped }
            }
            JobKind::Observator => self.read_observator(job, may_read).await,
            JobKind::Listing { listing, before, until } => self.read_listing(job, listing, *before, *until, may_read).await,
            JobKind::Wayback(year) => self.read_wayback(job, *year, may_read).await,
        }
    }

    /// The stories of a sitemap file, none when the outlet has no such file; None when it did not
    /// answer.
    async fn file(&self, file: &str, volume: &Volume, source: Source) -> Option<Vec<Story>> {
        let data = match self.fetch.if_changed(file, &Validators::default()).await {
            Ok(Some((data, _))) => data,
            Err(Refusal::Status(404 | 410)) => return Some(Vec::new()),
            _ => return None,
        };
        let began = Instant::now();
        let (address, volume) = (file.to_string(), volume.clone());
        let stories = tokio::task::spawn_blocking(move || stories_of_file(data, &address, &volume, source)).await.ok().flatten();
        self.rest(began.elapsed()).await;
        stories
    }

    /// What was read is noted on the way: this only marks the end.
    async fn finish(self: &Arc<Self>, job: &Job) -> Outcome {
        if self.add_gently(Vec::new(), job.source, &job.key, FINISHED).await { Outcome::Finished } else { Outcome::Stopped }
    }

    async fn read_observator(self: &Arc<Self>, job: &Job, may_read: &MayRead) -> Outcome {
        let Ok(index) = self.fetch.page(archive::OBSERVATOR_INDEX).await else { return Outcome::Refused };
        let files = archive::observator_article_sitemaps(&index);
        let (Some(first), Some(last)) = (files.first().map(|f| f.0), files.last().map(|f| f.0)) else { return Outcome::Refused };
        for (number, file) in files {
            let key = format!("{}-{number}", job.key);
            if number != last && self.progress(&key).is_some() {
                continue;
            }
            if !may_read(job.is_long) {
                return Outcome::Stopped;
            }
            // The first file gathers everything from before 2020 under later edit dates.
            let turn = archive::observator_first_day();
            let (from, to) = if number == first { (day(EARLIEST_YEAR, 1, 1), turn.adding(-1)) } else { (turn, CalendarDay::containing(now_ms())) };
            let volume = Volume { urls: vec![file.clone()], first: from, last: to };
            let Some(stories) = self.file(&file, &volume, job.source).await else { return Outcome::Refused };
            if !self.add_gently(stories, job.source, &key, FINISHED).await {
                return Outcome::Stopped;
            }
        }
        self.finish(job).await
    }

    async fn page(&self, page: u32, endpoint: &Endpoint, listing: &Listing, route: &ArchiveRoute, source: Source) -> Result<Option<Loaded>, Refusal> {
        let data = self.fetch.page(&endpoint.url).await?;
        let (listing, endpoint, route) = (listing.clone(), endpoint.clone(), route.clone());
        Ok(tokio::task::spawn_blocking(move || parse(&data, page, &listing, &endpoint, &route, source, now_ms())).await.ok().flatten())
    }

    async fn read_listing(self: &Arc<Self>, job: &Job, listing: &Listing, before: Option<i64>, until: Option<i64>, may_read: &MayRead) -> Outcome {
        // New stories only push older ones to later pages, so going on from a page never skips any.
        let route = plan::route(Kind::Listing(listing.clone()));
        let endpoint_of = |page: u32| (listing.endpoints)(page).into_iter().next();
        let known = self.progress(&job.key).and_then(|(value, _)| value.parse().ok());
        let mut page = known.unwrap_or(1);
        if let (None, Some(before)) = (known, before) {
            let is_refused = AtomicBool::new(false);
            let estimate = listing.estimate.as_ref().map(|page_of| page_of(before, now_ms()));
            let found = seek(before, estimate, |page| {
                let (route, is_refused) = (&route, &is_refused);
                async move {
                    let Some(endpoint) = endpoint_of(page) else { return Probe::Failed };
                    match self.page(page, &endpoint, listing, route, job.source).await {
                        Ok(Some(loaded)) => match loaded.oldest() {
                            Some(oldest) => Probe::Span { oldest, last_page: loaded.last_page },
                            None => Probe::BeyondEnd,
                        },
                        Ok(None) | Err(Refusal::Status(404 | 410)) => Probe::BeyondEnd,
                        Err(_) => {
                            is_refused.store(true, Ordering::Relaxed);
                            Probe::Failed
                        }
                    }
                }
            })
            .await;
            // Without knowing where it is, thousands of pages would be read for nothing.
            if is_refused.into_inner() || !found.exists {
                return Outcome::Refused;
            }
            page = found.page;
        }
        while may_read(job.is_long) {
            if self.turn(job) > PATIENCE {
                return if self.add_gently(Vec::new(), job.source, &job.key, &page.to_string()).await { Outcome::Waiting } else { Outcome::Stopped };
            }
            self.says(job, Some(page));
            let Some(endpoint) = endpoint_of(page) else { return Outcome::Refused };
            let loaded = match self.page(page, &endpoint, listing, &route, job.source).await {
                Ok(Some(loaded)) => loaded,
                // Past the last page.
                Err(Refusal::Status(400 | 404 | 410)) if page > 1 => return self.finish(job).await,
                _ => return Outcome::Refused,
            };
            let is_last = !loaded.has_more || until.is_some_and(|limit| loaded.oldest().is_some_and(|at| at < limit));
            page += 1;
            let stories = loaded.articles.into_iter().map(|a| {
                let precision = if a.has_verified_date() { a.precision.unwrap_or(Precision::Minute) } else { Precision::Unknown };
                Story { url: a.url, title: Some(a.title), published: a.published_at, precision }
            });
            let value = if is_last { FINISHED.to_string() } else { page.to_string() };
            if !self.add_gently(stories.collect(), job.source, &job.key, &value).await {
                return Outcome::Stopped;
            }
            if is_last {
                return Outcome::Finished;
            }
            tokio::time::sleep(job.pause).await;
        }
        Outcome::Stopped
    }

    async fn read_wayback(self: &Arc<Self>, job: &Job, year: i32, may_read: &MayRead) -> Outcome {
        let source = job.source;
        let host = url::Url::parse(source.home()).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
        let mut resume_key = self.progress(&job.key).map(|(value, _)| value).filter(|value| value != FINISHED);
        while may_read(job.is_long) {
            let Ok(data) = self.wayback.page(&wayback_list::year_url(&host, year, resume_key.as_deref())).await else { return Outcome::Refused };
            let parsed = tokio::task::spawn_blocking(move || wayback_list::parse(&data, |url| is_story(url, source))).await.ok().flatten();
            let Some(page) = parsed else { return Outcome::Refused };
            // The same key again would go round in circles.
            let next = page.resume_key.filter(|key| Some(key) != resume_key.as_ref());
            // The day a page was saved is not the day it was published: only its address may tell.
            let story = |c: wayback_list::Capture| {
                let day = archive::url_day(&c.url);
                Story { published: day.map_or(c.saved_at, |d| d.noon()), precision: if day.is_some() { Precision::Day } else { Precision::Unknown }, url: c.url, title: None }
            };
            let stories = page.captures.into_iter().map(story).collect();
            if !self.add_gently(stories, source, &job.key, next.as_deref().unwrap_or(FINISHED)).await {
                return Outcome::Stopped;
            }
            let Some(next) = next else { return Outcome::Finished };
            resume_key = Some(next);
            tokio::time::sleep(job.pause).await;
        }
        Outcome::Stopped
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicI32, AtomicU32};
    use std::sync::Mutex;

    use futures::future::BoxFuture;

    use super::*;
    use crate::plan::Query;
    use crate::reader::Fetch;
    use crate::search::Sort;

    const YES: &MayRead = &|_| true;

    /// Answers with `body` and notes the addresses asked for.
    struct Site<F> {
        body: F,
        asked: Mutex<Vec<String>>,
        /// How often Știrile ProTV still answers "not now" when asked for its turn.
        busy: AtomicI32,
    }

    impl<F: Fn(&str) -> Result<String, Refusal> + Send + Sync> Fetch for Site<F> {
        fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
            Box::pin(async move {
                self.asked.lock().unwrap().push(url.to_string());
                (self.body)(url).map(String::into_bytes)
            })
        }
        fn expected_wait(&self, url: &str) -> Duration {
            let is_busy = url.contains("//stirileprotv.ro") && self.busy.fetch_sub(1, Ordering::Relaxed) > 0;
            Duration::from_secs(if is_busy { 200 } else { 0 })
        }
    }

    fn site<F: Fn(&str) -> Result<String, Refusal> + Send + Sync>(body: F) -> Arc<Site<F>> {
        Arc::new(Site { body, asked: Mutex::default(), busy: AtomicI32::new(0) })
    }

    /// An archive in a folder of its own, removed at the end.
    struct Kept(Arc<TitleArchive>, PathBuf);

    impl std::ops::Deref for Kept {
        type Target = Arc<TitleArchive>;
        fn deref(&self) -> &Arc<TitleArchive> {
            &self.0
        }
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    fn archive(fetch: Arc<dyn Fetch>, wayback: Arc<dyn Fetch>) -> Kept {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let folder = std::env::temp_dir().join(format!("newsro-titles-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        Kept(Arc::new(TitleArchive::new(&folder.join("t.sqlite"), fetch, wayback, 1.0)), folder)
    }

    fn silent() -> Kept {
        archive(site(|_| Err(Refusal::NoAnswer)), site(|_| Err(Refusal::NoAnswer)))
    }

    fn story(path: &str, title: Option<&str>, on: CalendarDay, precision: Precision) -> Story {
        Story { url: format!("https://stirileprotv.ro{path}"), title: title.map(str::to_string), published: on.start(), precision }
    }

    fn query(text: &str) -> Query {
        Query { text: text.into(), sort: Sort::Newest, ..Default::default() }
    }

    fn in_year(text: &str, year: i32) -> Query {
        Query { period: Period::Year { year }, ..query(text) }
    }

    fn titles(archive: &Kept, query: &Query) -> Vec<String> {
        archive.search(query, 500).into_iter().map(|a| a.title).collect()
    }

    #[test]
    fn finds_words_of_the_headline_or_address_by_outlet_part_and_period() {
        let archive = silent();
        let quake = story("/stiri/actualitate/cutremur-puternic-in-vrancea.html", Some("Cutremur puternic în Vrancea"), day(2012, 5, 3), Precision::Day);
        let flood = story("/stiri/inspectorul-pro/inundatii-grave-la-galati.html", None, day(2015, 1, 1), Precision::Day);
        assert_eq!(archive.add(&[quake, flood], Source::Protv, None), Some(2));
        assert_eq!(titles(&archive, &query("vrancea cutrem")), ["Cutremur puternic în Vrancea"]);
        assert_eq!(titles(&archive, &query("inundații")), ["Inundatii grave la galati"]);
        assert!(titles(&archive, &query("cutremur galati")).is_empty());
        assert!(titles(&archive, &Query { sources: vec![Source::Digi24], ..query("cutremur") }).is_empty());
        assert_eq!(titles(&archive, &in_year("cutremur", 2012)).len(), 1);
        assert!(titles(&archive, &in_year("cutremur", 2013)).is_empty());
        assert!(titles(&archive, &query("cu\"tremur OR *")).is_empty());
        assert!(titles(&archive, &query("  ")).is_empty());
        let part = |id: &str| Query { subsites: [id.to_string()].into(), ..query("grave") };
        assert_eq!((titles(&archive, &part("inspectorul-pro")).len(), titles(&archive, &part("politic")).len()), (1, 0));
    }

    #[test]
    fn a_story_is_kept_once_and_better_facts_replace_what_the_address_gave() {
        let archive = silent();
        let path = "/stiri/social/pisica-salvata-de-pompieri.html";
        archive.add(&[story(path, None, day(2020, 1, 1), Precision::Unknown)], Source::Protv, None);
        // Saved in 2020 at the latest: it cannot be from a later year, but may be from an earlier one.
        assert_eq!((titles(&archive, &in_year("pisica", 2021)).len(), titles(&archive, &in_year("pisica", 2015)).len()), (0, 1));
        archive.add(&[story(path, None, day(2014, 1, 1), Precision::Unknown)], Source::Protv, None);
        assert!(titles(&archive, &in_year("pisica", 2015)).is_empty());
        assert_eq!(archive.add(&[story(path, Some("Pisică salvată de pompieri"), day(2012, 5, 3), Precision::Minute)], Source::Protv, None), Some(0));
        archive.add(&[story(path, None, day(2013, 5, 3), Precision::Day)], Source::Protv, None);
        let found = archive.search(&query("pisica"), 500);
        assert_eq!(found.iter().map(|a| (a.title.as_str(), a.published_at, a.precision)).collect::<Vec<_>>(), [("Pisică salvată de pompieri", day(2012, 5, 3).start(), Some(Precision::Minute))]);
        assert_eq!(archive.status().counts, [("protv", 1)].into());
        archive.delete();
        assert!(titles(&archive, &query("pisica")).is_empty());
        assert_eq!(archive.status().stories, 0);
        // The words of what was deleted do not come back with what is added next.
        archive.add(&[story("/stiri/social/un-caine-la-plimbare.html", None, day(2020, 1, 1), Precision::Day)], Source::Protv, None);
        assert!(titles(&archive, &query("pisica")).is_empty());
    }

    #[test]
    fn opens_the_outlets_own_address() {
        let archive = silent();
        let url = "https://www.digi24.ro/stiri/actualitate/cutremur-mare-in-romania-385178";
        archive.add(&[Story { url: url.into(), title: None, published: day(2016, 9, 24).noon(), precision: Precision::Day }], Source::Digi24, None);
        // A part of a programme, kept by an earlier version: its headline says nothing of a story.
        archive.add(&[Story { url: "https://www.digi24.ro/emisiuni/jurnalul-de-la-13/cutremur-17-octombrie-partea-1-455555".into(), title: None, published: day(2015, 10, 17).noon(), precision: Precision::Day }], Source::Digi24, None);
        let found = archive.search(&query("cutremur"), 500);
        assert_eq!(found.iter().map(|a| (a.url.as_str(), a.source)).collect::<Vec<_>>(), [(url, Source::Digi24)]);
    }

    #[tokio::test]
    async fn a_long_file_goes_in_a_part_at_a_time_and_does_not_count_when_stopped_midway() {
        let archive = silent();
        let stories: Vec<Story> = (0..2500).map(|n| story(&format!("/stiri/social/stire-cu-numarul-{n}x.html"), None, day(2012, 5, 3), Precision::Day)).collect();
        {
            // Dropped after the first part.
            let writing = archive.add_gently(stories.clone(), Source::Protv, "k", FINISHED);
            tokio::pin!(writing);
            while archive.status().stories < 1000 {
                let _ = futures::poll!(&mut writing);
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(archive.progress("k"), None);
        assert!(archive.add_gently(stories, Source::Protv, "k", FINISHED).await);
        assert_eq!(archive.progress("k").unwrap().0, FINISHED);
        assert_eq!(archive.status().stories, 2500);
    }

    #[test]
    fn protv_is_read_first_and_everything_has_its_own_place_in_the_progress() {
        let jobs = jobs(day(2026, 12, 25).start());
        let first_other = jobs.iter().position(|j| j.source != Source::Protv).unwrap();
        assert!(jobs[first_other..].iter().all(|j| j.source != Source::Protv));
        let keys: std::collections::HashSet<&str> = jobs.iter().map(|j| j.key.as_str()).collect();
        assert_eq!(keys.len(), jobs.len());
        assert!(SOURCES.iter().all(|s| jobs.iter().any(|j| j.source == *s)));
        // Robots.txt keeps these away from programs.
        for job in &jobs {
            if let JobKind::Listing { listing, .. } = &job.kind {
                let url = &(listing.endpoints)(2)[0].url;
                assert!(!url.contains("/cautare") && !url.contains("/search"), "{url}");
            }
        }
    }

    /// A page of `count` HotNews posts, from the given year.
    fn posts(page: u32, year: i32) -> String {
        let post = |n: usize| format!(r#"{{"link":"https://hotnews.ro/stire-despre-cutremur-{page}-{n}","title":{{"rendered":"Titlul {page} {n}"}},"date":"{year}-03-01T10:00:00"}}"#);
        format!("[{}]", (0..100).map(post).collect::<Vec<_>>().join(","))
    }

    fn page_of(url: &str) -> u32 {
        url.rsplit('=').next().unwrap().parse().unwrap()
    }

    fn listing_job(key: &str, before: Option<i64>, estimate: Option<u32>) -> Job {
        let pages: plan::Pages = Arc::new(|page| vec![Endpoint::new(Format::Json, format!("https://hotnews.ro/x?page={page}"))]);
        let estimate = estimate.map(|page| -> plan::Estimate { Arc::new(move |_, _| page) });
        let kind = JobKind::Listing { listing: Listing { estimate, ..plan::listing(pages, None, 100) }, before, until: None };
        Job { key: key.into(), source: Source::Hotnews, label: "x".into(), kind, is_long: true, closed: Some(0), pause: Duration::ZERO }
    }

    #[tokio::test]
    async fn a_long_list_goes_on_from_the_page_where_it_stopped_and_ends_at_the_page_that_does_not_exist() {
        let site = site(|url| if page_of(url) <= 3 { Ok(posts(page_of(url), 2016)) } else { Err(Refusal::Status(400)) });
        let archive = archive(site.clone(), site.clone());
        let job = listing_job("k", None, None);
        let allowance = AtomicI32::new(2);
        let twice = move |_: bool| allowance.fetch_sub(1, Ordering::Relaxed) > 0;
        assert_eq!(archive.read(&job, &twice).await, Outcome::Stopped);
        assert_eq!(archive.progress("k").unwrap().0, "3");
        assert_eq!(archive.read(&job, YES).await, Outcome::Finished);
        assert_eq!(site.asked.lock().unwrap().iter().map(|u| page_of(u)).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(archive.is_done(&job, now_ms()));
        assert_eq!(archive.status().stories, 300);
    }

    #[tokio::test]
    async fn a_list_is_read_from_where_its_older_part_begins_and_a_missing_file_is_no_refusal() {
        // Ten pages, one per year from 2026 back.
        let site = site(|url| if page_of(url) <= 10 { Ok(posts(page_of(url), 2027 - page_of(url) as i32)) } else { Err(Refusal::Status(404)) });
        let archive = archive(site.clone(), site.clone());
        assert_eq!(archive.read(&listing_job("k", Some(day(2021, 1, 1).start()), Some(9)), YES).await, Outcome::Finished);
        for year in 2017..=2020 {
            assert_eq!(archive.search(&in_year("cutremur", year), 500).len(), 100, "{year}");
        }
        let volume = Volume { urls: vec!["https://hotnews.ro/x?page=99".into()], first: day(2012, 6, 1), last: day(2012, 6, 30) };
        let job = Job { kind: JobKind::Sitemaps(volume), ..listing_job("s", None, None) };
        assert_eq!(archive.read(&job, YES).await, Outcome::Finished);
    }

    #[tokio::test]
    async fn an_older_part_that_cannot_be_found_is_not_read_from_the_start() {
        let site = site(|_| Err(Refusal::Status(503)));
        let archive = archive(site.clone(), site.clone());
        assert_eq!(archive.read(&listing_job("k", Some(day(2021, 1, 1).start()), Some(9)), YES).await, Outcome::Refused);
        assert_eq!(site.asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_wayback_list_gives_stories_with_clean_addresses_and_the_key_to_go_on_with() {
        const FIRST: &str = "http://www.stirileprotv.ro:80/stiri/actualitate/cutremur-in-vrancea-azi.html?utm=1 20120503101500\n\
            http://stirileprotv.ro/stiri/actualitate/ 20120503101500\n\
            http://protv.md/stiri/actualitate/cutremur-la-chisinau-azi.html 20120503101500\n\
            http://stirileprotv.ro/stiri/actualitate/cutremur-in-vrancea-azi.html 20120504101500\n\n\
            ro%2Cstirileprotv%29%2Fx+20120504\n";
        let copies = site(|url| Ok(if url.contains("resumeKey=") { "http://stirileprotv.ro/stiri/social/a-doua-pagina-citita.html 20120601000000\n".into() } else { FIRST.into() }));
        let archive = archive(site(|_| Err(Refusal::NoAnswer)), copies.clone());
        let job = Job { source: Source::Protv, kind: JobKind::Wayback(2012), ..listing_job("w", None, None) };
        assert_eq!(archive.read(&job, YES).await, Outcome::Finished);
        assert_eq!(copies.asked.lock().unwrap().len(), 2);
        let found = archive.search(&query("cutremur"), 500);
        assert_eq!(found.iter().map(|a| (a.url.as_str(), a.precision)).collect::<Vec<_>>(), [("https://stirileprotv.ro/stiri/actualitate/cutremur-in-vrancea-azi.html", Some(Precision::Unknown))]);
        assert_eq!(archive.status().stories, 2);
    }

    #[tokio::test]
    async fn a_refusal_leaves_the_site_alone_and_keeps_nothing_as_read() {
        let site = site(|_| Err(Refusal::BrowserCheck));
        let copies = super::tests::site(|_| Err(Refusal::NoAnswer));
        let archive = archive(site.clone(), copies.clone());
        archive.build(1, YES).await;
        let status = archive.status();
        assert_eq!((status.done, status.stories, status.current), (0, 0, None));
        assert!(status.total > 400);
        // One question per outlet, not one per list.
        assert_eq!((site.asked.lock().unwrap().len(), copies.asked.lock().unwrap().len()), (6, 1));
    }

    #[tokio::test]
    async fn while_protv_wants_no_more_pages_the_lists_of_the_others_are_read() {
        let site = site(|_| Err(Refusal::Status(404)));
        site.busy.store(3, Ordering::Relaxed);
        let archive = archive(site.clone(), site.clone());
        // Ended before Kanal D's files, which follow ten seconds apart.
        let asked = site.clone();
        archive.build(1, &move |is_long| !is_long && asked.asked.lock().unwrap().len() < 150).await;
        let hosts: Vec<String> = site.asked.lock().unwrap().iter().map(|u| u.split('/').nth(2).unwrap().to_string()).collect();
        assert!(hosts[..3].iter().all(|h| h == "www.digi24.ro"), "{:?}", &hosts[..5]);
        let last = hosts.iter().rposition(|h| h == "stirileprotv.ro").unwrap();
        assert!(last > 100 && hosts[3..=last].iter().all(|h| h == "stirileprotv.ro"), "then it comes first again");
        assert_eq!(archive.status().current, None);
    }

    #[tokio::test]
    async fn a_long_list_stops_at_a_page_whose_turn_is_far_away_and_keeps_its_place() {
        let site = site(|_| Ok("[]".into()));
        site.busy.store(1, Ordering::Relaxed);
        let archive = archive(site.clone(), site.clone());
        let job = Job { source: Source::Protv, ..listing_job("k", None, None) };
        assert_eq!(archive.read(&job, YES).await, Outcome::Waiting);
        assert_eq!(archive.progress("k").unwrap().0, "1");
        assert!(site.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn nothing_is_asked_while_reading_is_not_allowed() {
        let site = site(|_| Err(Refusal::BrowserCheck));
        let archive = archive(site.clone(), site.clone());
        archive.build(1, &|_| false).await;
        assert!(site.asked.lock().unwrap().is_empty());
        // On the battery only the quick lists.
        archive.build(1, &|is_long| !is_long).await;
        assert!(site.asked.lock().unwrap().iter().all(|u| !u.contains("web.archive.org") && !u.contains("wp-json") && !u.contains("ultimele-stiri")));
    }

    #[test]
    fn a_file_gives_stories_with_the_day_only_where_it_can_be_trusted() {
        let entry = |url: &str, date: &str| format!("<url><loc>https://stirileprotv.ro/{url}</loc><lastmod>{date}</lastmod></url>");
        let file = format!(
            "<urlset>{}{}{}{}</urlset>",
            entry("stiri/social/o-stire-din-mai-2017.html", "2017-05-14T10:00:00+03:00"),
            entry("stiri/social/o-stire-editata-mai-tarziu.html", "2019-05-14T10:00:00+03:00"),
            entry("contact.html", "2017-05-14T10:00:00+03:00"),
            entry("stiri/politic/1234-5678-90.html", "2017-05-14T10:00:00+03:00"),
        );
        let volume = Volume { urls: Vec::new(), first: day(2017, 5, 1), last: day(2017, 5, 31) };
        let found = stories_of_file(file.into_bytes(), "https://stirileprotv.ro/sitemap/2017.05.xml", &volume, Source::Protv).unwrap();
        assert_eq!(found.iter().map(|s| s.precision).collect::<Vec<_>>(), [Precision::Day, Precision::Unknown]);
        assert_eq!(CalendarDay::containing(found[0].published), day(2017, 5, 14));
        assert!(stories_of_file(b"<html>503</html>".to_vec(), "x", &volume, Source::Protv).is_none());
    }
}
