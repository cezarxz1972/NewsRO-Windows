//! "Ediție pe dată" and Briefing: one day from every outlet, ranked like Astăzi, shown as it
//! arrives.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::{select, Either};
use serde::Serialize;
use tokio::sync::Notify;

use crate::archive::{self, ArchiveStatus};
use crate::briefing::{BriefingPeriod, BriefingScope, DailyBriefing, DailyBriefingBuilder};
use crate::dates::{now_ms, CalendarDay, DateQuery};
use crate::day_archive::{progress_line, slowest, DayUpdate, Stop};
use crate::model::{Article, RankedStory, Source};
use crate::ranking::{rank, RankingConfig};
use crate::search::{matches, merge_results, MatchMode};
use crate::service::Engine;
use crate::store::Store;
use crate::subsites;
use crate::text::truncate;

/// Batches that arrive close together are ranked and shown once.
const SNAPSHOT_PAUSE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DateArchiveResult {
    pub day: String,
    /// Same ranking and clustering as Astăzi, with the chosen day as the reference time (not now,
    /// so an old day's scores do not decay to zero).
    pub stories: Vec<RankedStory>,
    pub title: String,
    pub query_text: String,
    pub previous_query: String,
    pub next_query: Option<String>,
    pub keywords: String,
    pub articles: Vec<Article>,
    pub statuses: HashMap<Source, ArchiveStatus>,
    /// Stories in each part of the Știrile ProTV site.
    pub subsite_counts: BTreeMap<&'static str, usize>,
    /// Outlets are still being read.
    pub is_loading: bool,
    /// "Arhivă Știrile ProTV · 14 mai 2012 · pagina 10118 · 18 articole găsite"
    pub progress: Option<String>,
}

/// What the outlets said so far.
#[derive(Clone, Default)]
struct Answers {
    articles: HashMap<Source, Vec<Article>>,
    statuses: HashMap<Source, ArchiveStatus>,
    notes: HashMap<Source, String>,
}

/// A day already on screen, asked for once more.
#[derive(Debug, Clone, Default)]
pub struct Again {
    /// Outlets to read even if the day is known.
    pub fresh: Vec<Source>,
    /// Outlets the person stopped: what they gave until then is their answer.
    pub stopped: Vec<Source>,
}

/// A day asked for, with what the index already holds of it.
struct Asked {
    query: DateQuery,
    sources: Vec<Source>,
    local: Vec<Article>,
    now: i64,
}

/// What the index holds of a day.
fn on_day(store: &Store, day: CalendarDay, sources: &[Source]) -> Vec<Article> {
    archive::filter_to_day(store.between(day.start(), day.next_start(), sources).unwrap_or_default(), day)
}

impl Asked {
    fn result(&self, store: &Store, answers: Answers, is_last: bool) -> DateArchiveResult {
        let (day, today) = (self.query.day, CalendarDay::containing(self.now));
        let Answers { mut articles, statuses, notes } = answers;
        let found = self.sources.iter().filter_map(|s| articles.remove(s)).flatten().collect();
        // The archives may have found out that a story known here is of another day.
        let local = if is_last { on_day(store, day, &self.sources) } else { self.local.clone() };
        let mut merged = merge_results(local, found);
        let words = &self.query.keywords;
        if !words.is_empty() {
            // Sitemaps carry only headlines made of the address: a story still to be read stays
            // (once read, one that does not fit leaves).
            merged.retain(|a| matches(a, words, MatchMode::All) || !store.needs_hydration(std::slice::from_ref(a)).is_empty());
        }
        merged.retain(|a| !a.is_noise);
        merged.sort_by(|a, b| b.published_at.cmp(&a.published_at).then_with(|| b.id.cmp(&a.id)));
        let _ = store.apply_authors(&mut merged);
        if is_last {
            let _ = store.upsert_articles_at(&mut merged, self.now);
        }
        let reference = if day == today { self.now } else { day.end() };
        let mut stories = rank(&merged, &HashMap::new(), reference, &RankingConfig::default());
        for story in &mut stories {
            story.lead.summary = truncate(&story.lead.summary, 320);
        }
        let count = |source: Source| merged.iter().filter(|a| a.source == source).count();
        let next = day.adding(1);
        DateArchiveResult {
            day: day.iso(),
            title: day.title(),
            query_text: self.query.text_for(day),
            previous_query: self.query.text_for(day.adding(-1)),
            next_query: (next <= today).then(|| self.query.text_for(next)),
            keywords: words.clone(),
            subsite_counts: subsites::counts(&merged),
            is_loading: statuses.values().any(|s| *s == ArchiveStatus::Loading),
            progress: slowest(&statuses, &notes).map(|s| progress_line(s, day, notes.get(&s).map(String::as_str), count(s))),
            stories,
            articles: merged,
            statuses,
        }
    }
}

