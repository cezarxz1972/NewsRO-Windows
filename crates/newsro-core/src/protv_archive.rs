//! Any day of Știrile ProTV from July 2008 to today: the four ways to its stories, in order.
//!
//! 1. **What this computer has** (`articles`): shown at once.
//! 2. **The site's monthly files** (`/sitemap/YYYY.MM.xml`, 2017 on; closed months are kept on
//!    disk): addresses and days.
//! 3. **"Ultimele știri"** ([`crate::protv_list`]): the list of everything the site published, with
//!    headline, exact time, picture and video mark. Opened at the right page, a day is two to five
//!    pages, in any year. Read beside the monthly file, so whichever answers first is shown. What the
//!    file has and the list does not is then opened to learn when it appeared: the file gives the
//!    time of the last edit, and still names stories the site dropped (`settle`).
//! 4. **Saved copies** ([`crate::protv_recovery`]): only for days up to 2019 or days that look thin.
//!
//! What is found is given at once ([`Progress`]); dropping the reading ends it. Whatever the
//! period, at most [`RECOVERY_BUDGET`] saved addresses are opened.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use futures::{FutureExt, StreamExt};

use crate::dates::CalendarDay;
use crate::model::{Article, Precision, Source};
use crate::net::NetError;
use crate::period::Period;
use crate::protv;
use crate::protv_list::{cards, Failure, Timeline};
use crate::protv_recovery::{self, Look, Recovery};
use crate::reader::{ArchiveReader, Fetch, Refusal, NO_ANSWER};
use crate::resolver::{self, ListingPager};
use crate::search::{self, terms, MatchMode};
use crate::seeker::{seek, Probe};
use crate::store::Store;
use crate::subsites;

/// Which way a story was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    Local,
    Sitemap,
    List,
    Copies,
}

impl Tier {
    pub fn title(self) -> &'static str {
        match self {
            Tier::Local => "index local",
            Tier::Sitemap => "sitemap",
            Tier::List => "Ultimele știri",
            Tier::Copies => "Wayback Machine",
        }
    }
}

/// What is wanted. Empty words, author and parts leave nothing out.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    /// Both ends included.
    pub first: CalendarDay,
    pub last: CalendarDay,
    /// Ids of [`crate::subsites`].
    pub subsites: BTreeSet<String>,
    /// Words the headline must have.
    pub words: String,
    /// A journalist named by the byline, the headline, or their topic page on the site.
    pub author: String,
    pub video_only: bool,
}

impl Wanted {
    pub fn days(first: CalendarDay, last: CalendarDay) -> Wanted {
        Wanted { first, last, subsites: BTreeSet::new(), words: String::new(), author: String::new(), video_only: false }
    }

    fn accepts(&self, a: &Article) -> bool {
        if a.source != Source::Protv || !a.has_verified_date() || !(self.first..=self.last).contains(&CalendarDay::containing(a.published_at)) {
            return false;
        }
        if !self.subsites.is_empty() && !subsites::of_article(a).is_some_and(|part| self.subsites.contains(part.id)) {
            return false;
        }
        if !self.words.is_empty() && !search::matches(a, &self.words, MatchMode::All) {
            return false;
        }
        let is_by = |name: Option<&str>| resolver::matches(name, &self.author);
        if !self.author.is_empty() && !(is_by(a.author.as_deref()) || is_by(a.tagged_person.as_deref()) || search::matches(a, &self.author, MatchMode::Title)) {
            return false;
        }
        !self.video_only || a.shows_video()
    }
}

/// Everything found so far, and where the reading is.
#[derive(Debug, Clone)]
pub struct Progress {
    pub articles: Vec<Article>,
    pub day: Option<CalendarDay>,
    /// "pagina 10118", "data exactă a 3 știri", "copii din Wayback Machine".
    pub note: Option<String>,
    /// The site's lists were read to the end; only copies of lost pages are still looked for.
    pub is_listed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub articles: Vec<Article>,
    pub tiers: BTreeSet<Tier>,
    /// Pages of the list asked of stirileprotv.ro.
    pub pages: u32,
    pub recovery: protv_recovery::Report,
    /// Every list that covers the period was read to its end.
    pub is_complete: bool,
    /// Why something is missing.
    pub failure: Option<String>,
}

/// Fewer stories than this in a day: the lists may have missed some.
const SPARSE_DAY: usize = 12;
/// Saved addresses opened for a day the lists cover, and for one they do not.
const COMPLETE_LIMIT: usize = 8;
const SPARSE_LIMIT: usize = 24;
/// Stories only the month's file names that are opened in one search.
const SETTLED_LIMIT: usize = 12;
const SETTLED_AT_ONCE: usize = 4;
/// Saved addresses opened in one search, however long its period.
pub const RECOVERY_BUDGET: usize = 48;
/// Up to this year stories were dropped from the site now and then.
const LAST_RECOVERED_YEAR: i32 = 2019;
/// Most pages of the list read for one period.
const MAX_PAGES: u32 = 400;
const MAX_TOPIC_PAGES: u32 = 40;
const COPIES_NOTE: &str = "copii din Wayback Machine";

