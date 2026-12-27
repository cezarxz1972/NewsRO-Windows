//! Every story of one Bucharest day, from the outlets chosen, each read on its own with a time
//! limit: a slow or failing outlet never delays the others, what arrived before a timeout or a stop
//! is kept, and dropping the reading ends every request.
//!
//! | Outlet     | First                                    | Then                                               |
//! |------------|------------------------------------------|----------------------------------------------------|
//! | HotNews    | WordPress REST, the day's window         | the day's own sitemap                              |
//! | Digi24     | news sitemap (last two days)             | monthly sitemap                                    |
//! | ProTV      | "Ultimele știri", opened at the day      | monthly sitemap (2017 on), then saved copies       |
//! | Observator | news sitemap (last 36 hours)             | numbered sitemaps, binary search, then story pages |
//! | Agerpres   | weekday digest `/stirile-zilei/<n>`      | its sections, opened at the day                    |
//! | Kanal D    | news sitemap (last 36 hours)             | yearly or per-section sitemaps, then story pages   |
//!
//! A past day an outlet gave whole is remembered (`Store::archived_day`): opened again, it comes
//! from the index, without a request.
//!
//! Every other answer, also a refusal, holds for ten minutes, as do at most four parsed sitemaps:
//! changing the outlets, the time of day or the day asks for nothing twice.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::{join_all, select, BoxFuture, Either};
use futures::{FutureExt, StreamExt};
use tokio::sync::watch;

use crate::archive::{self, ArchiveStatus, SitemapEntry};
use crate::dates::CalendarDay;
use crate::extract::extract_page_meta;
use crate::feed::{feed_articles, parse_feed};
use crate::gate::clock;
use crate::id_range;
use crate::model::{Article, Precision, Source};
use crate::net::{telling_waits, OnWait};
use crate::parse::wordpress_articles;
use crate::plan::AGERPRES_SECTIONS;
use crate::protv;
use crate::protv_archive::{ProTvArchive, Wanted};
use crate::reader::{Fetch, Refusal};
use crate::resolver::canonical_link;
use crate::sitemap_cache::Validators;
use crate::store::Store;
use crate::text::counted;

/// A day older than this no longer changes.
const SETTLED_AFTER: i64 = 3;
const SITEMAP_FRESH: Duration = Duration::from_secs(600);
const KEPT_SITEMAPS: usize = 4;
/// Answers kept while the person changes outlets or the time of day: about three days of six outlets.
const KEPT_ANSWERS: usize = 18;
/// Stepping quickly from day to day asks nobody until it settles.
const SETTLE: Duration = Duration::from_millis(250);
/// Știrile ProTV may ask for a pause in the middle of a day.
const PROTV_LIMIT: Duration = Duration::from_secs(480);
/// Agerpres wants a second between pages, and the files of Observator and Kanal D leave stories
/// whose own page has to be opened (`DayArchive::confirm`).
const PAGES_LIMIT: Duration = Duration::from_secs(75);
/// Most pages opened to date one outlet's stories of a day, and how many at once.
const CONFIRMED_LIMIT: usize = 60;
const CONFIRMED_AT_ONCE: usize = 4;

/// One outlet's progress: every batch it finds, then its final status.
#[derive(Debug, Clone)]
pub struct DayUpdate {
    pub source: Source,
    /// Everything this outlet found so far.
    pub articles: Vec<Article>,
    pub status: ArchiveStatus,
    /// What is being read right now ("pagina 10118").
    pub note: Option<String>,
}

pub type OnUpdate = Arc<dyn Fn(DayUpdate) + Send + Sync>;

/// What one outlet had for the day.
#[derive(Clone)]
pub struct DayAnswer {
    pub source: Source,
    pub articles: Vec<Article>,
    pub status: ArchiveStatus,
}

// ---------- Stopping ----------

/// "Oprește": what was found stays.
#[derive(Clone)]
pub struct Stop(watch::Receiver<bool>);

pub struct Stopper(watch::Sender<bool>);

impl Stopper {
    pub fn new() -> (Stopper, Stop) {
        let (sender, receiver) = watch::channel(false);
        (Stopper(sender), Stop(receiver))
    }

    pub fn stop(&self) {
        let _ = self.0.send(true);
    }
}

impl Stop {
    pub fn never() -> Stop {
        Stopper::new().1
    }

    pub fn is_asked(&self) -> bool {
        *self.0.borrow()
    }

