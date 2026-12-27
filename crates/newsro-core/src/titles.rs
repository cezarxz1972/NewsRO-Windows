//! Every headline the outlets ever published, as far as their own lists and the Wayback Machine go,
//! gathered once and then searched on this PC without asking any site.
//!
//! Per story only its address, its date and its headline are kept (some 200 bytes); where the
//! headline is just the address with spaces, not even that. Știrile ProTV comes first, then the
//! other outlets. The reading is slow and goes on where it stopped (see [`crate::title_reading`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde::Serialize;

use crate::archive::is_digi24_show;
use crate::dates::now_ms;
use crate::model::{Article, Precision, Source};
use crate::parse::{make_article, ArticleInput};
use crate::plan::Query;
use crate::reader::Fetch;
use crate::search::{terms, Sort};
use crate::side_index::{every_word, note_progress, SideIndex};
use crate::subsites;
use crate::text::{canonical, normalize, title_from_slug};

/// In the order they are read; the place in the list is the number kept with each story.
pub(crate) const SOURCES: [Source; 6] = [Source::Protv, Source::Digi24, Source::Observator, Source::Kanald, Source::Hotnews, Source::Agerpres];

/// Only where each word stands is kept, not a second copy of the text.
const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS stories (id INTEGER PRIMARY KEY, key INTEGER NOT NULL, source INTEGER NOT NULL,
        published INTEGER NOT NULL, precise INTEGER NOT NULL, address TEXT NOT NULL, title TEXT NOT NULL);
    CREATE UNIQUE INDEX IF NOT EXISTS stories_key ON stories (key);
    CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(text, content='', detail=none, columnsize=0);";

/// Stories written at once: a search waits for no more than this.
const PORTION: usize = 1000;
const LONGEST_REST: Duration = Duration::from_secs(60);

/// One story as a list names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Story {
    pub url: String,
    /// None when the list holds only addresses.
    pub title: Option<String>,
    /// With an unknown date, the last moment it can have been published at.
    pub published: i64,
    pub precision: Precision,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub stories: i64,
    /// Stories known per outlet.
    pub counts: BTreeMap<&'static str, i64>,
    pub bytes: u64,
    /// Parts of the archives read, of all there are.
    pub done: usize,
    pub total: usize,
    /// What is being read now ("Știrile ProTV, Ultimele știri, pagina 7420").
    pub current: Option<String>,
}

#[derive(Default)]
pub(crate) struct Reading {
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

pub struct TitleArchive {
    index: SideIndex,
    pub(crate) fetch: Arc<dyn Fetch>,
    /// web.archive.org.
    pub(crate) wayback: Arc<dyn Fetch>,
    /// The most of one processor core the gathering may take, on average.
    effort: f64,
    reading: Mutex<Reading>,
}

/// FNV-1a: the same at every launch.
fn hash(text: &str) -> i64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)) as i64
}

/// The part of an address every story of the outlet shares, as kept and as opened ("www." included).
fn site(source: Source) -> (String, String) {
    let host = url::Url::parse(source.home()).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    (canonical(source.home()), format!("https://{host}"))
}

fn precision_number(precision: Precision) -> i64 {
    match precision {
        Precision::Unknown => 0,
        Precision::Day => 1,
        Precision::Minute | Precision::Second => 2,
    }
}

impl TitleArchive {
    pub fn new(path: &Path, fetch: Arc<dyn Fetch>, wayback: Arc<dyn Fetch>, effort: f64) -> TitleArchive {
        TitleArchive { index: SideIndex::new(path, SCHEMA), fetch, wayback, effort, reading: Mutex::default() }
    }

    pub(crate) fn reading(&self) -> MutexGuard<'_, Reading> {
        self.reading.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- Search ----------