pub struct ProTvArchive {
    fetch: Arc<dyn Fetch>,
    reader: Arc<ArchiveReader>,
    timeline: Timeline,
    store: Option<Arc<Store>>,
    recovery: Option<Recovery>,
    /// Days whose saved copies were already looked through.
    recovered: Mutex<HashSet<CalendarDay>>,
    /// Addresses the site no longer has a story at, or not under that address.
    gone: Mutex<HashSet<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ProTvArchive {
    /// Without `recovery` the Wayback Machine is left out; without a `store` nothing known is shown
    /// first.
    pub fn new(fetch: Arc<dyn Fetch>, reader: Arc<ArchiveReader>, store: Option<Arc<Store>>, recovery: Option<Recovery>) -> ProTvArchive {
        ProTvArchive { timeline: Timeline::new(fetch.clone()), fetch, reader, store, recovery, recovered: Mutex::default(), gone: Mutex::default() }
    }

    /// Every story of the period that fits, newest first. `on_update` is called with everything
    /// found so far, whenever something was.
    pub async fn read(&self, wanted: &Wanted, now: i64, on_update: impl Fn(Progress) + Send + Sync) -> Outcome {
        let mut outcome = Outcome::default();
        let (first, last) = (wanted.first.max(protv::first_day()), wanted.last.min(CalendarDay::containing(now)));
        if first > last {
            outcome.is_complete = true;
            return outcome;
        }
        let filter = Wanted { first, last, subsites: subsites::including(&wanted.subsites), ..wanted.clone() };
        let found = Collector { filter: &filter, on_update: &on_update, inner: Mutex::default() };

        // 1. What this computer already has.
        let newest_first = || (0..=first.days_until(last)).map(|back| last.adding(-back));
        if let Some(store) = &self.store {
            for day in newest_first() {
                found.add(store.articles_on(day, Source::Protv).unwrap_or_default(), Tier::Local, Some(day), None);
                tokio::task::yield_now().await;
            }
        }

        // 2 and 3. The month's file and the site's own list, side by side. A journalist's topic page
        // holds stories whose headline does not name them.
        let list = self.timeline.read(first, last, MAX_PAGES, now, |stories, page| {
            let day = stories.last().map(|a| CalendarDay::containing(a.published_at));
            found.add(stories, Tier::List, day, Some(format!("pagina {}", page.number)));
        });
        let (is_filed, (), listed) = tokio::join!(self.read_sitemaps(first, last, &found, now), self.read_topic(&filter, &found, now), list);
        match listed {
            Ok(report) => (outcome.pages, outcome.is_complete) = (report.pages, report.is_complete),
            Err(Failure::Refused(Refusal::BrowserCheck)) => outcome.failure = Some(NetError::BrowserCheck.to_string()),
            Err(_) => outcome.failure = Some(NO_ANSWER.into()),
        }
        if outcome.is_complete && last >= protv::first_sitemap_day() {
            self.settle(&found, now).await;
        }
        outcome.is_complete |= is_filed;

        // 4. What the lists no longer show.
        if let Some(recovery) = &self.recovery {
            found.finish_lists(outcome.is_complete, COPIES_NOTE.into());
            let mut budget = RECOVERY_BUDGET;
            for day in newest_first() {
                let Some(limit) = self.recovery_limit(day, first == last, &found, now).map(|limit| limit.min(budget)).filter(|limit| *limit > 0) else { continue };
                let known = |ids: &[String]| {
                    let mut known = self.store.as_ref().and_then(|s| s.dated_ids(ids).ok()).unwrap_or_default();
                    found.add_seen(ids, &mut known);
                    known
                };
                let report = recovery.recover(day, day, known, limit, now, |story| found.add(vec![story], Tier::Copies, Some(day), Some(COPIES_NOTE.into()))).await;
                outcome.recovery.add(report);
                budget -= report.checked.min(budget);
                if report.is_answered {
                    lock(&self.recovered).insert(day);
                }
            }
        }
        outcome.articles = found.articles();
        outcome.tiers = found.tiers();
        outcome
    }

    /// How many saved addresses are worth opening for a day; None for none. In a longer period only
    /// the days that look thin are completed.
    fn recovery_limit(&self, day: CalendarDay, is_alone: bool, found: &Collector, now: i64) -> Option<usize> {
        // The archive needs a few days to save what is new, and the feeds have it anyway.
        if lock(&self.recovered).contains(&day) || day.adding(7) >= CalendarDay::containing(now) {
            return None;
        }
        if found.count(day) < SPARSE_DAY {
            return Some(SPARSE_LIMIT);
        }
        (is_alone && day.year <= LAST_RECOVERED_YEAR).then_some(COMPLETE_LIMIT)
    }

    // ---------- Sitemaps ----------

    /// true when files covering the whole period were read.
    async fn read_sitemaps(&self, first: CalendarDay, last: CalendarDay, found: &Collector<'_>, now: i64) -> bool {
        if last < protv::first_sitemap_day() {
            return false;
        }
        let volumes = protv::sitemap_volumes(Period::Range { from: first, to: last }, now);
        let mut read = 0;
        for volume in &volumes {
            let Ok(mut entries) = self.reader.sitemap(&volume.urls[0], volume.closed_since(now), now).await else { continue };
            read += 1;
            entries.retain(|e| e.date.is_some_and(|d| (first.start()..last.next_start()).contains(&d)));
            found.add(volume.articles(&entries, Source::Protv), Tier::Sitemap, None, None);
        }
        read == volumes.len() && first >= protv::first_sitemap_day()
    }

    /// The list of the period was read whole, so a story only the month's file has appeared on
    /// another day and was edited on this one, was moved to another address, or is no longer on the
    /// site. Its page tells which: it gets its own time, or it leaves the period.
    async fn settle(&self, found: &Collector<'_>, now: i64) {
        let mut doubtful = found.unlisted();
        // Pages opened before.
        if let Some(store) = self.store.as_ref().filter(|_| !doubtful.is_empty()) {
            let _ = store.apply_known(&mut doubtful);
            let known: Vec<Article> = doubtful.extract_if(.., |a| a.has_exact_time()).collect();
            found.add(known, Tier::Local, None, None);
        }
        for story in doubtful.extract_if(.., |a| lock(&self.gone).contains(&a.id)) {
            found.remove(&story.id);
        }
        // Advertising last.
        doubtful.sort_by_key(|a| a.is_noise);
        doubtful.truncate(SETTLED_LIMIT);
        if doubtful.is_empty() {
            return;
        }
        found.finish_lists(true, if doubtful.len() == 1 { "data exactă a unei știri".into() } else { format!("data exactă a {} știri", doubtful.len()) });
        let wayback = self.recovery.as_ref().and_then(|r| r.wayback(now));
        let looks = doubtful.into_iter().map(|story| {
            async move {
                let look = protv_recovery::look_at(&*self.fetch, wayback, &story.url, story.published_at, now).await;
                (story.id, look)
            }
            .boxed()
        });
        let mut looks = futures::stream::iter(looks).buffer_unordered(SETTLED_AT_ONCE);
        while let Some((id, look)) = looks.next().await {
            let is_gone = match look {
                Look::Undated | Look::Unanswered => continue,
                Look::Gone => {
                    found.remove(&id);
                    true
                }
                // Its own page says everything; under another address it is a story the list may have.
                Look::Story(story) => {
                    found.remove(&id);
                    let (tier, is_moved) = (if story.archived_copy_url.is_some() { Tier::Copies } else { Tier::Sitemap }, story.id != id);
                    let mut story = [*story];
                    if let Some(store) = &self.store {
                        let _ = store.upsert_articles_at(&mut story, now);
                    }
                    found.add(story.into(), tier, None, None);
                    is_moved
                }
            };
            if is_gone {
                if let Some(store) = &self.store {
                    let _ = store.forget_day(&id);
                }
                lock(&self.gone).insert(id);
            }
        }
    }

    // ---------- Journalists ----------

    /// Stories the site filed under a person's name (`/stiri-despre/paula-herlo/`), back to 2008:
    /// until November 2020 it signed everything "Redacția".
    async fn read_topic(&self, wanted: &Wanted, found: &Collector<'_>, now: i64) {
        let words = terms(&wanted.author);
        if words.len() < 2 {
            return;
        }
        let slug = words.join("-");
        let load = |page: u32| {
            let slug = &slug;
            async move {
                let data = self.fetch.page(&protv::topic_url(slug, page)).await?;
                let html = String::from_utf8_lossy(&data).into_owned();
                let stories: Vec<Article> = cards(&html, now).iter().map(|i| crate::parse::article_from_listing(i, Source::Protv, now)).collect();
                Ok::<_, Refusal>((stories, ListingPager::read(&html, "page", slug).last.unwrap_or(page)))
            }
        };
        let oldest_of = |stories: &[Article]| stories.iter().rev().find(|a| a.has_verified_date()).map(|a| a.published_at);
        let start = seek(wanted.last.next_start(), None, |page| async move {
            match load(page).await {
                Ok((stories, last)) => oldest_of(&stories).map_or(Probe::BeyondEnd, |oldest| Probe::Span { oldest, last_page: Some(last) }),
                Err(Refusal::Status(_)) => Probe::BeyondEnd,
                Err(_) => Probe::Failed,
            }
        })
        .await;
        if !start.reaches_period {
            return;
        }
        let person = resolver::name_from_slug(&slug);
        for page in start.page..start.page + MAX_TOPIC_PAGES {
            let Ok((mut stories, last)) = load(page).await else { return };
            let oldest = oldest_of(&stories);
            for story in &mut stories {
                story.tagged_person.clone_from(&person);
            }
            let note = format!("subiectul {}, pagina {page}", person.as_deref().unwrap_or(&slug));
            found.add(stories, Tier::List, oldest.map(CalendarDay::containing), Some(note));
            if page >= last || oldest.is_none_or(|o| o < wanted.first.start()) {
                return;
            }
        }
    }

    pub fn release_memory(&self) {
        self.timeline.release_memory();
    }
}

// ---------- Gathering ----------

#[derive(Default)]
struct Found {
    by_id: HashMap<String, Article>,
    per_day: HashMap<CalendarDay, usize>,
    /// Ids the site's own list showed.
    listed: HashSet<String>,
    tiers: BTreeSet<Tier>,
    is_listed: bool,
}

/// Stories from every way, merged by address: a real headline replaces the one made of an address,
/// an exact time replaces a day.
struct Collector<'a> {
    filter: &'a Wanted,
    on_update: &'a (dyn Fn(Progress) + Send + Sync),
    inner: Mutex<Found>,
}