/// Runs `work`, calling `show` a moment after each `changed`.
async fn showing<T, W: Future<Output = ()>>(work: impl Future<Output = T>, changed: &Notify, show: impl Fn() -> W) -> T {
    let mut work = std::pin::pin!(work);
    loop {
        let next = async {
            changed.notified().await;
            tokio::time::sleep(SNAPSHOT_PAUSE).await;
            show().await;
        };
        if let Either::Left((done, _)) = select(work.as_mut(), std::pin::pin!(next)).await {
            return done;
        }
    }
}

impl Engine {
    /// Every story of one day. What this computer has is shown at once, then each outlet's as it
    /// arrives (`on_snapshot`). No outlet named means all of them.
    pub async fn date_archive(&self, query: &DateQuery, sources: &[Source], again: &Again, stop: &Stop, on_snapshot: impl Fn(DateArchiveResult)) -> DateArchiveResult {
        let sources = if sources.is_empty() { Source::active() } else { sources.to_vec() };
        let day = query.day;
        let local = on_day(&self.store, day, &sources);
        let (left_alone, to_read): (Vec<Source>, Vec<Source>) = sources.iter().partition(|s| again.stopped.contains(s));
        let count = |source: Source| local.iter().filter(|a| a.source == source && !a.is_noise).count();
        let mut statuses: HashMap<Source, ArchiveStatus> = to_read.iter().map(|s| (*s, ArchiveStatus::Loading)).collect();
        statuses.extend(left_alone.into_iter().map(|s| (s, ArchiveStatus::Stopped { count: count(s) })));
        let answers = Arc::new(Mutex::new(Answers { statuses, ..Answers::default() }));
        let changed = Arc::new(Notify::new());
        let on_update = {
            let (answers, changed) = (answers.clone(), changed.clone());
            Arc::new(move |update: DayUpdate| {
                let mut answers = answers.lock().unwrap_or_else(|e| e.into_inner());
                match update.note.filter(|_| update.status == ArchiveStatus::Loading) {
                    Some(note) => answers.notes.insert(update.source, note),
                    None => answers.notes.remove(&update.source),
                };
                answers.statuses.insert(update.source, update.status);
                answers.articles.insert(update.source, update.articles);
                changed.notify_one();
            })
        };
        let asked = Arc::new(Asked { query: query.clone(), sources, local, now: now_ms() });
        let result = |is_last: bool| {
            let (asked, store) = (asked.clone(), self.store.clone());
            let answers = answers.lock().unwrap_or_else(|e| e.into_inner()).clone();
            async move { tokio::task::spawn_blocking(move || asked.result(&store, answers, is_last)).await.expect("ranking a day") }
        };
        if !asked.local.is_empty() {
            on_snapshot(result(false).await);
        }
        let reading = self.days.read(day, &to_read, &again.fresh, asked.now, stop, on_update);
        let read = showing(reading, &changed, || async { on_snapshot(result(false).await) }).await;
        // The last word on every outlet, also on a day not asked for at all (tomorrow).
        for answer in read {
            let mut answers = answers.lock().unwrap_or_else(|e| e.into_inner());
            answers.notes.remove(&answer.source);
            answers.statuses.insert(answer.source, answer.status);
            answers.articles.insert(answer.source, answer.articles);
        }
        result(true).await
    }