    /// Returns once it is asked for; never when nobody can ask any more.
    pub async fn wait(&self) {
        let mut asked = self.0.clone();
        if asked.wait_for(|stop| *stop).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

// ---------- What an outlet found so far ----------

/// Kept outside the outlet's reading, so that a timeout or a stop leaves what arrived.
struct DayBox {
    day: CalendarDay,
    source: Source,
    on_update: OnUpdate,
    found: Mutex<Found>,
}

#[derive(Default)]
struct Found {
    articles: Vec<Article>,
    position: HashMap<String, usize>,
    /// The outlet's own lists were read to the end.
    is_listed: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl DayBox {
    /// Only stories of the day, one copy each: a real headline replaces one made of an address.
    fn add(&self, batch: Vec<Article>) {
        let batch = archive::filter_to_day(batch, self.day);
        if !batch.is_empty() {
            self.tell(batch, None);
        }
    }

    fn ids(&self) -> HashSet<String> {
        lock(&self.found).position.keys().cloned().collect()
    }

    /// Everything the outlet has for the day, in place of what was found before: a story can turn
    /// out to be of another day, or lost by the site.
    fn replace(&self, all: Vec<Article>, note: Option<String>, is_listed: bool) {
        {
            let mut found = lock(&self.found);
            found.is_listed |= is_listed;
            found.articles.clear();
            found.position.clear();
        }
        self.tell(archive::filter_to_day(all, self.day), note);
    }

    fn tell(&self, batch: Vec<Article>, note: Option<String>) {
        let articles = {
            let mut found = lock(&self.found);
            for article in batch {
                match found.position.get(&article.id).copied() {
                    Some(i) => found.articles[i].merge(&article),
                    None => {
                        let at = found.articles.len();
                        found.position.insert(article.id.clone(), at);
                        found.articles.push(article);
                    }
                }
            }
            found.articles.clone()
        };
        (self.on_update)(DayUpdate { source: self.source, articles, status: ArchiveStatus::Loading, note });
    }
}

/// "site-ul cere o pauză, continuă la 05:53"
pub(crate) fn waiting(until: i64) -> String {
    format!("site-ul cere o pauză, continuă la {}", clock(until))
}

/// One outlet's archive of one day: "Arhivă Știrile ProTV · 14 mai 2012 · pagina 10118 · 18 articole găsite".
pub fn progress_line(source: Source, day: CalendarDay, note: Option<&str>, found: usize) -> String {
    let on = format!("{} {} {}", day.day, day.month_name(), day.year);
    let count = counted(found, "articol găsit", "articole găsite");
    [Some(format!("Arhivă {}", source.display_name())), Some(on), note.map(str::to_string), Some(count)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// The outlet a day's progress line speaks of: the one still read page by page, else the only one
/// left; None while several answer at once (their chips say it).
pub fn slowest(statuses: &HashMap<Source, ArchiveStatus>, notes: &HashMap<Source, String>) -> Option<Source> {
    let mut busy: Vec<Source> = statuses.iter().filter(|(_, s)| **s == ArchiveStatus::Loading).map(|(source, _)| *source).collect();
    busy.sort_by_key(|s| s.id());
    busy.iter().copied().find(|s| notes.contains_key(s)).or_else(|| if let [only] = busy[..] { Some(only) } else { None })
}

// ---------- The archive ----------

struct Kept {
    url: String,
    read: Instant,
    entries: Arc<Vec<SitemapEntry>>,
    validators: Validators,
}

/// Sitemap files of Observator, by their number.
type Files = Arc<Vec<(u32, String)>>;

pub struct DayArchive {
    fetch: Arc<dyn Fetch>,
    store: Arc<Store>,
    protv: ProTvArchive,
    /// How long an outlet may take in all.
    limit: Duration,
    sitemaps: Mutex<Vec<Kept>>,
    observator_files: tokio::sync::Mutex<Option<(Instant, Files)>>,
    observator_starts: Mutex<HashMap<String, i64>>,
    answers: Mutex<Vec<(CalendarDay, Instant, DayAnswer)>>,
    agerpres_pages: Mutex<HashMap<&'static str, Section>>,
}

/// What is known of a section of Agerpres.
#[derive(Default, Clone)]
struct Section {
    /// Pages seen, with the day each stands for.
    seen: Vec<(i64, CalendarDay)>,
    /// The first page known to be past the end.
    end: Option<i64>,
}

/// None: read to the end. A status explains an empty or incomplete answer.
type Ending = Option<ArchiveStatus>;

impl DayArchive {
    pub fn new(fetch: Arc<dyn Fetch>, store: Arc<Store>, protv: ProTvArchive, limit: Duration) -> DayArchive {
        DayArchive {
            fetch,
            store,
            protv,
            limit,
            sitemaps: Mutex::default(),
            observator_files: tokio::sync::Mutex::default(),
            observator_starts: Mutex::default(),
            answers: Mutex::default(),
            agerpres_pages: Mutex::default(),
        }
    }

    fn limit_of(&self, source: Source) -> Duration {
        match source {
            Source::Protv => PROTV_LIMIT.max(self.limit),
            Source::Agerpres | Source::Observator | Source::Kanald => PAGES_LIMIT.max(self.limit),
            _ => self.limit,
        }
    }

    /// `fresh`: outlets to ask even for a day already known whole ("Reîncearcă").
    pub async fn read(&self, day: CalendarDay, sources: &[Source], fresh: &[Source], now: i64, stop: &Stop, on_update: OnUpdate) -> Vec<DayAnswer> {
        let today = CalendarDay::containing(now);
        if day > today {
            let reason = || ArchiveStatus::Unavailable { reason: "data este în viitor".into() };
            return sources.iter().map(|&source| DayAnswer { source, articles: Vec::new(), status: reason() }).collect();
        }
        let mut outlets: Vec<BoxFuture<'_, DayAnswer>> = Vec::new();
        for &source in sources {
            let known = if fresh.contains(&source) { None } else { self.known(source, day, now) };
            let on_update = on_update.clone();
            outlets.push(match known {
                Some(answer) => {
                    on_update(DayUpdate { source, articles: answer.articles.clone(), status: answer.status.clone(), note: None });
                    std::future::ready(answer).boxed()
                }
                None => self.read_outlet(source, day, now, stop, on_update).boxed(),
            });
        }
        join_all(outlets).await
    }

    fn known(&self, source: Source, day: CalendarDay, now: i64) -> Option<DayAnswer> {
        let is_settled = day < CalendarDay::containing(now).adding(-SETTLED_AFTER);
        if let Some(articles) = is_settled.then(|| self.store.archived_day(day, source, now).ok().flatten()).flatten() {
            return Some(DayAnswer { source, status: ArchiveStatus::Found { count: articles.len() }, articles });
        }
        lock(&self.answers).iter().find(|(on, at, a)| *on == day && a.source == source && at.elapsed() < SITEMAP_FRESH).map(|(_, _, a)| a.clone())
    }

    fn keep(&self, day: CalendarDay, answer: &DayAnswer) {
        let mut answers = lock(&self.answers);
        answers.retain(|(on, at, a)| at.elapsed() < SITEMAP_FRESH && !(*on == day && a.source == answer.source));
        answers.push((day, Instant::now(), answer.clone()));
        let extra = answers.len().saturating_sub(KEPT_ANSWERS);
        answers.drain(..extra);
    }

    async fn read_outlet(&self, source: Source, day: CalendarDay, now: i64, stop: &Stop, on_update: OnUpdate) -> DayAnswer {
        select(Box::pin(tokio::time::sleep(SETTLE)), Box::pin(stop.wait())).await;
        if stop.is_asked() {
            return DayAnswer { source, articles: Vec::new(), status: ArchiveStatus::Stopped { count: 0 } };
        }
        let found = Arc::new(DayBox { day, source, on_update: on_update.clone(), found: Mutex::default() });
        let waits: OnWait = {
            let found = found.clone();
            Arc::new(move |until| found.tell(Vec::new(), Some(waiting(until))))
        };
        let work = tokio::time::timeout(self.limit_of(source), telling_waits(waits, self.fetch_day(source, day, now, &found)));
        let ending = match select(Box::pin(work), Box::pin(stop.wait())).await {
            Either::Left((Ok(ending), _)) => Some(ending),
            Either::Left((Err(_), _)) => None,
            Either::Right(_) => Some(Some(ArchiveStatus::Stopped { count: 0 })),
        };
        let (articles, is_listed) = {
            let mut found = lock(&found.found);
            (std::mem::take(&mut found.articles), found.is_listed)
        };
        let count = articles.len();
        let status = match ending {
            Some(Some(ArchiveStatus::Stopped { .. })) => ArchiveStatus::Stopped { count },
            Some(Some(explained)) if articles.is_empty() => explained,
            Some(None) if articles.is_empty() => ArchiveStatus::Empty,
            Some(Some(ArchiveStatus::Failed)) => ArchiveStatus::Partial { count },
            Some(_) => ArchiveStatus::Found { count },
            // Out of time.
            None if articles.is_empty() => ArchiveStatus::Failed,
            None if is_listed => ArchiveStatus::Found { count },
            None => ArchiveStatus::Partial { count },
        };
        // A site that wants its check passed is not slow: it is left alone, and the person hears until when.
        let status = match self.fetch.refusal(source.home()) {
            Some(reason) if status.is_failure() && !stop.is_asked() => ArchiveStatus::Refused { reason, count },
            _ => status,
        };
        on_update(DayUpdate { source, articles: articles.clone(), status: status.clone(), note: None });
        if count > 0 {
            let mut rows: Vec<Article> = articles.iter().filter(|a| !a.is_noise).cloned().collect();
            let _ = self.store.upsert_articles_at(&mut rows, now);
            if day < CalendarDay::containing(now).adding(-SETTLED_AFTER) && matches!(status, ArchiveStatus::Found { .. }) {
                let _ = self.store.record_archive_day(day, source, now);
            }
        }
        let answer = DayAnswer { source, articles, status };
        self.keep(day, &answer);
        answer
    }

    async fn fetch_day(&self, source: Source, day: CalendarDay, now: i64, found: &DayBox) -> Ending {
        let starts = |first: CalendarDay, text: &str| (day < first).then(|| ArchiveStatus::Unavailable { reason: format!("arhiva publică începe în {text}") });
        match source {
            Source::Hotnews => self.hotnews(day, now, found).await,
            Source::Digi24 => match starts(archive::digi24_first_day(), "septembrie 2012") {
                None => {
                    let mut files = vec![archive::digi24_sitemap_url(day)];
                    if archive::is_recent(day, now) {
                        files.insert(0, archive::DIGI24_NEWS_SITEMAP.into());
                    }
                    self.files(files, day, now, source, found).await
                }
                before => before,
            },
            Source::Protv => match starts(protv::first_day(), "iulie 2008") {
                None => {
                    let read = self.protv.read(&Wanted::days(day, day), now, |p| found.replace(p.articles, p.note, p.is_listed)).await;
                    found.replace(read.articles, None, false);
                    (!read.is_complete).then_some(ArchiveStatus::Failed)
                }
                before => before,
            },
            Source::Kanald => match starts(archive::kanald_first_day(), "2017") {
                None => self.files(archive::kanald_sitemap_urls(day, now), day, now, source, found).await,
                before => before,
            },
            Source::Observator => match starts(archive::observator_first_day(), "2020") {
                None => self.observator(day, now, found).await,
                before => before,
            },
            Source::Agerpres => match starts(archive::agerpres_first_day(), "decembrie 2017") {
                None => self.agerpres(day, now, found).await,
                before => before,
            },
            Source::Custom(_) => self.custom(source, day, now, found).await,
            // The page of an address opened by hand: what the index has is all there is.
            Source::Web(_) => Some(ArchiveStatus::Unavailable { reason: "doar știrile deja adunate".into() }),
        }
    }

    async fn text(&self, url: &str) -> Option<String> {
        self.fetch.page(url).await.ok().map(|data| String::from_utf8_lossy(&data).into_owned())
    }

    // ---------- WordPress: HotNews and own sources ----------

    /// The day's posts, page by page; false when not even the first page answered.
    async fn posts(&self, source: Source, day: CalendarDay, now: i64, found: &DayBox) -> bool {
        for page in 1..=5 {
            // WordPress answers 400 past the last page; earlier pages already count.
            let Some(text) = self.text(&archive::wordpress_day_url(source.home(), day, page, archive::WP_PAGE)).await else { return page > 1 };
            let batch = tokio::task::spawn_blocking(move || wordpress_articles(&text, source, now)).await.unwrap_or_default();
            let is_last = batch.len() < archive::WP_PAGE as usize;
            found.add(batch);
            if is_last {
                break;
            }
        }
        true
    }

    async fn hotnews(&self, day: CalendarDay, now: i64, found: &DayBox) -> Ending {
        let address = archive::hotnews_day_sitemap_url(day);
        // One small request beside the posts lists every address of the day.
        let (posts, file) = tokio::join!(self.posts(Source::Hotnews, day, now, found), self.sitemap(&address));
        if let Some(entries) = &file {
            found.add(id_range::stories_of_day_file(entries, day, Source::Hotnews));
        }
        (!posts && file.is_none()).then_some(ArchiveStatus::Failed)
    }

    /// WordPress sources answer for any day; the others only with their feed, for the last two.
    async fn custom(&self, source: Source, day: CalendarDay, now: i64, found: &DayBox) -> Ending {
        let is_wordpress = source.is_wordpress();
        let mut has_answered = is_wordpress && self.posts(source, day, now, found).await;
        if let Some(feed) = source.rss().filter(|_| !has_answered || archive::is_recent(day, now)) {
            if let Some(feed) = self.text(feed).await.and_then(|x| parse_feed(&x)) {
                has_answered = true;
                found.add(feed_articles(&feed, source, now));
            }
        }
        match (has_answered, is_wordpress) {
            (true, _) => None,
            (false, true) => Some(ArchiveStatus::Failed),
            (false, false) => Some(ArchiveStatus::Unavailable { reason: "sursa nu are arhivă publică pe zile".into() }),
        }
    }

    // ---------- Sitemaps: Digi24, Kanal D ----------

    /// A day with a file missing is not whole ("Reîncearcă" completes it). The last days are in the
    /// news sitemap as well, so there any file will do.
    async fn files(&self, urls: Vec<String>, day: CalendarDay, now: i64, source: Source, found: &DayBox) -> Ending {
        let needed = if archive::is_recent(day, now) { 1 } else { urls.len() };
        let (mut loaded, mut doubtful) = (0, Vec::new());
        let files: Vec<_> = urls.iter().map(|url| self.sitemap(url).boxed()).collect();
        let mut files = futures::stream::iter(files).buffer_unordered(4);
        while let Some(file) = files.next().await {
            let Some(entries) = file else { continue };
            loaded += 1;
            let listed = tokio::task::spawn_blocking(move || id_range::listed(&entries, day, source)).await.unwrap_or_default();
            found.add(listed.sure);
            doubtful.extend(listed.doubtful);
        }
        if loaded == 0 {
            return Some(ArchiveStatus::Failed);
        }
        let is_settled = self.confirm(doubtful, day, source, now, found).await;
        (loaded < needed || !is_settled).then_some(ArchiveStatus::Failed)
    }

    /// Stories an outlet's files leave in doubt (`id_range::listed`): each is dated by its own page,
    /// and shown only when that says this day. The others are filed under their own day, and those
    /// the site no longer has under none. Returns whether every one of them is settled.
    async fn confirm(&self, doubtful: Vec<Article>, day: CalendarDay, source: Source, now: i64, found: &DayBox) -> bool {
        let mut seen = found.ids();
        // Earlier versions indexed such stories under the estimated day.
        let mut estimated = self.store.articles_on(day, source).unwrap_or_default();
        estimated.retain(|a| a.precision == Some(Precision::Day));
        let mut open: Vec<Article> = doubtful.into_iter().chain(estimated).filter(|a| seen.insert(a.id.clone())).collect();
        for stranger in open.extract_if(.., |a| !archive::is_article_url(&a.url, source)) {
            let _ = self.store.forget_day(&stranger.id);
        }
        // Pages read before.
        let _ = self.store.apply_known(&mut open);
        found.add(open.extract_if(.., |a| a.has_exact_time()).collect());
        if open.is_empty() {
            return true;
        }
        // Advertising last.
        open.sort_by_key(|a| a.is_noise);
        let mut is_settled = open.len() <= CONFIRMED_LIMIT;
        open.truncate(CONFIRMED_LIMIT);
        found.tell(Vec::new(), Some(if open.len() == 1 { "data exactă a unei știri".into() } else { format!("data exactă a {}", counted(open.len(), "știre", "știri")) }));
        let looks: Vec<_> = open.into_iter().map(|story| self.dated_by_its_page(story, now).boxed()).collect();
        let mut looks = futures::stream::iter(looks).buffer_unordered(CONFIRMED_AT_ONCE);
        while let Some(look) = looks.next().await {
            match look {
                Ok(story) => found.add(story.into_iter().collect()),
                Err(_) => is_settled = false,
            }
        }
        is_settled
    }

    /// The story with the date its page gives, on whatever day it falls; None when the site no longer
    /// has it, or its address leads to a page without a date (a section, another story).
    async fn dated_by_its_page(&self, mut story: Article, now: i64) -> Result<Option<Article>, Refusal> {
        let page = match self.fetch.page(&story.url).await {
            Ok(data) => {
                let url = story.url.clone();
                let read = move || {
                    let html = String::from_utf8_lossy(&data);
                    let is_other = canonical_link(&html).and_then(|own| id_range::story_id(&own)).is_some_and(|id| Some(id) != id_range::story_id(&url));
                    Some(extract_page_meta(&html, &url)).filter(|page| page.published.is_some() && !is_other)
                };
                tokio::task::spawn_blocking(read).await.ok().flatten()
            }
            Err(Refusal::Status(404 | 410)) => None,
            Err(refusal) => return Err(refusal),
        };
        // The estimate says nothing any more.
        let _ = self.store.forget_day(&story.id);
        let Some(page) = page else { return Ok(None) };
        story.precision = Some(Precision::Unknown);
        let mut story = [story];
        let _ = self.store.upsert_articles_at(&mut story, now);
        Ok(self.store.record_page(&story[0].id, &page.into(), now).ok().flatten())
    }

    /// A file read less than ten minutes ago is still good; after that only a change is asked for.
    async fn sitemap(&self, url: &str) -> Option<Arc<Vec<SitemapEntry>>> {
        let known = lock(&self.sitemaps).iter().find(|k| k.url == url).map(|k| (k.read.elapsed(), k.entries.clone(), k.validators.clone()));
        if let Some((_, entries, _)) = known.as_ref().filter(|k| k.0 < SITEMAP_FRESH) {
            return Some(entries.clone());
        }
        let validators = known.as_ref().map(|k| k.2.clone()).unwrap_or_default();
        let (entries, validators) = match self.fetch.if_changed(url, &validators).await.ok()? {
            None => known.map(|k| (k.1, k.2))?,
            Some((data, validators)) => {
                let holds_edits = id_range::lists_last_edits(url);
                let entries = tokio::task::spawn_blocking(move || {
                    let data = if archive::is_gzip(&data) { archive::gunzip(&data, 80 << 20)? } else { data };
                    let mut entries = archive::sitemap_entries(&data);
                    if holds_edits {
                        id_range::settle_last_edits(&mut entries);
                    }
                    Some(entries).filter(|e| !e.is_empty())
                });
                (Arc::new(entries.await.ok().flatten()?), validators)
            }
        };
        let mut kept = lock(&self.sitemaps);
        kept.retain(|k| k.url != url);
        kept.push(Kept { url: url.to_string(), read: Instant::now(), entries: entries.clone(), validators });
        let extra = kept.len().saturating_sub(KEPT_SITEMAPS);
        kept.drain(..extra);
        Some(entries)
    }

    // ---------- Observator: a news sitemap, then a binary search over numbered files ----------

    async fn observator(&self, day: CalendarDay, now: i64, found: &DayBox) -> Ending {
        let mut is_loaded = false;
        if archive::is_recent(day, now) {
            if let Some(entries) = self.sitemap(archive::OBSERVATOR_NEWS_SITEMAP).await {
                is_loaded = true;
                found.add(archive::articles_from_entries(&entries, day, Source::Observator));
            }
        }
        let failed = |is_loaded: bool| (!is_loaded).then_some(ArchiveStatus::Failed);
        let Some(files) = self.observator_index().await else { return failed(is_loaded) };
        // The first entries of a file say when it begins.
        let (mut low, mut high, mut chosen) = (0i64, files.len() as i64 - 1, 0usize);
        while low <= high {
            let middle = ((low + high) / 2) as usize;
            let Some(start) = self.observator_start(&files[middle].1).await else { return failed(is_loaded) };
            if start < day.next_start() {
                chosen = middle;
                low = middle as i64 + 1;
            } else {
                high = middle as i64 - 1;
            }
        }
        let mut wanted = vec![chosen];
        // The day may begin in the file before (its start is a median, give it six hours).
        if chosen > 0 && lock(&self.observator_starts).get(&files[chosen].1).is_some_and(|start| *start > day.start() - 6 * 3_600_000) {
            wanted.insert(0, chosen - 1);
        }
        let mut entries = Vec::new();
        let mut is_whole = true;
        for index in wanted {
            match self.sitemap(&files[index].1).await {
                Some(file) => entries.extend(file.iter().cloned()),
                None => is_whole = false,
            }
        }
        let listed = tokio::task::spawn_blocking(move || id_range::listed(&entries, day, Source::Observator)).await.unwrap_or_default();
        found.add(listed.sure);
        let is_settled = self.confirm(listed.doubtful, day, Source::Observator, now, found).await;
        failed(is_whole && is_settled)
    }

    /// A new file starts every few weeks; the app may stay open for that long.
    async fn observator_index(&self) -> Option<Files> {
        let mut known = self.observator_files.lock().await;
        if let Some((_, files)) = known.as_ref().filter(|k| k.0.elapsed() < Duration::from_secs(3 * 3600)) {
            return Some(files.clone());
        }
        let index = self.fetch.page(archive::OBSERVATOR_INDEX).await.ok()?;
        let files = Some(archive::observator_article_sitemaps(&index)).filter(|f| !f.is_empty()).map(Arc::new)?;
        *known = Some((Instant::now(), files.clone()));
        Some(files)
    }

    async fn observator_start(&self, url: &str) -> Option<i64> {
        if let Some(start) = lock(&self.observator_starts).get(url) {
            return Some(*start);
        }
        let head = self.fetch.prefix(url, 16_384).await.ok()?;
        let start = archive::representative_start(&archive::sitemap_entries(&head))?;
        lock(&self.observator_starts).insert(url.to_string(), start);
        Some(start)
    }

    // ---------- Agerpres: the weekday digest, then its sections ----------

    async fn agerpres(&self, day: CalendarDay, now: i64, found: &DayBox) -> Ending {
        // Weekends have none.
        let digest = async {
            if !day.is_weekend() {
                found.add(self.agerpres_digest(day).await);
            }
        };
        let today = CalendarDay::containing(now);
        let sections = join_all(AGERPRES_SECTIONS.map(|(section, pace)| async move {
            let stories = self.agerpres_section(section, pace, day, today).await;
            stories.map(|s| found.add(s)).is_some()
        }));
        let ((), sections) = tokio::join!(digest, sections);
        // A section that did not answer leaves the day incomplete.
        sections.contains(&false).then_some(ArchiveStatus::Failed)
    }

    /// Empty when there is none that day, or it did not answer: the sections hold its stories too.
    async fn agerpres_digest(&self, day: CalendarDay) -> Vec<Article> {
        let mut number = archive::agerpres_estimate(day);
        let mut tried = Vec::new();
        while tried.len() < 6 && !tried.contains(&number) {
            tried.push(number);
            let Some(html) = self.text(&archive::agerpres_digest_url(number)).await else { break };
            let Some(covered) = archive::agerpres_digest_day(&html) else {
                // A number that was never used (601): the next one, then the one before.
                match [number + 1, number - 1, number + 2].into_iter().find(|n| *n > 0 && !tried.contains(n)).filter(|_| tried.len() < 4) {
                    Some(next) => number = next,
                    None => break,
                }
                continue;
            };
            if covered == day {
                return archive::agerpres_articles(&html, day);
            }
            let correction = archive::weekdays_between(covered, day);
            // Holidays have no digest: neighbours on both sides mean there is none for this day.
            if correction == 0 {
                break;
            }
            number = (number + correction).max(1);
        }
        Vec::new()
    }

    /// Looks for the pages of `/<section>/<page>` (newest first) that show the day, then reads their
    /// neighbours while they still do: sixteen pages at most. None: the day's place was not found
    /// (no answer, or too many tries).
    async fn agerpres_section(&self, section: &'static str, pace: f64, day: CalendarDay, today: CalendarDay) -> Option<Vec<Article>> {
        let Section { mut seen, mut end } = lock(&self.agerpres_pages).get(section).cloned().unwrap_or_default();
        let (mut low, mut high) = (1i64, end.unwrap_or(20_001) - 1);
        // What was read for other days narrows the search. The pages move back as new stories come,
        // so the bounds leave a little room.
        for (page, on) in &seen {
            if *on > day {
                low = low.max(page + 1);
            } else if *on < day {
                high = high.min(page + 20);
            }
        }
        let mut hit = None;
        let mut is_settled = false;
        for _ in 0..10 {
            if low > high {
                is_settled = true;
                break;
            }
            let mut page = next_page(day, today, &seen, pace).clamp(low, high);
            // Up against the end of the list, which holds no dates to go by: halfway.
            if end == Some(page + 1) && page == high && low < high {
                page = (low + high + 1) / 2;
            }
            let stories = match self.agerpres_page(section, page).await {
                Ok(stories) => stories,
                // The site has no such section, and asking again will not bring it.
                Err(Refusal::Status(404 | 410)) => return Some(Vec::new()),
                Err(_) => break,
            };
            let mut days: Vec<CalendarDay> = stories.iter().filter_map(|a| archive::url_day(&a.url)).collect();
            days.sort();
            // Past the last page there is nothing, and just before it stand-in dates of 2001.
            let Some(middle) = days.get(days.len() / 2).copied().filter(|middle| *middle >= archive::agerpres_first_day()) else {
                end = Some(page);
                high = page - 1;
                continue;
            };
            seen.push((page, middle));
            if days.contains(&day) {
                hit = Some((page, stories));
                break;
            }
            if middle > day { low = page + 1 } else { high = page - 1 }
        }
        let extra = seen.len().saturating_sub(24);
        seen.drain(..extra);
        lock(&self.agerpres_pages).insert(section, Section { seen, end });
        let Some((page, mut found)) = hit else { return (is_settled || low > high).then(Vec::new) };
        found.retain(|a| archive::url_day(&a.url) == Some(day));
        for step in [-1, 1] {
            for distance in 1..=3 {
                let page = page + step * distance;
                if page < 1 {
                    break;
                }
                let Ok(mut stories) = self.agerpres_page(section, page).await else { break };
                stories.retain(|a| archive::url_day(&a.url) == Some(day));
                if stories.is_empty() {
                    break;
                }
                found.extend(stories);
            }
        }
        Some(found)
    }

    async fn agerpres_page(&self, section: &'static str, page: i64) -> Result<Vec<Article>, Refusal> {
        let data = self.fetch.page(&format!("https://agerpres.ro/{section}/{page}")).await?;
        Ok(archive::agerpres_listing(&String::from_utf8_lossy(&data), section))
    }

    /// Online again: what no outlet answered before is asked the next time the day is opened.
    pub fn forget_failures(&self) {
        lock(&self.answers).retain(|(_, _, answer)| !answer.status.is_failure());
    }

    /// Forgets what is kept for stepping from day to day.
    pub fn release_memory(&self) {
        lock(&self.sitemaps).clear();
        lock(&self.answers).clear();
        self.protv.release_memory();
    }
}

/// The page to look at next for a day, from the pages already seen.
fn next_page(day: CalendarDay, today: CalendarDay, seen: &[(i64, CalendarDay)], pace: f64) -> i64 {
    let mut seen: Vec<(i64, CalendarDay)> = seen.iter().copied().filter(|(_, on)| *on != day).collect();
    seen.sort();
    let (newer, older): (Vec<_>, Vec<_>) = seen.into_iter().partition(|(_, on)| *on > day);
    // Between the closest page on each side: in proportion.
    if let (Some(before), Some(after)) = (newer.last(), older.first()) {
        if before.0 < after.0 {
            let part = day.days_until(before.1) as f64 / after.1.days_until(before.1) as f64;
            return before.0 + ((after.0 - before.0) as f64 * part).round() as i64;
        }
    }
    // On one side only: on from the closest page at the pace measured last (a section can be three
    // times as full one year as another), a little further than that, to have both sides.
    let rate = |a: (i64, CalendarDay), b: (i64, CalendarDay)| {
        let days = b.1.days_until(a.1);
        (days > 0 && b.0 > a.0).then(|| ((b.0 - a.0) as f64 / days as f64).max(0.05))
    };
    let newest = (1, today);
    let page = if let Some(&closest) = newer.last() {
        let previous = newer.len().checked_sub(2).map_or(newest, |i| newer[i]);
        closest.0 as f64 + day.days_until(closest.1) as f64 * rate(previous, closest).unwrap_or(pace) * 1.5
    } else if let Some(&closest) = older.first() {
        let measured = older.get(1).and_then(|&next| rate(closest, next)).or(rate(newest, closest));
        closest.0 as f64 - closest.1.days_until(day) as f64 * measured.unwrap_or(pace) * 1.5
    } else {
        1.0 + day.days_until(today) as f64 * pace
    };
    page.round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_page_is_found_in_proportion() {
        let day = |y, m, d| CalendarDay::new(y, m, d).unwrap();
        let (target, today) = (day(2023, 12, 5), day(2026, 12, 13));
        let first = next_page(target, today, &[], 1.4);
        assert!((1_500..=1_600).contains(&first), "{first}");
        // Twice as many pages a day as thought: the day is at 2,200, and the next try goes a little past it.
        let on = |page: i64| (page, today.adding(-(page - 1) / 2));
        let second = next_page(target, today, &[on(first)], 1.4);
        assert!((2_300..=2_700).contains(&second), "{second}");
        // With a page on each side, the third lands on it.
        let third = next_page(target, today, &[on(second), on(first)], 1.4);
        assert!((2_195..=2_225).contains(&third), "{third}");
        let from_behind = next_page(target, today, &[on(second)], 1.4);
        assert!(from_behind < 2_200, "{from_behind}");
    }
}