    /// Stories whose headline or address holds every word (each as the start of a word), newest
    /// first unless the search starts with the oldest.
    pub fn search(&self, query: &Query, limit: usize) -> Vec<Article> {
        let words = terms(&query.text);
        if words.is_empty() {
            return Vec::new();
        }
        let is_wanted = |s: &Source| (query.sources.is_empty() || query.sources.contains(s)) && (query.subsites.is_empty() || *s == Source::Protv);
        let numbers: Vec<String> = SOURCES.iter().enumerate().filter(|(_, s)| is_wanted(s)).map(|(i, _)| i.to_string()).collect();
        let order = if query.sort == Sort::Oldest { "published" } else { "-published" };
        let undated = if query.period.is_all() { "-published" } else { "published" };
        // A story without a sure date stays in, unless it is older than the period: its own page
        // decides, the likeliest first.
        let sql = format!(
            "SELECT source, published, precise, address, title FROM stories WHERE id IN (SELECT rowid FROM words WHERE words MATCH ?1) \
             AND source IN ({}) AND published >= ?2 AND (precise = 0 OR published < ?3) ORDER BY precise = 0, CASE precise WHEN 0 THEN {undated} ELSE {order} END",
            numbers.join(",")
        );
        let from = query.period.start().map_or(i64::MIN, |at| at.div_euclid(1000));
        let until = query.period.end().map_or(i64::MAX, |at| at.div_euclid(1000));
        self.index
            .look(|c| {
                let mut statement = c.prepare_cached(&sql)?;
                let rows = statement.query_map(params![every_word(&words), from, until], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))
                })?;
                let found = rows.flatten().filter_map(|(number, published, precise, address, title)| {
                    let source = *SOURCES.get(usize::try_from(number).ok()?)?;
                    let url = if address.starts_with('/') { site(source).1 + &address } else { address };
                    let is_wanted = !is_digi24_show(&url) && (query.subsites.is_empty() || subsites::contains(&url, &query.subsites));
                    is_wanted.then(|| {
                        let title = if title.is_empty() { title_from_slug(&url) } else { title };
                        let mut a = make_article(ArticleInput { url: &url, title, summary: String::new(), image_url: None, published_at: published * 1000, source, raw_category: None, author: None });
                        a.precision = Some(match precise {
                            0 => Precision::Unknown,
                            1 => Precision::Day,
                            _ => Precision::Minute,
                        });
                        a
                    })
                });
                Ok(found.take(limit).collect())
            })
            .unwrap_or_default()
    }

    pub fn status(&self) -> Status {
        let counted = self.index.look(|c| c.prepare("SELECT source, count(*) FROM stories GROUP BY source")?.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?.collect::<Result<Vec<_>, _>>());
        let counts: BTreeMap<&'static str, i64> = counted.unwrap_or_default().into_iter().filter_map(|(number, count)| Some((SOURCES.get(number as usize)?.id(), count))).collect();
        let reading = self.reading();
        Status { stories: counts.values().sum(), counts, bytes: self.index.bytes(), done: reading.done, total: reading.total, current: reading.current.clone() }
    }

    pub fn delete(&self) {
        self.index.clear("DELETE FROM stories; INSERT INTO words (words) VALUES ('delete-all');");
        *self.reading() = Reading::default();
    }

    // ---------- Writing ----------

    /// Adds the stories not known yet; a real headline or a surer date replaces what an address gave.
    /// The progress is written together with them, so nothing is lost or read twice. Returns how
    /// many were new, None when nothing could be written.
    pub(crate) fn add(&self, stories: &[Story], source: Source, progress: Option<(&str, &str)>) -> Option<usize> {
        let number = SOURCES.iter().position(|s| *s == source)? as i64;
        let (own, _) = site(source);
        self.index
            .run(|c| {
                let tx = c.transaction()?;
                let mut added = 0;
                for story in stories {
                    let address = canonical(&story.url);
                    let key = hash(&address);
                    let from_address = title_from_slug(&story.url);
                    let title = story.title.as_deref().filter(|t| *t != from_address).unwrap_or("");
                    let (precise, published) = (precision_number(story.precision), story.published.div_euclid(1000));
                    let kept = address.strip_prefix(&own).filter(|rest| rest.starts_with('/')).unwrap_or(&address);
                    let is_new = tx
                        .prepare_cached("INSERT OR IGNORE INTO stories (key, source, published, precise, address, title) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
                        .execute(params![key, number, published, precise, kept, title])?
                        > 0;
                    if is_new {
                        added += 1;
                        let words = normalize(&format!("{title} {from_address}"));
                        tx.prepare_cached("INSERT INTO words (rowid, text) VALUES (?1, ?2)")?.execute(params![tx.last_insert_rowid(), words])?;
                        continue;
                    }
                    if !title.is_empty() {
                        tx.prepare_cached("UPDATE stories SET title = ?1 WHERE key = ?2 AND title = ''")?.execute(params![title, key])?;
                    }
                    tx.prepare_cached("UPDATE stories SET published = ?1, precise = ?2 WHERE key = ?3 AND (precise < ?2 OR (precise = 0 AND ?2 = 0 AND published > ?1))")?
                        .execute(params![published, precise, key])?;
                }
                if let Some((key, value)) = progress {
                    note_progress(&tx, key, value, now_ms())?;
                }
                tx.commit()?;
                Ok(added)
            })
            .ok()
    }

    /// Writes a thousand at a time with rests between, so that a file of 40,000 stories neither holds
    /// a processor core nor keeps a search waiting. Dropped midway, or when the disk refuses, it does
    /// not count as read.
    pub(crate) async fn add_gently(self: &Arc<Self>, stories: Vec<Story>, source: Source, key: &str, value: &str) -> bool {
        let stories = Arc::new(stories);
        let mut start = 0;
        loop {
            let end = (start + PORTION).min(stories.len());
            let (archive, all, key, value) = (self.clone(), stories.clone(), key.to_string(), value.to_string());
            let began = Instant::now();
            let written = tokio::task::spawn_blocking(move || {
                let progress = (end == all.len()).then_some((key.as_str(), value.as_str()));
                archive.add(&all[start..end], source, progress).is_some()
            });
            if !written.await.unwrap_or(false) {
                return false;
            }
            self.rest(began.elapsed()).await;
            if end == stories.len() {
                return true;
            }
            start = end;
        }
    }

    /// Work that took `time` is followed by a rest long enough to stay within the effort allowed.
    pub(crate) async fn rest(&self, time: Duration) {
        if self.effort < 1.0 {
            tokio::time::sleep(time.mul_f64(1.0 / self.effort - 1.0).min(LONGEST_REST)).await;
        }
    }

    pub(crate) fn progress(&self, key: &str) -> Option<(String, i64)> {
        self.index.progress(key)
    }
}