impl Collector<'_> {
    fn add(&self, batch: Vec<Article>, tier: Tier, day: Option<CalendarDay>, note: Option<String>) {
        let progress = {
            let mut inner = lock(&self.inner);
            let mut is_changed = false;
            if tier == Tier::List {
                inner.listed.extend(batch.iter().map(|a| a.id.clone()));
            }
            for article in batch.into_iter().filter(|a| a.source == Source::Protv) {
                if self.filter.accepts(&article) {
                    inner.tiers.insert(tier);
                }
                let date = article.has_verified_date().then(|| CalendarDay::containing(article.published_at));
                match inner.by_id.get_mut(&article.id) {
                    Some(known) => {
                        let mut merged = known.clone();
                        merged.merge(&article);
                        // The month's file still names what the site dropped.
                        if tier == Tier::Sitemap {
                            merged.archived_copy_url.clone_from(&known.archived_copy_url);
                        }
                        is_changed |= merged != *known;
                        *known = merged;
                    }
                    None => {
                        inner.by_id.insert(article.id.clone(), article);
                        if let Some(date) = date {
                            *inner.per_day.entry(date).or_default() += 1;
                        }
                        is_changed = true;
                    }
                }
            }
            (is_changed || note.is_some()).then(|| Progress { articles: self.accepted(&inner), day, note, is_listed: inner.is_listed })
        };
        if let Some(progress) = progress {
            (self.on_update)(progress);
        }
    }

    fn finish_lists(&self, is_complete: bool, note: String) {
        let progress = {
            let mut inner = lock(&self.inner);
            inner.is_listed = is_complete;
            Progress { articles: self.accepted(&inner), day: None, note: Some(note), is_listed: is_complete }
        };
        (self.on_update)(progress);
    }

    /// Stories that fit, dated to the day by the month's file alone.
    fn unlisted(&self) -> Vec<Article> {
        let inner = lock(&self.inner);
        let mut stories = self.accepted(&inner);
        stories.retain(|a| a.precision == Some(Precision::Day) && !inner.listed.contains(&a.id) && CalendarDay::containing(a.published_at) >= protv::first_sitemap_day());
        stories
    }

    fn remove(&self, id: &str) {
        lock(&self.inner).by_id.remove(id);
    }

    fn accepted(&self, inner: &Found) -> Vec<Article> {
        let mut list: Vec<Article> = inner.by_id.values().filter(|a| self.filter.accepts(a)).cloned().collect();
        list.sort_by(|a, b| b.published_at.cmp(&a.published_at).then_with(|| b.id.cmp(&a.id)));
        list
    }

    fn articles(&self) -> Vec<Article> {
        self.accepted(&lock(&self.inner))
    }

    fn tiers(&self) -> BTreeSet<Tier> {
        lock(&self.inner).tiers.clone()
    }

    /// Everything seen, whether it fits or not.
    fn add_seen(&self, ids: &[String], known: &mut HashSet<String>) {
        let inner = lock(&self.inner);
        known.extend(ids.iter().filter(|id| inner.by_id.contains_key(*id)).cloned());
    }

    fn count(&self, day: CalendarDay) -> usize {
        lock(&self.inner).per_day.get(&day).copied().unwrap_or(0)
    }
}