    /// The local digest of a day: today's from the last feed, any other day's from the outlets'
    /// archives, rebuilt as they answer.
    pub async fn briefing(&self, day: CalendarDay, period: BriefingPeriod, scope: &BriefingScope, again: &Again, stop: &Stop, on_update: impl Fn(DailyBriefing)) -> DailyBriefing {
        let now = now_ms();
        let build = |stories: &[RankedStory]| DailyBriefingBuilder::default().build(stories, day, period, scope, now);
        if day == CalendarDay::containing(now) {
            let known = self.last_stories.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let (stories, silent) = if known.is_empty() {
                let feed = self.load_feed(false).await;
                (feed.stories, feed.failed)
            } else {
                (known, Vec::new())
            };
            let mut briefing = build(&stories);
            briefing.silent = silent.into_iter().filter(|s| scope.sources.is_empty() || scope.sources.contains(s)).collect();
            return briefing;
        }
        let of_day = |found: DateArchiveResult| {
            let mut briefing = build(&found.stories);
            let having = |is_so: fn(&ArchiveStatus) -> bool| {
                let mut sources: Vec<Source> = found.statuses.iter().filter(|(_, status)| is_so(status)).map(|(source, _)| *source).collect();
                sources.sort_by_key(|s| s.display_name());
                sources
            };
            briefing.silent = having(ArchiveStatus::is_failure);
            briefing.stopped = having(|status| matches!(status, ArchiveStatus::Stopped { .. }));
            briefing.is_loading = found.is_loading;
            briefing.progress = found.progress;
            briefing
        };
        let query = DateQuery { day, keywords: String::new() };
        of_day(self.date_archive(&query, &scope.sources, again, stop, |found| on_update(of_day(found))).await)
    }

    /// "Extinde indexul local": keeps the headlines of the last `days` days of every outlet's
    /// archive, so that offline search reaches further back. `on_progress`: day, days, rows added.
    pub async fn extend_index(&self, days: u32, stop: &Stop, mut on_progress: impl FnMut(u32, u32, usize)) -> usize {
        let now = now_ms();
        let today = CalendarDay::containing(now);
        let before = self.store.article_count().unwrap_or(0);
        let mut added = 0;
        for i in 0..days {
            if stop.is_asked() {
                break;
            }
            self.days.read(today.adding(-i64::from(i)), &Source::active(), &[], now, stop, Arc::new(|_| {})).await;
            added = (self.store.article_count().unwrap_or(before) - before).max(0) as usize;
            on_progress(i + 1, days, added);
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::EngineConfig;

    /// The window runs these on any thread; said here, a slip shows without building the app.
    #[allow(dead_code)]
    fn run_on_any_thread(engine: &Engine, query: &DateQuery, scope: &BriefingScope, stop: &Stop) {
        fn is_send(_: impl Send) {}
        is_send(engine.date_archive(query, &[], &Again::default(), stop, |_| {}));
        is_send(engine.briefing(query.day, BriefingPeriod::AllDay, scope, &Again::default(), stop, |_| {}));
        is_send(engine.extend_index(1, stop, |_, _, _| {}));
    }

    #[tokio::test]
    async fn future_days_are_refused_without_network() {
        let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
        let query = DateQuery { day: CalendarDay::new(2099, 1, 1).unwrap(), keywords: String::new() };
        let found = engine.date_archive(&query, &Source::ALL, &Again::default(), &Stop::never(), |_| panic!("nothing to show yet")).await;
        assert!(found.articles.is_empty() && !found.is_loading && found.progress.is_none());
        assert_eq!(found.statuses.len(), 6);
        assert!(found.statuses.values().all(|s| matches!(s, ArchiveStatus::Unavailable { .. })));
        assert_eq!(found.title, "1 Ianuarie 2099");
        assert_eq!(found.previous_query, "31 dec 2098");
        assert!(found.next_query.is_none());
    }
}
