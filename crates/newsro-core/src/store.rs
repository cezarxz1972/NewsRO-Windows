//! SQLite persistence (bundled SQLite with FTS5): every article ever seen (the all-time local
//! archive behind search), enriched authors, ACTUALIZAT revisions, read state, the reading
//! library (saved + history), bounded article bodies and small settings.
//!
//! Search runs strictly inside SQLite (`LIMIT`/`OFFSET`), never by loading the table into RAM:
//! FTS5 prefix/phrase queries for the fast path, then the index's own word list for mid-word and
//! 1–2 letter fragments, so no query ever scans the articles. Diacritics (including the legacy cedillas ş/ţ) are folded into `title_norm`,
//! `summary_norm`, `author_norm`, `body_norm`, `source` and `url_slug` columns.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::Serialize;

use crate::extract::PageMeta;
use crate::dates::{now_ms, CalendarDay};
use crate::period::Period;
use crate::model::{Article, Block, Category, ExtractedArticle, ExtractionMethod, Precision, Source};
use crate::protv;
use crate::revisions::{is_meaningful_summary_change, is_meaningful_title_change};
use crate::search::MatchMode;
use crate::subsites;
use crate::sync::Kind;
use crate::sync_store::{note_change, note_deletion, write_shared_setting, Observer, CREATE_STATE, HISTORY_CLEARED_KEY};
use crate::text::{fold, slug, title_from_slug};

pub struct Store {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    /// Told when the person changes something that syncs.
    pub(crate) observer: Mutex<Option<Observer>>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Rows kept in the local article archive (newest first).
pub const MAX_ARTICLES: i64 = 60_000;
/// Unsaved article bodies: rolling cache of 7 days / 150 articles. Saved ones are permanent.
pub const BODY_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
pub const BODY_MAX_UNSAVED: i64 = 150;
const SCHEMA_VERSION: i64 = 9;
/// Everything read, with its time: articles of the archive and marks that came before their article.
pub(crate) const READS: &str = "SELECT id, MAX(read_at) FROM (SELECT id, read_at FROM articles WHERE read_at IS NOT NULL UNION ALL SELECT id, read_at FROM read_marks) GROUP BY id";
/// "Found again" is noted at most this often, so an unchanged refresh writes next to nothing.
const SEEN_AGAIN_MS: i64 = 6 * 3_600_000;
/// A complete past day is asked for again after this long.
const ARCHIVE_DAY_LIFETIME_MS: i64 = 60 * 24 * 3_600_000;
/// Per-article body text cap (characters) so one huge page never bloats the database.
const BODY_MAX_CHARS: usize = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    Saved,
    History,
}

impl Shelf {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Shelf::Saved => "saved",
            Shelf::History => "history",
        }
    }
    fn kind(self) -> Kind {
        match self {
            Shelf::Saved => Kind::Saved,
            Shelf::History => Kind::History,
        }
    }
    pub(crate) fn cap(self) -> i64 {
        match self {
            // What the user saved is never deleted by the app.
            Shelf::Saved => i64::MAX,
            Shelf::History => 300,
        }
    }
}

/// What reading an article page yields (all optional).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hydrated {
    pub author: Option<String>,
    pub published: Option<(i64, Precision)>,
    /// The outlet's own last edit time.
    pub modified: Option<i64>,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub image: Option<String>,
    /// Whether the page carries the story's own video (None: not looked at), and its seconds.
    pub has_video: Option<bool>,
    pub video_duration: Option<u32>,
}

impl From<PageMeta> for Hydrated {
    fn from(page: PageMeta) -> Hydrated {
        let author = page.author.as_deref().and_then(crate::author::normalize_author);
        let PageMeta { published, modified, title, summary, image, has_video, video_duration, .. } = page;
        Hydrated { author, published, modified, title, summary, image, has_video: Some(has_video), video_duration }
    }
}

/// What a search of the local index is limited to.
#[derive(Debug, Clone, Default)]
pub struct Filter<'a> {
    pub mode: MatchMode,
    pub sources: &'a [Source],
    pub period: Period,
    pub video_only: bool,
    /// Parts of the Știrile ProTV site; empty means all of it. Other outlets are not affected.
    pub subsites: BTreeSet<String>,
    /// Without words, everything the other limits leave is wanted, not nothing.
    pub is_browsing: bool,
    /// The first matches are the oldest ones, not the newest.
    pub oldest_first: bool,
}

/// Live numbers for Settings › Stocare & Curățare automată.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStats {
    pub file_bytes: u64,
    pub fts_bytes: u64,
    pub articles: i64,
    pub with_body: i64,
    pub saved: i64,
    pub per_source: HashMap<String, i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapReport {
    pub bodies_stripped: usize,
    pub rows_deleted: usize,
}

/// What the SQL search needs from the user's text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    /// Folded single words (prefix / substring matched, all required).
    pub words: Vec<String>,
    /// Folded quoted phrases (matched as a phrase / substring).
    pub phrases: Vec<String>,
}

impl ParsedQuery {
    pub fn parse(text: &str) -> ParsedQuery {
        let mut q = ParsedQuery::default();
        let mut rest = text;
        while let Some(start) = rest.find('"') {
            let (before, after) = rest.split_at(start);
            q.words.extend(crate::search::terms(before));
            match after[1..].find('"') {
                Some(end) => {
                    let phrase = fold(&after[1..1 + end]);
                    if !phrase.is_empty() {
                        q.phrases.push(phrase);
                    }
                    rest = &after[end + 2..];
                }
                None => {
                    rest = &after[1..];
                    break;
                }
            }
        }
        q.words.extend(crate::search::terms(rest));
        q
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.phrases.is_empty()
    }
}

pub(crate) const ARTICLE_COLUMNS: &str = "a.id, a.source, a.title, a.summary, a.url, a.image_url, a.published_at, a.category, a.is_noise, a.author, a.video, \
     a.precision, a.previous_title, a.previous_summary, a.content_updated_at, a.outlet_updated_at, a.has_video, a.video_duration, a.archived_copy_url";

pub(crate) fn precision_to_i(p: Option<Precision>) -> Option<i64> {
    p.map(|p| p as i64)
}

fn precision_from_i(i: Option<i64>) -> Option<Precision> {
    i.map(|v| match v {
        0 => Precision::Unknown,
        1 => Precision::Day,
        2 => Precision::Minute,
        _ => Precision::Second,
    })
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

fn fts_quote(term: &str) -> String {
    format!("\"{}\"", term.replace('"', ""))
}

/// How the database came up at launch.
pub struct Opened {
    pub store: Store,
    /// The damaged database was set aside here, and a new one was started with everything that could
    /// still be read from it.
    pub damaged_copy: Option<PathBuf>,
}

/// Another program (a backup, an antivirus) may hold the file for a moment.
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn is_damage(error: &StoreError) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(error, StoreError::Sqlite(e) if matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase)))
}

/// Adds a column unless the table has it already.
fn add_column(conn: &Connection, table: &str, column: &str, kind: &str) -> Result<()> {
    let known: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", params![table, column], |r| r.get(0))?;
    if !known {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind};"))?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        let conn = Connection::open(path)?;
        Self::init(conn, Some(path.to_path_buf()))
    }

    /// Opens the database whatever state it is in. A damaged file is never deleted: it is renamed,
    /// and what the person made themselves (saved articles, history, folders, added sites, settings,
    /// read marks) is carried over to the new one row by row. A file that is only locked, or a disk
    /// that refuses to be written, stays an error.
    pub fn open_or_recover(path: &Path, now: i64) -> Result<Opened> {
        match Self::open(path) {
            Ok(store) => return Ok(Opened { store, damaged_copy: None }),
            Err(e) if !is_damage(&e) => return Err(e),
            Err(_) => {}
        }
        let named = |base: &Path, ext: &str| PathBuf::from(format!("{}{ext}", base.display()));
        let copy = named(path, &format!(".deteriorat-{now}"));
        std::fs::rename(path, &copy).map_err(|_| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::rename(named(path, ext), named(&copy, ext));
        }
        let store = Self::open(path)?;
        store.salvage(&copy);
        Ok(Opened { store, damaged_copy: Some(copy) })
    }

    /// Copies the rows of the person's own tables that a damaged database still gives.
    fn salvage(&self, damaged: &Path) {
        use rusqlite::types::Value;
        let Ok(old) = Connection::open_with_flags(damaged, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return };
        let conn = self.conn();
        for table in ["library", "settings", "custom_sources", "smart_folders", "read_marks", "enriched_authors", "sync_state"] {
            let names = |c: &Connection| -> Vec<String> {
                let Ok(mut stmt) = c.prepare(&format!("SELECT name FROM pragma_table_info('{table}')")) else { return Vec::new() };
                let names = stmt.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default();
                names
            };
            let current = names(&conn);
            let columns: Vec<String> = names(&old).into_iter().filter(|c| current.contains(c)).collect();
            if columns.is_empty() {
                continue;
            }
            let list = columns.join(", ");
            let places = vec!["?"; columns.len()].join(", ");
            let Ok(mut read) = old.prepare(&format!("SELECT {list} FROM {table}")) else { continue };
            let Ok(mut rows) = read.query([]) else { continue };
            while let Ok(Some(row)) = rows.next() {
                let values: Vec<Value> = (0..columns.len()).filter_map(|i| row.get(i).ok()).collect();
                if values.len() == columns.len() {
                    let _ = conn.execute(&format!("INSERT OR REPLACE INTO {table} ({list}) VALUES ({places})"), params_from_iter(values));
                }
            }
        }
    }

    pub fn in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, path: Option<PathBuf>) -> Result<Store> {
        // Small page cache and no mmap: the store must not grow the app's working set.
        // auto_vacuum must be set before the first page is written (or followed by a VACUUM) so
        // that files can really shrink on disk after cleanups.
        conn.busy_timeout(BUSY_WAIT)?;
        conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
        let auto_vacuum: i64 = conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
        let renumbered = auto_vacuum != 2;
        if renumbered {
            conn.execute_batch("VACUUM;")?;
        }
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-1024; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let store = Store { conn: Mutex::new(conn), path, observer: Mutex::default() };
        if version < SCHEMA_VERSION {
            store.migrate(version)?;
        }
        store.conn().execute_batch("CREATE VIRTUAL TABLE IF NOT EXISTS temp.articles_vocab USING fts5vocab(main, articles_fts, row);")?;
        if renumbered {
            // VACUUM may give the rows of `articles` other numbers, which the search index and the
            // names point to.
            store.rebuild_index()?;
        }
        Ok(store)
    }

    /// Writes the whole search index again from the articles; the names are read again on their own.
    pub fn rebuild_index(&self) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute_batch("DELETE FROM articles_fts; DELETE FROM article_entities; UPDATE articles SET entities_v = NULL;")?;
        let rows: Vec<i64> = tx.prepare("SELECT rowid FROM articles")?.query_map([], |r| r.get(0))?.flatten().collect();
        for rowid in rows {
            Self::reindex(&tx, rowid)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn migrate(&self, from: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if from < 1 {
            // Version 0 is either empty or the first scaffold (articles with a `folded` column and
            // an `authors` table): the article cache is disposable, authors are carried over.
            let legacy: bool = tx.query_row("SELECT COUNT(*) FROM pragma_table_info('articles') WHERE name='folded'", [], |r| r.get::<_, i64>(0))? > 0;
            let mut legacy_authors = Vec::new();
            if legacy {
                let mut stmt = tx.prepare("SELECT id, author, checked_at FROM authors")?;
                legacy_authors = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)?)))?.flatten().collect();
                drop(stmt);
                tx.execute_batch("DROP TABLE articles; DROP TABLE authors;")?;
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS articles (
                    id TEXT PRIMARY KEY, source TEXT NOT NULL, title TEXT NOT NULL, summary TEXT NOT NULL, url TEXT NOT NULL,
                    image_url TEXT, published_at INTEGER NOT NULL, category TEXT NOT NULL, is_noise INTEGER NOT NULL,
                    author TEXT, video INTEGER NOT NULL, precision INTEGER,
                    previous_title TEXT, previous_summary TEXT, content_updated_at INTEGER,
                    author_checked_at INTEGER, read_at INTEGER, saved_at INTEGER, body_text TEXT, body_at INTEGER);
                 CREATE INDEX IF NOT EXISTS articles_published ON articles(published_at DESC);
                 CREATE INDEX IF NOT EXISTS articles_body ON articles(body_at) WHERE body_text IS NOT NULL;
                 CREATE TABLE IF NOT EXISTS enriched_authors (id TEXT PRIMARY KEY, author TEXT, checked_at INTEGER NOT NULL);
                 CREATE VIRTUAL TABLE IF NOT EXISTS articles_fts USING fts5(
                    title_norm, summary_norm, author_norm, body_norm, source, url_slug, tokenize='unicode61', prefix='2 3');
                 CREATE TABLE IF NOT EXISTS library (shelf TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, at INTEGER NOT NULL,
                    PRIMARY KEY (shelf, id));
                 CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
            )?;
            for (id, author, at) in legacy_authors {
                tx.execute("INSERT OR IGNORE INTO enriched_authors (id, author, checked_at) VALUES (?1, ?2, ?3)", params![id, author, at])?;
            }
        }
        if from < 3 {
            // User data: no cleanup, cap or prune pass ever touches sites and folders.
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS custom_sources (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, feed_url TEXT NOT NULL, site_url TEXT NOT NULL, logo TEXT,
                    logo_is_light INTEGER NOT NULL DEFAULT 0, is_wordpress INTEGER NOT NULL DEFAULT 0, is_enabled INTEGER NOT NULL DEFAULT 1,
                    added_at INTEGER NOT NULL);
                 CREATE TABLE IF NOT EXISTS smart_folders (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, query TEXT NOT NULL DEFAULT '', author TEXT,
                    sources TEXT NOT NULL DEFAULT '[]', categories TEXT NOT NULL DEFAULT '[]',
                    created_at INTEGER NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE IF NOT EXISTS sent_alerts (id TEXT PRIMARY KEY, sent_at INTEGER NOT NULL);",
            )?;
        }
        if from < 4 {
            tx.execute_batch("ALTER TABLE articles ADD COLUMN outlet_updated_at INTEGER;")?;
            // Digi24's feed gives the time of the last edit, and it was stored as the publication
            // time. Stories of the last week become unknown again, with that time kept as the edit,
            // so the next refresh or their page gives the real one. Older ones stay as they are.
            tx.execute(
                "UPDATE articles SET outlet_updated_at = published_at, precision = 0
                 WHERE source = 'digi24' AND published_at >= ?1 AND COALESCE(precision, 3) > 1",
                params![now_ms() - 7 * 24 * 3_600_000],
            )?;
            // Their pages may be read again although the byline was already checked.
            tx.execute("UPDATE enriched_authors SET checked_at = 0 WHERE id IN (SELECT id FROM articles WHERE source = 'digi24' AND precision = 0)", [])?;
        }
        if from < 5 {
            // Who and what each article names, for "Dosare": a few dozen bytes per mention.
            tx.execute_batch(
                "ALTER TABLE articles ADD COLUMN entities_v INTEGER;
                 CREATE TABLE IF NOT EXISTS article_entities (
                    article_id INTEGER NOT NULL, entity_norm TEXT NOT NULL, entity_display TEXT NOT NULL, entity_type TEXT NOT NULL,
                    PRIMARY KEY (entity_norm, article_id)) WITHOUT ROWID;
                 CREATE INDEX IF NOT EXISTS article_entities_article ON article_entities(article_id);
                 CREATE INDEX IF NOT EXISTS articles_entities_pending ON articles(published_at) WHERE entities_v IS NULL;
                 CREATE TRIGGER IF NOT EXISTS articles_entities_ad AFTER DELETE ON articles BEGIN
                    DELETE FROM article_entities WHERE article_id = old.rowid;
                 END;
                 CREATE TRIGGER IF NOT EXISTS articles_entities_au AFTER UPDATE OF title, summary, body_text ON articles
                    WHEN new.title != old.title OR new.summary != old.summary OR (new.body_text IS NOT NULL AND new.body_text IS NOT old.body_text)
                 BEGIN
                    UPDATE articles SET entities_v = NULL WHERE rowid = new.rowid;
                 END;",
            )?;
        }
        if from < 6 {
            // The text before the newsroom's last edit, the offline copy of saved articles, and the
            // read marks a backup brings for articles this archive does not have (yet).
            tx.execute_batch(
                "ALTER TABLE articles ADD COLUMN previous_body TEXT;
                 ALTER TABLE articles ADD COLUMN body_updated_at INTEGER;
                 CREATE INDEX IF NOT EXISTS articles_body_updated ON articles(body_updated_at) WHERE previous_body IS NOT NULL;
                 ALTER TABLE library ADD COLUMN content TEXT;
                 CREATE TABLE IF NOT EXISTS read_marks (id TEXT PRIMARY KEY, read_at INTEGER NOT NULL);",
            )?;
        }
        if from < 7 {
            // Whether a story has its own video (NULL: its page was not read), for "Doar video",
            // and when a row was last found, so the storage cap does not delete a story from 2019
            // that was found today before one from last week that nobody asked for since.
            tx.execute_batch(
                "ALTER TABLE articles ADD COLUMN has_video INTEGER;
                 ALTER TABLE articles ADD COLUMN video_duration INTEGER;
                 ALTER TABLE articles ADD COLUMN seen_at INTEGER;
                 CREATE INDEX IF NOT EXISTS articles_video ON articles(published_at) WHERE has_video = 1;
                 CREATE INDEX IF NOT EXISTS articles_seen ON articles(seen_at, published_at);
                 UPDATE articles SET seen_at = published_at;
                 UPDATE articles SET has_video = 1 WHERE url LIKE '%/video/%' OR id IN (SELECT id FROM library WHERE content LIKE '%\"video\":{%');",
            )?;
        }
        if from < 8 {
            // Folder sync: when each thing last changed, what was deleted, and when an offline text
            // was read.
            tx.execute_batch(CREATE_STATE)?;
            add_column(&tx, "library", "content_at", "INTEGER")?;
        }
        if from < 9 {
            Self::add_archive_columns(&tx)?;
            Self::set_aside_mistaken(&tx)?;
        }
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- FTS maintenance ----------

    pub(crate) fn reindex(conn: &Connection, rowid: i64) -> rusqlite::Result<()> {
        conn.prepare_cached("DELETE FROM articles_fts WHERE rowid = ?1")?.execute(params![rowid])?;
        let row = conn
            .prepare_cached("SELECT title, summary, author, body_text, source, url FROM articles WHERE rowid = ?1")?
            .query_row(
                params![rowid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()?;
        if let Some((title, summary, author, body, source, url)) = row {
            conn.prepare_cached("INSERT INTO articles_fts (rowid, title_norm, summary_norm, author_norm, body_norm, source, url_slug) VALUES (?1,?2,?3,?4,?5,?6,?7)")?.execute(params![
                rowid,
                fold(&title),
                fold(&summary),
                fold(author.as_deref().unwrap_or("")),
                fold(body.as_deref().unwrap_or("")),
                fold(Source::from_id(&source).map(Source::display_name).unwrap_or(&source)),
                fold(&slug(&url)),
            ])?;
        }
        Ok(())
    }

    // ---------- Articles ----------

    /// Inserts or refreshes articles and tracks edits ("ACTUALIZAT"); see [`Store::upsert_articles_at`].
    pub fn upsert_articles(&self, articles: &mut [Article]) -> Result<usize> {
        self.upsert_articles_at(articles, now_ms())
    }

    /// Inserts or refreshes articles.
    ///
    /// * A known author is never replaced by a missing one.
    /// * A date never gets less certain, and an outlet dating a story again keeps its first time as
    ///   the publication, the new one as the edit (see [`Article::settle_date`]).
    /// * A meaningful headline/summary change on the same canonical URL is recorded as
    ///   `previous_title` / `previous_summary` + `content_updated_at` (whitespace, quotes, entities
    ///   and sitemap slug titles are ignored). The incoming slice is updated in place so the UI
    ///   sees the badge immediately. Returns how many articles were detected as revised.
    pub fn upsert_articles_at(&self, articles: &mut [Article], now: i64) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut revised = 0;
        for a in articles.iter_mut() {
            let existing = tx
                .prepare_cached(&format!("SELECT {ARTICLE_COLUMNS}, a.rowid, a.seen_at FROM articles a WHERE a.id = ?1"))?
                .query_row(params![a.id], |r| Ok((Self::row_to_article(r)?, r.get::<_, i64>("rowid")?, r.get::<_, Option<i64>>("seen_at")?)))
                .optional()?;
            if let Some((old, ..)) = &existing {
                a.has_video = a.has_video.max(old.has_video);
                a.video_duration = a.video_duration.or(old.video_duration);
                a.previous_title = old.previous_title.clone().or(a.previous_title.take());
                a.previous_summary = old.previous_summary.clone().or(a.previous_summary.take());
                a.content_updated_at = old.content_updated_at.or(a.content_updated_at);
                let placeholder = old.is_bare();
                // Once found on the outlet's own lists it is not gone; but a month's file, which
                // gives no headline, still names what the site dropped.
                if a.is_bare() {
                    a.archived_copy_url.clone_from(&old.archived_copy_url);
                } else if !placeholder && old.archived_copy_url.is_none() {
                    a.archived_copy_url = None;
                }
                a.take_headline(old);
                if !placeholder && is_meaningful_title_change(&old.title, &a.title) {
                    a.previous_title = Some(old.title.clone());
                    a.content_updated_at = Some(now);
                } else if !placeholder {
                    // Whitespace / quote / entity noise: keep the stored wording (no flip-flopping).
                    a.title.clone_from(&old.title);
                }
                if !placeholder && is_meaningful_summary_change(&old.summary, &a.summary) {
                    a.previous_summary = Some(old.summary.clone());
                    a.content_updated_at = Some(now);
                }
                if a.content_updated_at != old.content_updated_at {
                    revised += 1;
                }
                if a.summary.is_empty() {
                    a.summary.clone_from(&old.summary);
                }
                a.settle_date(old.published_at, old.precision, old.outlet_updated_at);
                if a.author.is_none() {
                    a.author.clone_from(&old.author);
                }
                if a.image_url.is_none() {
                    a.image_url.clone_from(&old.image_url);
                }
                // A refresh finds mostly stories that did not change: nothing is written for them,
                // apart from "found again" a few times a day.
                let row = Article { url: a.url.clone(), source: a.source, video: a.video, ..old.clone() };
                if *a == row {
                    let (_, rowid, seen) = existing.as_ref().unwrap();
                    if seen.is_none_or(|at| now - at >= SEEN_AGAIN_MS) {
                        tx.prepare_cached("UPDATE articles SET seen_at = ?2 WHERE rowid = ?1")?.execute(params![rowid, now])?;
                    }
                    continue;
                }
            }
            tx.prepare_cached(
                "INSERT INTO articles (id, source, title, summary, url, image_url, published_at, category, is_noise, author, video, precision,
                    previous_title, previous_summary, content_updated_at, outlet_updated_at, has_video, video_duration, seen_at,
                    subsite_id, archived_copy_url)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title, summary=excluded.summary,
                    image_url=excluded.image_url, author=excluded.author,
                    published_at=excluded.published_at, precision=excluded.precision,
                    category=excluded.category, is_noise=excluded.is_noise,
                    previous_title=excluded.previous_title, previous_summary=excluded.previous_summary,
                    content_updated_at=excluded.content_updated_at, outlet_updated_at=excluded.outlet_updated_at,
                    has_video=excluded.has_video, video_duration=excluded.video_duration, seen_at=excluded.seen_at,
                    archived_copy_url=excluded.archived_copy_url",
            )?
            .execute(params![
                a.id,
                a.source.id(),
                a.title,
                a.summary,
                a.url,
                a.image_url,
                a.published_at,
                a.category.id(),
                a.is_noise,
                a.author,
                a.video,
                precision_to_i(a.precision),
                a.previous_title,
                a.previous_summary,
                a.content_updated_at,
                a.outlet_updated_at,
                a.has_video,
                a.video_duration,
                now,
                subsites::of_article(a).map(|p| p.id),
                a.archived_copy_url
            ])?;
            let searchable_changed = existing.as_ref().is_none_or(|(old, ..)| old.title != a.title || old.summary != a.summary || old.author != a.author);
            if searchable_changed {
                let rowid = match &existing {
                    Some((_, rowid, _)) => *rowid,
                    None => tx.prepare_cached("SELECT rowid FROM articles WHERE id = ?1")?.query_row(params![a.id], |r| r.get(0))?,
                };
                Self::reindex(&tx, rowid)?;
            }
        }
        // Rolling archive cap: the unsaved rows not found for the longest time go first.
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))?;
        if count > MAX_ARTICLES + 500 {
            Self::delete_oldest(&tx, count - MAX_ARTICLES)?;
        }
        tx.commit()?;
        Ok(revised)
    }

    fn delete_oldest(conn: &Connection, n: i64) -> rusqlite::Result<usize> {
        let ids: Vec<i64> = {
            let mut stmt = conn.prepare(
                "SELECT rowid FROM articles WHERE saved_at IS NULL AND id NOT IN (SELECT id FROM library WHERE shelf = 'saved')
                 ORDER BY seen_at ASC, published_at ASC LIMIT ?1",
            )?;
            let rows: Vec<i64> = stmt.query_map(params![n], |r| r.get(0))?.flatten().collect();
            rows
        };
        for rowid in &ids {
            conn.execute("DELETE FROM articles_fts WHERE rowid = ?1", params![rowid])?;
            conn.execute("DELETE FROM articles WHERE rowid = ?1", params![rowid])?;
        }
        Ok(ids.len())
    }

    pub(crate) fn row_to_article(row: &rusqlite::Row) -> rusqlite::Result<Article> {
        let source: String = row.get(1)?;
        let category: String = row.get(7)?;
        Ok(Article {
            id: row.get(0)?,
            // A source this version does not know is left out, never shown under another name.
            source: Source::from_id(&source).ok_or_else(|| rusqlite::Error::InvalidColumnName(format!("source {source}")))?,
            title: row.get(2)?,
            summary: row.get(3)?,
            url: row.get(4)?,
            image_url: row.get(5)?,
            published_at: row.get(6)?,
            category: Category::from_id(&category),
            is_noise: row.get(8)?,
            author: row.get(9)?,
            video: row.get(10)?,
            precision: precision_from_i(row.get(11)?),
            previous_title: row.get(12)?,
            previous_summary: row.get(13)?,
            content_updated_at: row.get(14)?,
            outlet_updated_at: row.get(15)?,
            has_video: row.get(16)?,
            video_duration: row.get(17)?,
            tagged_person: None,
            archived_copy_url: row.get(18)?,
        })
    }

    pub fn get(&self, id: &str) -> Result<Option<Article>> {
        let conn = self.conn();
        Ok(conn.query_row(&format!("SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.id = ?1"), params![id], Self::row_to_article).optional()?)
    }

    /// Fills authors, revision info and settled dates from the archive, writing nothing.
    pub fn apply_known(&self, articles: &mut [Article]) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(&format!("SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.id = ?1"))?;
        for a in articles.iter_mut() {
            if let Some(known) = stmt.query_row(params![a.id], Self::row_to_article).optional()? {
                a.merge(&known);
            }
        }
        Ok(())
    }

    // ---------- Search (all inside SQLite) ----------

    fn column_for(mode: MatchMode) -> Option<&'static str> {
        match mode {
            MatchMode::All => None,
            MatchMode::Title => Some("title_norm"),
            MatchMode::Author => Some("author_norm"),
        }
    }

    /// Every word replaced by the indexed words that contain it (the most frequent ones when there
    /// are very many). None when some word is part of no indexed word: nothing can match then.
    fn fragment_expression(conn: &Connection, query: &ParsedQuery) -> Result<Option<String>> {
        const MOST_WORDS: i64 = 400;
        let mut stmt = conn.prepare_cached("SELECT term FROM temp.articles_vocab WHERE term LIKE ?1 ESCAPE '\\' ORDER BY doc DESC LIMIT ?2")?;
        let mut parts = Vec::new();
        for word in &query.words {
            let terms: Vec<String> = stmt.query_map(params![format!("%{}%", escape_like(word)), MOST_WORDS], |r| r.get(0))?.flatten().collect();
            if terms.is_empty() {
                return Ok(None);
            }
            parts.push(format!("({})", terms.iter().map(|t| fts_quote(t)).collect::<Vec<_>>().join(" OR ")));
        }
        parts.extend(query.phrases.iter().map(|p| fts_quote(p)));
        Ok(Some(parts.join(" AND ")))
    }

    /// Diacritic-insensitive search over everything ever stored (no date cutoff), `limit`/`offset`
    /// paged in SQL. Fast path: FTS5 prefix/phrase `MATCH`. Words that are only a fragment of a
    /// longer word ("ohan" in "Iohannis", or 1–2 letters) are looked up in the index's word list.
    /// Every word
    /// must match (AND), in any of the columns (or only title/author per `mode`).
    pub fn search(&self, query: &str, mode: MatchMode, sources: &[Source], limit: usize, offset: usize) -> Result<Vec<Article>> {
        self.search_filtered(query, &Filter { mode, sources, ..Default::default() }, limit, offset)
    }

    /// [`Store::search`] kept to a period (a story of unknown date is in none) and to videos.
    pub fn search_filtered(&self, query: &str, filter: &Filter, limit: usize, offset: usize) -> Result<Vec<Article>> {
        let Filter { mode, sources, period, video_only, subsites, is_browsing, oldest_first } = filter.clone();
        let order = if oldest_first { "a.published_at, a.id" } else { "a.published_at DESC, a.id DESC" };
        let parsed = ParsedQuery::parse(query);
        if parsed.is_empty() && !is_browsing {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let want = limit + offset;
        let mut source_sql = if sources.is_empty() {
            String::new()
        } else {
            format!(" AND a.source IN ({})", sources.iter().map(|s| format!("'{}'", s.id())).collect::<Vec<_>>().join(","))
        };
        if !period.is_all() {
            source_sql += " AND COALESCE(a.precision, 3) > 0";
        }
        if let Some(start) = period.start() {
            source_sql += &format!(" AND a.published_at >= {start}");
        }
        if let Some(end) = period.end() {
            source_sql += &format!(" AND a.published_at < {end}");
        }
        if video_only {
            source_sql += " AND COALESCE(a.has_video, a.video) = 1";
        }
        // Parts of the Știrile ProTV site say nothing about the other outlets.
        let parts = subsites::including(&subsites);
        if !parts.is_empty() {
            let list = parts.iter().map(|id| format!("'{id}'")).collect::<Vec<_>>().join(",");
            source_sql += &format!(" AND (a.source <> 'protv' OR a.subsite_id IN ({list}))");
        }
        if parsed.is_empty() {
            let sql = format!("SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.is_noise = 0{source_sql} ORDER BY {order} LIMIT ?1 OFFSET ?2");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![limit as i64, offset as i64], Self::row_to_article)?;
            return Ok(rows.flatten().collect());
        }
        let mut found: Vec<Article> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // 1. FTS5 prefix / phrase match.
        let mut parts: Vec<String> = parsed.words.iter().map(|w| format!("{}*", fts_quote(w))).collect();
        parts.extend(parsed.phrases.iter().map(|p| fts_quote(p)));
        let mut expr = parts.join(" AND ");
        if let Some(col) = Self::column_for(mode) {
            expr = format!("{{{col}}} : ({expr})");
        }
        let sql = format!(
            "SELECT {ARTICLE_COLUMNS} FROM articles_fts f JOIN articles a ON a.rowid = f.rowid
             WHERE articles_fts MATCH ?1 AND a.is_noise = 0{source_sql} ORDER BY {order} LIMIT ?2"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(params![expr, want as i64], Self::row_to_article) {
                for a in rows.flatten() {
                    seen.insert(a.id.clone());
                    found.push(a);
                }
            }
        }

        // 2. Fragments from the middle of a word and 1–2 letters: the index's own word list says
        // which whole words hold them, so no article is ever scanned.
        if found.len() < want {
            if let Some(mut expr) = Self::fragment_expression(&conn, &parsed)? {
                if let Some(col) = Self::column_for(mode) {
                    expr = format!("{{{col}}} : ({expr})");
                }
                let mut stmt = conn.prepare(&sql)?;
                for a in stmt.query_map(params![expr, want as i64], Self::row_to_article)?.flatten() {
                    if seen.insert(a.id.clone()) {
                        found.push(a);
                    }
                }
            }
        }
        found.sort_by(|a, b| {
            let newest = b.published_at.cmp(&a.published_at).then_with(|| b.id.cmp(&a.id));
            if oldest_first { newest.reverse() } else { newest }
        });
        Ok(found.into_iter().skip(offset).take(limit).collect())
    }

    /// Archived articles published within [start, end) (exact-day archive, tier 3).
    pub fn between(&self, start: i64, end: i64, sources: &[Source]) -> Result<Vec<Article>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.published_at >= ?1 AND a.published_at < ?2 AND COALESCE(a.precision, 3) > 0
             ORDER BY a.published_at DESC LIMIT 3000"
        ))?;
        let rows = stmt.query_map(params![start, end], Self::row_to_article)?;
        Ok(rows.flatten().filter(|a| sources.is_empty() || sources.contains(&a.source)).collect())
    }

    // ---------- Archive days ----------

    /// The part of stirileprotv.ro a story belongs to, the copy a lost story was read from, and the
    /// past days already read whole. Nothing is removed.
    fn add_archive_columns(tx: &Connection) -> Result<()> {
        add_column(tx, "articles", "subsite_id", "TEXT")?;
        add_column(tx, "articles", "archived_copy_url", "TEXT")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS articles_subsite ON articles(subsite_id, published_at) WHERE subsite_id IS NOT NULL;
             CREATE TABLE IF NOT EXISTS archive_days (day TEXT NOT NULL, outlet TEXT NOT NULL, stories INTEGER NOT NULL, read INTEGER NOT NULL,
                PRIMARY KEY (day, outlet)) WITHOUT ROWID;",
        )?;
        let rows: Vec<(i64, String, i64, Option<i64>)> = tx
            .prepare("SELECT rowid, url, published_at, precision FROM articles WHERE source = 'protv'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .flatten()
            .collect();
        let first_exact = protv::first_exact_day().start();
        for (rowid, url, published, precision) in rows {
            if let Some(part) = subsites::of_url(&url) {
                tx.prepare_cached("UPDATE articles SET subsite_id = ?2 WHERE rowid = ?1")?.execute(params![rowid, part.id])?;
            }
            // Days of 2008–2010 were kept as if every story had appeared at midnight.
            let known = precision_from_i(precision).unwrap_or(Precision::Second);
            if published < first_exact && known > Precision::Unknown {
                let (at, precision) = protv::settled((published, known), &url).unwrap_or((published, Precision::Unknown));
                tx.prepare_cached("UPDATE articles SET published_at = ?2, precision = ?3 WHERE rowid = ?1")?.execute(params![rowid, at, precision as i64])?;
            }
        }
        Ok(())
    }

    /// What older versions had taken for a name, a date or a picture. Only that is removed, here and
    /// in the saved copies; the story's own page gives the real one.
    fn set_aside_mistaken(tx: &Connection) -> Result<()> {
        // "Data publicării: 26.05.2014 23:48" stands where Digi24's pages until 2020 have no reporter.
        const LABEL: &str = "LIKE 'Data publi%' OR author LIKE 'Data actuali%'";
        let signed: Vec<i64> = tx.prepare(&format!("SELECT rowid FROM articles WHERE author {LABEL}"))?.query_map([], |r| r.get(0))?.flatten().collect();
        for rowid in signed {
            tx.execute("UPDATE articles SET author = NULL WHERE rowid = ?1", params![rowid])?;
            Self::reindex(tx, rowid)?;
        }
        tx.execute_batch(&format!(
            "DELETE FROM enriched_authors WHERE author {LABEL};
             UPDATE library SET json = json_set(json, '$.author', NULL)
                WHERE json_extract(json, '$.author') LIKE 'Data publi%' OR json_extract(json, '$.author') LIKE 'Data actuali%';"
        ))?;
        // HotNews' desk stories were signed with their section, and Agerpres' with the agency alone
        // although a credit line names who wrote them: their pages are read again when next shown.
        let misread = |source: &str, author: &str| match source {
            "hotnews" => crate::author::is_section(author),
            _ => crate::author::is_desk(author),
        };
        let rows: Vec<(i64, String, String, String)> = tx
            .prepare("SELECT rowid, id, source, author FROM articles WHERE source IN ('hotnews', 'agerpres') AND author IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .flatten()
            .collect();
        for (rowid, id, source, author) in rows {
            if misread(&source, &author) {
                tx.prepare_cached("DELETE FROM enriched_authors WHERE id = ?1")?.execute(params![id])?;
                tx.prepare_cached("UPDATE articles SET author = NULL, author_checked_at = NULL WHERE rowid = ?1")?.execute(params![rowid])?;
                tx.prepare_cached("UPDATE library SET json = json_set(json, '$.author', NULL) WHERE id = ?1 AND json_extract(json, '$.author') = ?2")?
                    .execute(params![id, author])?;
                Self::reindex(tx, rowid)?;
            }
        }
        // Kanal D's files gave the day of the last edit, for half of the stories another day.
        tx.execute_batch(
            "UPDATE articles SET precision = 0 WHERE source = 'kanald' AND precision = 1;
             UPDATE library SET json = json_set(json, '$.precision', 'unknown')
                WHERE json_extract(json, '$.source') = 'kanald' AND json_extract(json, '$.precision') = 'day';",
        )?;
        // The cards HotNews shares for a story without a picture.
        for card in ["%/1200x630.%", "%/hotnews.jpg%"] {
            tx.execute("UPDATE articles SET image_url = NULL WHERE source = 'hotnews' AND image_url LIKE ?1", [card])?;
            tx.execute(
                "UPDATE library SET json = json_set(json, '$.imageUrl', NULL)
                    WHERE json_extract(json, '$.source') = 'hotnews' AND json_extract(json, '$.imageUrl') LIKE ?1",
                [card],
            )?;
        }
        Ok(())
    }

    /// Stories of one outlet on one Bucharest day, newest first.
    pub fn articles_on(&self, day: CalendarDay, source: Source) -> Result<Vec<Article>> {
        self.between(day.start(), day.next_start(), &[source])
    }

    /// The stories of a past day already read whole; None when it has to be asked for. A day is
    /// served from here only while the index still holds as many stories as the outlet gave, so a
    /// cleanup never makes a day look emptier than it was.
    pub fn archived_day(&self, day: CalendarDay, source: Source, now: i64) -> Result<Option<Vec<Article>>> {
        let known: Option<(i64, i64)> = self
            .conn()
            .query_row("SELECT stories, read FROM archive_days WHERE day = ?1 AND outlet = ?2", params![day.iso(), source.id()], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((stories, _)) = known.filter(|(_, read)| (0..ARCHIVE_DAY_LIFETIME_MS).contains(&(now - read))) else { return Ok(None) };
        let articles = self.articles_on(day, source)?;
        Ok((!articles.is_empty() && articles.len() as i64 >= stories).then_some(articles))
    }

    /// Remembers that an outlet gave everything it has for a day, once its stories are indexed.
    pub fn record_archive_day(&self, day: CalendarDay, source: Source, now: i64) -> Result<()> {
        let count = self.articles_on(day, source)?.len();
        if count > 0 {
            self.conn().execute("INSERT OR REPLACE INTO archive_days (day, outlet, stories, read) VALUES (?1, ?2, ?3, ?4)", params![day.iso(), source.id(), count as i64, now])?;
        }
        Ok(())
    }

    /// The day an indexed story was given turned out not to be known: it stays findable by its
    /// words, and leaves the day. An exact time is never touched.
    pub fn forget_day(&self, id: &str) -> Result<()> {
        self.conn().execute("UPDATE articles SET precision = 0 WHERE id = ?1 AND precision = 1", params![id])?;
        Ok(())
    }

    /// Which of these stories are indexed with a date of their own.
    pub fn dated_ids(&self, ids: &[String]) -> Result<HashSet<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT 1 FROM articles WHERE id = ?1 AND COALESCE(precision, 3) > 0")?;
        let mut known = HashSet::new();
        for id in ids {
            if stmt.exists(params![id])? {
                known.insert(id.clone());
            }
        }
        Ok(known)
    }

    /// How many indexed stories each part of the Știrile ProTV site has.
    pub fn subsite_counts(&self) -> Result<HashMap<String, i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT subsite_id, COUNT(*) FROM articles WHERE subsite_id IS NOT NULL GROUP BY subsite_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.flatten().collect())
    }

    pub fn article_count(&self) -> Result<i64> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))?)
    }

    // ---------- Authors & hydration write-back ----------

    /// Some(Some(name)) known, Some(None) checked without result (negative cache), None never checked.
    pub fn author(&self, id: &str) -> Result<Option<Option<String>>> {
        Ok(self.conn().query_row("SELECT author FROM enriched_authors WHERE id = ?1", params![id], |r| r.get(0)).optional()?)
    }

    /// Which of these pages were read before, and the byline found on each.
    pub fn known_authors(&self, ids: &[String]) -> Result<Vec<(String, Option<String>)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT author FROM enriched_authors WHERE id = ?1 AND checked_at > 0")?;
        let mut out = Vec::new();
        for id in ids {
            if let Some(author) = stmt.query_row(params![id], |r| r.get(0)).optional()? {
                out.push((id.clone(), author));
            }
        }
        Ok(out)
    }

    pub fn set_author(&self, id: &str, author: Option<&str>, now: i64) -> Result<()> {
        self.record_hydrated(id, author, None, now).map(|_| ())
    }

    /// Immediate write-back after hydrating an article page or opening it in the Reader: the
    /// byline goes to `enriched_authors` (negative cache included), `articles` and `articles_fts`;
    /// a verified publish date replaces an unverified or less precise one. Returns the updated row.
    pub fn record_hydrated(&self, id: &str, author: Option<&str>, published: Option<(i64, Precision)>, now: i64) -> Result<Option<Article>> {
        self.record_page(id, &Hydrated { author: author.map(str::to_string), published, ..Default::default() }, now)
    }

    /// Like [`Store::record_hydrated`], and also replaces a slug-derived placeholder headline
    /// (sitemap archives) with the real title, filling summary and thumbnail when missing.
    pub fn record_page(&self, id: &str, page: &Hydrated, now: i64) -> Result<Option<Article>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO enriched_authors (id, author, checked_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET author=COALESCE(excluded.author, enriched_authors.author), checked_at=excluded.checked_at",
            params![id, page.author, now],
        )?;
        let existing = tx
            .query_row("SELECT rowid, title, url FROM articles WHERE id = ?1", params![id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .optional()?;
        if let Some((rowid, title, url)) = existing {
            let written: Option<String> = tx.query_row("SELECT author FROM articles WHERE id = ?1", params![id], |r| r.get(0))?;
            // The desk never takes the place of a journalist known from their own page.
            let keeps = |name: &str| crate::author::is_desk(name) && written.as_deref().is_some_and(|w| !crate::author::is_desk(w));
            if let Some(name) = page.author.as_ref().filter(|n| !keeps(n)) {
                tx.execute("UPDATE articles SET author = ?2, author_checked_at = ?3 WHERE id = ?1", params![id, name, now])?;
            } else {
                tx.execute("UPDATE articles SET author_checked_at = ?2 WHERE id = ?1", params![id, now])?;
            }
            // A page's own date verifies an unknown one; a known date only takes the page's time on
            // the same day or an earlier one (an "updated" stamp never moves a story to a later day).
            let known = tx.query_row(&format!("SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.id = ?1"), params![id], Self::row_to_article)?;
            let mut dated = known.clone();
            if let Some((ms, precision)) = page.published {
                if !known.has_verified_date() || CalendarDay::containing(ms) <= CalendarDay::containing(known.published_at) {
                    (dated.published_at, dated.precision) = (ms, Some(precision));
                    dated.settle_date(known.published_at, known.precision, known.outlet_updated_at);
                }
            }
            dated.add_outlet_update(page.modified.filter(|m| *m <= now + 60_000));
            tx.execute(
                "UPDATE articles SET published_at = ?2, precision = ?3, outlet_updated_at = ?4 WHERE id = ?1",
                params![id, dated.published_at, precision_to_i(dated.precision), dated.outlet_updated_at],
            )?;
            if let Some(real) = page.title.as_deref().filter(|t| t.chars().count() > 8) {
                if title == title_from_slug(&url) {
                    tx.execute("UPDATE articles SET title = ?2 WHERE id = ?1", params![id, real])?;
                }
            }
            if let Some(summary) = page.summary.as_deref().filter(|t| !t.is_empty()) {
                tx.execute("UPDATE articles SET summary = ?2 WHERE id = ?1 AND summary = ''", params![id, summary])?;
            }
            if let Some(image) = page.image.as_deref().filter(|t| !t.is_empty()) {
                tx.execute("UPDATE articles SET image_url = ?2 WHERE id = ?1 AND image_url IS NULL", params![id, image])?;
            }
            if let Some(has_video) = page.has_video {
                tx.execute("UPDATE articles SET has_video = MAX(COALESCE(has_video, 0), ?2), video_duration = COALESCE(?3, video_duration) WHERE id = ?1", params![id, has_video, page.video_duration])?;
            }
            Self::reindex(&tx, rowid)?;
        }
        let row = tx.query_row(&format!("SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.id = ?1"), params![id], Self::row_to_article).optional()?;
        tx.commit()?;
        Ok(row)
    }

    /// Fills missing authors from the enrichment cache.
    pub fn apply_authors(&self, articles: &mut [Article]) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT author FROM enriched_authors WHERE id = ?1 AND author IS NOT NULL")?;
        for a in articles.iter_mut().filter(|a| a.author.is_none()) {
            if let Some(name) = stmt.query_row(params![a.id], |r| r.get::<_, String>(0)).optional()? {
                a.author = Some(name);
            }
        }
        Ok(())
    }

    /// Ids of `articles` whose page is worth reading: no author checked yet, no exact date or no
    /// picture. A
    /// page is read once for its byline and, when its date is still open, at most once an hour. The
    /// pages of old Știrile ProTV stories are not opened for what they do not say: a reporter before
    /// November 2020, an hour before 2011.
    pub fn needs_hydration(&self, articles: &[Article]) -> Vec<String> {
        const RETRY_MS: i64 = 3_600_000;
        let conn = self.conn();
        let mut stmt = match conn.prepare_cached("SELECT checked_at FROM enriched_authors WHERE id = ?1") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let now = now_ms();
        let lacks_time = |a: &Article, p: Precision| p == Precision::Unknown || (p == Precision::Day && protv::may_tell_the_time(a));
        articles
            .iter()
            .filter(|a| {
                let checked = stmt.query_row(params![a.id], |r| r.get::<_, i64>(0)).optional().ok().flatten();
                match (checked, a.precision.unwrap_or(Precision::Second)) {
                    (None, p) => (a.author.is_none() && !protv::is_unsigned(a)) || lacks_time(a, p) || a.is_bare() || a.image_url.is_none(),
                    (Some(at), p) if lacks_time(a, p) => now - at >= RETRY_MS,
                    _ => false,
                }
            })
            .map(|a| a.id.clone())
            .collect()
    }

    /// Articles in the archive still waiting for a byline check (background sweep), newest first.
    /// Old Știrile ProTV pages that name nobody are left out.
    pub fn unchecked_articles(&self, limit: usize, skip: &[Source]) -> Result<Vec<Article>> {
        let skipped = skip.iter().map(|s| format!("'{}'", s.id())).collect::<Vec<_>>().join(",");
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.author IS NULL AND a.author_checked_at IS NULL AND a.is_noise = 0
             AND a.source NOT IN ({skipped}) AND NOT (a.source = 'protv' AND a.published_at < ?2 AND COALESCE(a.precision, 3) > 0)
             AND a.id NOT IN (SELECT id FROM enriched_authors) ORDER BY a.published_at DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit as i64, protv::first_signed_day().start()], Self::row_to_article)?;
        Ok(rows.flatten().collect())
    }

    // ---------- Read state ----------

    pub fn set_read(&self, id: &str, read: bool, now: i64) -> Result<()> {
        {
            let conn = self.conn();
            if read {
                if conn.execute("UPDATE articles SET read_at = ?2 WHERE id = ?1", params![id, now])? == 0 {
                    // Opened from an old search result: read all the same, should it arrive later.
                    conn.execute("INSERT OR REPLACE INTO read_marks (id, read_at) VALUES (?1, ?2)", params![id, now])?;
                }
                note_change(&conn, Kind::Read, id, now)?;
            } else {
                let at = conn
                    .query_row("SELECT MAX(read_at) FROM (SELECT read_at FROM articles WHERE id = ?1 UNION ALL SELECT read_at FROM read_marks WHERE id = ?1)", params![id], |r| r.get(0))
                    .optional()?
                    .flatten();
                Self::unmark_read(&conn, id)?;
                note_deletion(&conn, Kind::Read, id, at, now)?;
            }
        }
        self.changed_by_person();
        Ok(())
    }

    pub(crate) fn unmark_read(conn: &Connection, id: &str) -> Result<()> {
        conn.execute("UPDATE articles SET read_at = NULL WHERE id = ?1", params![id])?;
        conn.execute("DELETE FROM read_marks WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn read_ids(&self, limit: usize) -> Result<HashSet<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT id, read_at FROM articles WHERE read_at IS NOT NULL UNION SELECT id, read_at FROM read_marks ORDER BY 2 DESC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit as i64], |r| r.get::<_, String>(0))?;
        Ok(rows.flatten().collect())
    }

    // ---------- Bodies ----------

    /// Stores the readable text of an opened article (searchable, cut to 60k characters).
    pub fn store_body(&self, id: &str, text: &str, now: i64) -> Result<()> {
        let conn = self.conn();
        let body: String = text.chars().take(BODY_MAX_CHARS).collect();
        let known: Option<(i64, Option<String>)> = conn.query_row("SELECT rowid, body_text FROM articles WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if let Some((rowid, old)) = known {
            if let Some(old) = old.filter(|old| crate::diff::is_meaningful(old, &body)) {
                conn.execute("UPDATE articles SET previous_body = ?2, body_updated_at = ?3 WHERE id = ?1", params![id, old, now])?;
            }
            conn.execute("UPDATE articles SET body_text = ?2, body_at = ?3 WHERE id = ?1", params![id, body, now])?;
            Self::reindex(&conn, rowid)?;
        }
        Ok(())
    }

    pub fn body(&self, id: &str) -> Result<Option<String>> {
        Ok(self.conn().query_row("SELECT body_text FROM articles WHERE id = ?1", params![id], |r| r.get(0)).optional()?.flatten())
    }

    fn strip_bodies(conn: &Connection, where_sql: &str, args: &[i64]) -> rusqlite::Result<usize> {
        let ids: Vec<i64> = {
            let mut stmt = conn.prepare(&format!("SELECT rowid FROM articles WHERE body_text IS NOT NULL AND {where_sql}"))?;
            let rows: Vec<i64> = stmt.query_map(params_from_iter(args.iter()), |r| r.get(0))?.flatten().collect();
            rows
        };
        for rowid in &ids {
            conn.execute("UPDATE articles SET body_text = NULL, body_at = NULL WHERE rowid = ?1", params![rowid])?;
            Self::reindex(conn, *rowid)?;
        }
        Ok(ids.len())
    }

    /// Rolling body cache: unsaved bodies older than 7 days, then everything beyond the newest 150.
    /// Saved articles keep their body permanently.
    pub fn prune_bodies(&self, now: i64) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let saved = "saved_at IS NULL AND id NOT IN (SELECT id FROM library WHERE shelf = 'saved')";
        let mut n = Self::strip_bodies(&tx, &format!("{saved} AND body_at < ?1"), &[now - BODY_TTL_MS])?;
        n += Self::strip_bodies(
            &tx,
            &format!("{saved} AND rowid NOT IN (SELECT rowid FROM articles WHERE body_text IS NOT NULL AND {saved} ORDER BY body_at DESC LIMIT ?1)"),
            &[BODY_MAX_UNSAVED],
        )?;
        // Earlier versions follow the same rule.
        tx.execute(
            &format!(
                "UPDATE articles SET previous_body = NULL, body_updated_at = NULL WHERE previous_body IS NOT NULL AND {saved} AND (body_updated_at < ?1
                 OR rowid NOT IN (SELECT rowid FROM articles WHERE previous_body IS NOT NULL AND {saved} ORDER BY body_updated_at DESC LIMIT ?2))"
            ),
            params![now - BODY_TTL_MS, BODY_MAX_UNSAVED],
        )?;
        tx.commit()?;
        Ok(n)
    }

    // ---------- Disk usage & maintenance ----------

    /// Database + WAL + SHM bytes on disk (for in-memory stores: page count × page size).
    pub fn file_bytes(&self) -> u64 {
        match &self.path {
            Some(p) => {
                let size = |ext: &str| std::fs::metadata(format!("{}{ext}", p.display())).map(|m| m.len()).unwrap_or(0);
                size("") + size("-wal") + size("-shm")
            }
            None => {
                let conn = self.conn();
                let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap_or(0);
                let size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap_or(0);
                (pages * size) as u64
            }
        }
    }

    pub fn index_stats(&self) -> IndexStats {
        let file_bytes = self.file_bytes();
        let conn = self.conn();
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let mut per_source = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT source, COUNT(*) FROM articles GROUP BY source") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
                per_source.extend(rows.flatten());
            }
        }
        let fts_bytes = conn
            .query_row("SELECT COALESCE(SUM(pgsize), 0) FROM dbstat WHERE name LIKE 'articles_fts%'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as u64;
        IndexStats {
            file_bytes,
            fts_bytes,
            articles: count("SELECT COUNT(*) FROM articles"),
            with_body: count("SELECT COUNT(*) FROM articles WHERE body_text IS NOT NULL"),
            saved: count("SELECT COUNT(*) FROM library WHERE shelf = 'saved'"),
            per_source,
        }
    }

    /// Last write of a cleanup pass: folds the WAL back, truncates it and gives freed pages back
    /// to the file system so it really shrinks on disk.
    pub fn compact(&self) {
        let conn = self.conn();
        let _ = conn.execute_batch("INSERT INTO articles_fts(articles_fts) VALUES('optimize');");
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        // Every step of incremental_vacuum frees one page: walk the whole statement.
        if let Ok(mut stmt) = conn.prepare("PRAGMA incremental_vacuum") {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(_)) = rows.next() {}
            }
        }
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    /// Drops unsaved rows beyond [`MAX_ARTICLES`] (oldest first).
    pub fn prune(&self) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))?;
        let n = if count > MAX_ARTICLES { Self::delete_oldest(&tx, count - MAX_ARTICLES)? } else { 0 };
        tx.commit()?;
        Ok(n)
    }

    /// Brings the database under `max_bytes`: strips unsaved bodies first, then deletes the oldest
    /// unsaved articles in chunks until it fits. Saved articles, settings and the library are
    /// never touched.
    pub fn enforce_cap(&self, max_bytes: u64, now: i64) -> CapReport {
        let mut report = CapReport::default();
        self.compact();
        if self.file_bytes() <= max_bytes {
            return report;
        }
        {
            let mut conn = self.conn();
            let tx = conn.transaction();
            if let Ok(tx) = tx {
                let saved = "saved_at IS NULL AND id NOT IN (SELECT id FROM library WHERE shelf = 'saved')";
                report.bodies_stripped = Self::strip_bodies(&tx, saved, &[]).unwrap_or(0);
                let _ = tx.execute(&format!("UPDATE articles SET previous_body = NULL, body_updated_at = NULL WHERE previous_body IS NOT NULL AND {saved}"), []);
                let _ = tx.commit();
            }
        }
        let _ = now;
        self.compact();
        for _ in 0..40 {
            if self.file_bytes() <= max_bytes {
                break;
            }
            let removed = {
                let mut conn = self.conn();
                let Ok(tx) = conn.transaction() else { break };
                let total: i64 = tx.query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0)).unwrap_or(0);
                let n = Self::delete_oldest(&tx, (total / 10).max(200)).unwrap_or(0);
                let _ = tx.commit();
                n
            };
            report.rows_deleted += removed;
            self.compact();
            if removed == 0 {
                break;
            }
        }
        report
    }

    // ---------- Library ----------

    pub fn add(&self, shelf: Shelf, article: &Article, now: i64) -> Result<()> {
        {
            let conn = self.conn();
            Self::put_on_shelf(&conn, shelf, article, now)?;
            Self::trim_shelf(&conn, shelf)?;
            note_change(&conn, shelf.kind(), &article.id, now)?;
        }
        self.changed_by_person();
        Ok(())
    }

    fn put_on_shelf(conn: &Connection, shelf: Shelf, article: &Article, at: i64) -> Result<()> {
        conn.execute(
            "INSERT INTO library (shelf, id, json, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(shelf, id) DO UPDATE SET json=excluded.json, at=excluded.at",
            params![shelf.key(), article.id, serde_json::to_string(article)?, at],
        )?;
        if shelf == Shelf::Saved {
            conn.execute("UPDATE articles SET saved_at = ?2 WHERE id = ?1", params![article.id, at])?;
        }
        Ok(())
    }

    pub(crate) fn trim_shelf(conn: &Connection, shelf: Shelf) -> Result<()> {
        conn.execute(
            "DELETE FROM library WHERE shelf = ?1 AND id IN (SELECT id FROM library WHERE shelf = ?1 ORDER BY at DESC LIMIT -1 OFFSET ?2)",
            params![shelf.key(), shelf.cap()],
        )?;
        Ok(())
    }

    /// An entry from a backup or another computer: on its shelf, and in the search index like any
    /// story found here.
    pub(crate) fn write_library(conn: &Connection, shelf: Shelf, a: &Article, at: i64) -> Result<()> {
        conn.execute(
            "INSERT OR IGNORE INTO articles (id, source, title, summary, url, image_url, published_at, category, is_noise, author, video, precision,
                outlet_updated_at, has_video, video_duration, seen_at, subsite_id, archived_copy_url)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            params![
                a.id,
                a.source.id(),
                a.title,
                a.summary,
                a.url,
                a.image_url,
                a.published_at,
                a.category.id(),
                a.is_noise,
                a.author,
                a.video,
                precision_to_i(a.precision),
                a.outlet_updated_at,
                a.has_video,
                a.video_duration,
                at,
                subsites::of_article(a).map(|p| p.id),
                a.archived_copy_url
            ],
        )?;
        Self::put_on_shelf(conn, shelf, a, at)?;
        if let Some(author) = &a.author {
            conn.execute(
                "INSERT INTO enriched_authors (id, author, checked_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET author = excluded.author WHERE enriched_authors.author IS NULL",
                params![a.id, author, at],
            )?;
        }
        let rowid: i64 = conn.query_row("SELECT rowid FROM articles WHERE id = ?1", params![a.id], |r| r.get(0))?;
        Ok(Self::reindex(conn, rowid)?)
    }

    /// The text of a saved article, read at `at`, searchable at once.
    pub(crate) fn write_offline_copy(conn: &Connection, a: &Article, content: &ExtractedArticle, at: i64) -> Result<()> {
        conn.execute("UPDATE library SET content = ?2, content_at = ?3 WHERE shelf = 'saved' AND id = ?1", params![a.id, serde_json::to_string(content)?, at])?;
        let body: String = content.blocks.iter().filter_map(Block::text).collect::<Vec<_>>().join("\n").chars().take(BODY_MAX_CHARS).collect();
        conn.execute("UPDATE articles SET body_text = ?2, body_at = ?3 WHERE id = ?1 AND body_text IS NULL", params![a.id, body, at])?;
        let rowid: Option<i64> = conn.query_row("SELECT rowid FROM articles WHERE id = ?1", params![a.id], |r| r.get(0)).optional()?;
        rowid.map_or(Ok(()), |rowid| Ok(Self::reindex(conn, rowid)?))
    }

    /// The offline copy of a saved article (nothing is stored for the others).
    pub fn save_content(&self, id: &str, content: &ExtractedArticle) -> Result<()> {
        // Read again and unchanged: it keeps the time it was first read.
        let changed = self.conn().execute(
            "UPDATE library SET content = ?2, content_at = ?3 WHERE shelf = 'saved' AND id = ?1 AND content IS NOT ?2",
            params![id, serde_json::to_string(content)?, now_ms()],
        )?;
        if changed > 0 {
            self.changed_by_person();
        }
        Ok(())
    }

    /// The text kept on this computer, for when the page cannot be read: a saved article's copy,
    /// else the plain text of an article opened lately.
    pub fn offline_copy(&self, id: &str) -> Result<Option<ExtractedArticle>> {
        let conn = self.conn();
        let saved: Option<String> = conn.query_row("SELECT content FROM library WHERE shelf = 'saved' AND id = ?1", params![id], |r| r.get(0)).optional()?.flatten();
        if let Some(content) = saved.and_then(|json| serde_json::from_str(&json).ok()) {
            return Ok(Some(content));
        }
        let row = conn
            .query_row("SELECT title, author, image_url, body_text, archived_copy_url FROM articles WHERE id = ?1 AND body_text IS NOT NULL", params![id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?))
            })
            .optional()?;
        Ok(row.map(|(title, author, lead_image, body, archived_copy_url)| ExtractedArticle {
            title,
            author,
            published_at: None,
            lead_image,
            blocks: body.lines().filter(|l| !l.trim().is_empty()).map(|l| Block::Paragraph { text: l.trim().to_string() }).collect(),
            gallery: Vec::new(),
            video: None,
            method: ExtractionMethod::SourceRules,
            published_precision: None,
            archived_copy_url,
        }))
    }

    pub fn remove(&self, shelf: Shelf, id: &str) -> Result<()> {
        {
            let conn = self.conn();
            let at: Option<i64> = conn.query_row("SELECT at FROM library WHERE shelf = ?1 AND id = ?2", params![shelf.key(), id], |r| r.get(0)).optional()?;
            if at.is_none() {
                return Ok(());
            }
            Self::take_off_shelf(&conn, shelf, id)?;
            note_deletion(&conn, shelf.kind(), id, at, now_ms())?;
        }
        self.changed_by_person();
        Ok(())
    }

    pub(crate) fn take_off_shelf(conn: &Connection, shelf: Shelf, id: &str) -> Result<()> {
        conn.execute("DELETE FROM library WHERE shelf = ?1 AND id = ?2", params![shelf.key(), id])?;
        if shelf == Shelf::Saved {
            conn.execute("UPDATE articles SET saved_at = NULL WHERE id = ?1", params![id])?;
        }
        Ok(())
    }

    pub fn clear(&self, shelf: Shelf) -> Result<()> {
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let entries: Vec<(String, i64)> = tx.prepare("SELECT id, at FROM library WHERE shelf = ?1")?.query_map(params![shelf.key()], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
            for (id, at) in &entries {
                Self::take_off_shelf(&tx, shelf, id)?;
                note_deletion(&tx, shelf.kind(), id, Some(*at), now_ms())?;
            }
            if shelf == Shelf::History {
                Self::write_setting(&tx, HISTORY_CLEARED_KEY, &now_ms().to_string())?;
            }
            tx.commit()?;
        }
        self.changed_by_person();
        Ok(())
    }

    pub fn list(&self, shelf: Shelf) -> Result<Vec<Article>> {
        Ok(self.list_with_time(shelf)?.into_iter().map(|(a, _)| a).collect())
    }

    /// Shelf entries with the time they were saved / read.
    pub fn list_with_time(&self, shelf: Shelf) -> Result<Vec<(Article, i64)>> {
        let (mut articles, times): (Vec<Article>, Vec<i64>) = {
            let conn = self.conn();
            let mut stmt = conn.prepare_cached("SELECT json, at FROM library WHERE shelf = ?1 ORDER BY at DESC")?;
            let rows = stmt.query_map(params![shelf.key()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            rows.flatten().filter_map(|(j, at)| serde_json::from_str::<Article>(&j).ok().map(|a| (a, at))).unzip()
        };
        // Times corrected and edits found since the story was saved.
        self.apply_known(&mut articles)?;
        Ok(articles.into_iter().zip(times).collect())
    }

    pub fn contains(&self, shelf: Shelf, id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row("SELECT 1 FROM library WHERE shelf = ?1 AND id = ?2", params![shelf.key(), id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    // ---------- Settings & meta ----------

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Self::read_setting(&self.conn(), key)
    }

    pub(crate) fn read_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
        Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let is_shared = write_shared_setting(&self.conn(), key, value, now_ms())?;
        if is_shared {
            self.changed_by_person();
        }
        Ok(())
    }

    pub(crate) fn write_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
        conn.execute("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
        Ok(())
    }

    pub fn meta_i64(&self, key: &str) -> Option<i64> {
        self.conn().query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get::<_, String>(0)).optional().ok().flatten().and_then(|v| v.parse().ok())
    }

    pub fn set_meta_i64(&self, key: &str, value: i64) {
        let _ = self.conn().execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value.to_string()],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn article(id: &str, title: &str, at: i64) -> Article {
        Article {
            id: id.into(),
            source: Source::Hotnews,
            title: title.into(),
            summary: "Rezumat".into(),
            url: format!("https://hotnews.ro/{id}"),
            image_url: None,
            published_at: at,
            category: Category::Politica,
            is_noise: false,
            author: None,
            video: false,
            precision: None,
            previous_title: None,
            previous_summary: None,
            content_updated_at: None, outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        }
    }

    fn up(store: &Store, list: &[Article]) {
        let mut v = list.to_vec();
        store.upsert_articles(&mut v).unwrap();
    }

    #[test]
    fn all_time_diacritic_insensitive_local_search() {
        let store = Store::in_memory().unwrap();
        up(&store, &[article("a", "Klaus Iohannis la Iași", 1_000), article("b", "Bugetul pe 2019", 1_500_000_000_000), article("c", "Altceva", 3)]);
        let found = store.search("iasi IOHAN", MatchMode::All, &[], 50, 0).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "a");
        assert_eq!(store.search("bugetul", MatchMode::Title, &[], 50, 0).unwrap().len(), 1, "no date cutoff");
        assert!(store.search("bugetul", MatchMode::All, &[Source::Digi24], 50, 0).unwrap().is_empty());
        assert_eq!(store.between(0, 2_000, &[]).unwrap().len(), 2);
    }

    #[test]
    fn legacy_cedillas_phrases_substrings_and_short_letters() {
        let store = Store::in_memory().unwrap();
        up(&store, &[article("a", "Ședința Guvernului la Iași", 5), article("b", "Ţara în alertă", 4)]);
        assert_eq!(store.search("ŞEDINŢA", MatchMode::All, &[], 10, 0).unwrap().len(), 1, "legacy ş/ţ fold");
        assert_eq!(store.search("\"guvernului la\"", MatchMode::All, &[], 10, 0).unwrap().len(), 1, "phrase");
        assert_eq!(store.search("vernului", MatchMode::All, &[], 10, 0).unwrap().len(), 1, "mid-word substring");
        assert_eq!(store.search("i", MatchMode::All, &[], 10, 0).unwrap().len(), 2, "one letter anywhere");
        assert_eq!(store.search("ia", MatchMode::All, &[], 10, 0).unwrap().len(), 1, "two letters: only Iași");
        assert_eq!(store.search("tara alerta", MatchMode::All, &[], 10, 0).unwrap()[0].id, "b", "multi-word AND");
        assert!(store.search("guvern alerta", MatchMode::All, &[], 10, 0).unwrap().is_empty());
        // LIMIT / OFFSET are applied in SQL.
        let many: Vec<Article> = (0..30).map(|i| article(&format!("n{i}"), "Inundații în țară", 100 + i)).collect();
        up(&store, &many);
        let page1 = store.search("inundatii", MatchMode::All, &[], 10, 0).unwrap();
        let page2 = store.search("inundatii", MatchMode::All, &[], 10, 10).unwrap();
        assert_eq!((page1.len(), page2.len()), (10, 10));
        assert!(page1[9].published_at > page2[0].published_at);
    }

    #[test]
    fn author_and_title_modes_search_their_own_column() {
        let store = Store::in_memory().unwrap();
        let mut a = article("a", "Gaz rusesc", 1);
        a.author = Some("Andreea Groza".into());
        up(&store, &[a, article("b", "Andreea la Marea Neagră", 2)]);
        assert_eq!(store.search("andreea", MatchMode::Author, &[], 10, 0).unwrap().len(), 1);
        assert_eq!(store.search("andreea", MatchMode::Title, &[], 10, 0).unwrap().len(), 1);
        assert_eq!(store.search("andreea", MatchMode::All, &[], 10, 0).unwrap().len(), 2);
    }

    #[test]
    fn authors_persist_negative_cache_and_reach_fts() {
        let store = Store::in_memory().unwrap();
        let a = article("a", "Titlu", 1);
        up(&store, std::slice::from_ref(&a));
        assert_eq!(store.author("a").unwrap(), None);
        store.set_author("a", Some("Ana Pop"), 5).unwrap();
        store.set_author("a", None, 6).unwrap();
        assert_eq!(store.author("a").unwrap(), Some(Some("Ana Pop".into())));
        up(&store, std::slice::from_ref(&a));
        let hit = &store.search("pop", MatchMode::Author, &[], 5, 0).unwrap()[0];
        assert_eq!(hit.author.as_deref(), Some("Ana Pop"), "author written to articles + articles_fts");
        let mut list = [a];
        store.apply_authors(&mut list).unwrap();
        assert_eq!(list[0].author.as_deref(), Some("Ana Pop"));
        store.set_author("b", None, 1).unwrap();
        assert_eq!(store.author("b").unwrap(), Some(None));
    }

    #[test]
    fn hydration_writes_back_the_verified_date_and_never_regresses() {
        let store = Store::in_memory().unwrap();
        let mut a = article("a", "Titlu", 10_000);
        a.precision = Some(Precision::Unknown);
        up(&store, &[a.clone()]);
        assert_eq!(store.needs_hydration(&[a.clone()]), vec!["a".to_string()]);
        let row = store.record_hydrated("a", Some("Ion Ionescu"), Some((777_000, Precision::Second)), 99).unwrap().unwrap();
        assert_eq!((row.published_at, row.precision, row.author.as_deref()), (777_000, Some(Precision::Second), Some("Ion Ionescu")));
        assert!(store.needs_hydration(&[row]).is_empty());
        // A later unknown-date refresh from a listing card must not overwrite the verified date.
        let mut again = a.clone();
        again.published_at = 999_999_999;
        up(&store, &[again.clone()]);
        let kept = store.get("a").unwrap().unwrap();
        assert_eq!((kept.published_at, kept.precision), (777_000, Some(Precision::Second)));
        // between() ignores undated rows.
        let mut u = article("u", "Fără dată", 5_000);
        u.precision = Some(Precision::Unknown);
        up(&store, &[u]);
        assert_eq!(store.between(0, 10_000, &[]).unwrap().len(), 0);
    }

    #[test]
    fn actualizat_revisions_are_tracked_and_noise_ignored() {
        let store = Store::in_memory().unwrap();
        up(&store, &[article("a", "Explozie la Belgrad: 3 răniți", 10)]);
        let mut same = vec![article("a", "Explozie la  Belgrad:  3 răniți ", 10)];
        assert_eq!(store.upsert_articles_at(&mut same, 100).unwrap(), 0, "whitespace is not an edit");
        let mut edited = vec![article("a", "UPDATE Explozie la Belgrad: 7 răniți", 10)];
        assert_eq!(store.upsert_articles_at(&mut edited, 200).unwrap(), 1);
        assert_eq!(edited[0].previous_title.as_deref(), Some("Explozie la Belgrad: 3 răniți"));
        assert_eq!(edited[0].content_updated_at, Some(200));
        // The badge survives a later feed refresh that carries no revision info.
        let mut refresh = vec![article("a", "UPDATE Explozie la Belgrad: 7 răniți", 10)];
        store.upsert_articles_at(&mut refresh, 300).unwrap();
        let row = store.get("a").unwrap().unwrap();
        assert_eq!((row.previous_title.as_deref(), row.content_updated_at), (Some("Explozie la Belgrad: 3 răniți"), Some(200)));
        assert!(row.is_updated());
        // A sitemap slug title replaced by the real headline is hydration, not a revision.
        let slug_title = crate::text::title_from_slug("https://hotnews.ro/b");
        up(&store, &[article("b", &slug_title, 1)]);
        let mut real = vec![article("b", "Titlul real al articolului", 1)];
        assert_eq!(store.upsert_articles_at(&mut real, 400).unwrap(), 0);
        // Listed again by a sitemap that only gives its address and day, it keeps what is known.
        let mut bare = article("b", &slug_title, 1);
        (bare.summary, bare.image_url, bare.precision) = (String::new(), None, Some(Precision::Day));
        let known = store.get("b").unwrap().unwrap();
        assert_eq!(store.upsert_articles_at(&mut [bare], 500).unwrap(), 0);
        assert_eq!(store.get("b").unwrap().unwrap(), known);
    }

    #[test]
    fn hydration_replaces_sitemap_slug_titles_with_the_real_headline() {
        let store = Store::in_memory().unwrap();
        let slug_title = crate::text::title_from_slug("https://hotnews.ro/b");
        let mut a = article("b", &slug_title, 5_000);
        a.precision = Some(Precision::Day);
        up(&store, &[a.clone()]);
        assert_eq!(store.needs_hydration(&[a]), vec!["b".to_string()], "day-only precision needs the exact time");
        let page = Hydrated {
            author: Some("Ana Pop".into()),
            published: Some((1234, Precision::Second)),
            title: Some("Titlul real al știrii".into()),
            summary: Some("Rezumat real".into()),
            image: Some("https://x.ro/i.jpg".into()),
            ..Default::default()
        };
        let row = store.record_page("b", &page, 9).unwrap().unwrap();
        assert_eq!((row.title.as_str(), row.published_at, row.image_url.as_deref()), ("Titlul real al știrii", 1234, Some("https://x.ro/i.jpg")));
        assert_eq!(store.search("titlul real", MatchMode::Title, &[], 5, 0).unwrap().len(), 1, "FTS updated with the real title");
        // A real (non-placeholder) headline is never overwritten by hydration.
        let again = Hydrated { title: Some("Alt titlu complet diferit".into()), ..Default::default() };
        assert_eq!(store.record_page("b", &again, 10).unwrap().unwrap().title, "Titlul real al știrii");
    }

    #[test]
    fn read_state_and_bodies_with_rolling_cache() {
        let store = Store::in_memory().unwrap();
        let day = 24 * 3600 * 1000;
        let list: Vec<Article> = (0..160).map(|i| article(&format!("a{i}"), &format!("Titlu {i}"), i)).collect();
        up(&store, &list);
        store.set_read("a1", true, 5).unwrap();
        assert!(store.read_ids(10).unwrap().contains("a1"));
        store.set_read("a1", false, 6).unwrap();
        assert!(store.read_ids(10).unwrap().is_empty());
        for (i, a) in list.iter().enumerate() {
            store.store_body(&a.id, &format!("Corp unic {i} pământ"), 10 * day + i as i64).unwrap();
        }
        assert_eq!(store.search("pamant", MatchMode::All, &[], 5, 0).unwrap().len(), 5, "body is searchable");
        store.add(Shelf::Saved, &list[0], 11 * day).unwrap();
        // Rolling cache: newest 150 unsaved bodies survive, the saved one is permanent.
        let stripped = store.prune_bodies(11 * day).unwrap();
        assert_eq!(stripped, 9, "160 - 150 newest, minus the saved one");
        assert!(store.body("a0").unwrap().is_some(), "saved body is permanent");
        assert!(store.body("a1").unwrap().is_none());
        // Seven days later every unsaved body expires.
        store.prune_bodies(30 * day).unwrap();
        assert!(store.body("a159").unwrap().is_none());
        assert!(store.body("a0").unwrap().is_some());
    }

    #[test]
    fn storage_cap_deletes_oldest_unsaved_but_never_saved_rows() {
        let dir = std::env::temp_dir().join(format!("newsro-store-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir.join("t.sqlite")).unwrap();
        let list: Vec<Article> = (0..3000).map(|i| article(&format!("x{i}"), &format!("Un titlu destul de lung numărul {i} despre guvern și buget"), i)).collect();
        up(&store, &list);
        store.add(Shelf::Saved, &list[0], 1).unwrap();
        store.set_setting("keep", "me").unwrap();
        let before = store.file_bytes();
        let report = store.enforce_cap(before / 3, 10);
        assert!(report.rows_deleted > 0);
        assert!(store.file_bytes() < before, "file shrinks (WAL truncated, incremental vacuum)");
        assert!(store.get("x0").unwrap().is_some(), "oldest row is saved, so it is protected");
        assert_eq!(store.setting("keep").unwrap().as_deref(), Some("me"));
        assert!(store.contains(Shelf::Saved, "x0").unwrap());
        let stats = store.index_stats();
        assert!(stats.articles < 3000 && stats.saved == 1);
        assert_eq!(stats.per_source.get("hotnews").copied().unwrap_or(0), stats.articles);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn library_saved_and_history() {
        let store = Store::in_memory().unwrap();
        store.add(Shelf::Saved, &article("a", "A", 1), 10).unwrap();
        store.add(Shelf::Saved, &article("b", "B", 1), 20).unwrap();
        store.add(Shelf::History, &article("a", "A", 1), 30).unwrap();
        assert_eq!(store.list(Shelf::Saved).unwrap().iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert!(store.contains(Shelf::Saved, "a").unwrap());
        store.remove(Shelf::Saved, "a").unwrap();
        assert!(!store.contains(Shelf::Saved, "a").unwrap());
        store.clear(Shelf::History).unwrap();
        assert!(store.list(Shelf::History).unwrap().is_empty());
        store.set_setting("readerSize", "20").unwrap();
        assert_eq!(store.setting("readerSize").unwrap().as_deref(), Some("20"));
    }

    fn dump(store: &Store) -> (i64, i64) {
        let conn = store.conn();
        let one = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        (one("SELECT total_changes()"), one("SELECT seen_at FROM articles WHERE id = 'a'"))
    }

    #[test]
    fn a_refresh_writes_nothing_for_stories_that_did_not_change() {
        const T: i64 = 1_798_000_000_000;
        let store = Store::in_memory().unwrap();
        let mut list = [article("a", "Guvernul a aprobat bugetul pe 2027", T)];
        store.upsert_articles_at(&mut list, T).unwrap();
        let before = dump(&store);
        store.upsert_articles_at(&mut [article("a", "Guvernul a aprobat bugetul pe 2027", T)], T + 60_000).unwrap();
        assert_eq!(dump(&store), before);
        // "Found again" is still noted, a few times a day.
        store.upsert_articles_at(&mut [article("a", "Guvernul a aprobat bugetul pe 2027", T)], T + SEEN_AGAIN_MS).unwrap();
        assert_eq!(dump(&store).1, T + SEEN_AGAIN_MS);
        // A new picture or byline still arrives, and the byline can be searched.
        let mut better = article("a", "Guvernul a aprobat bugetul pe 2027", T);
        better.image_url = Some("https://hotnews.ro/a.jpg".into());
        better.author = Some("Ana Pop".into());
        store.upsert_articles_at(&mut [better], T + 120_000).unwrap();
        assert_eq!(store.search("ana pop", MatchMode::Author, &[], 5, 0).unwrap()[0].image_url.as_deref(), Some("https://hotnews.ro/a.jpg"));
        // The copy without them does not take them away, on screen either.
        let mut poorer = [article("a", "Guvernul a aprobat bugetul pe 2027", T)];
        store.upsert_articles_at(&mut poorer, T + 180_000).unwrap();
        assert_eq!((poorer[0].author.as_deref(), poorer[0].image_url.is_some()), (Some("Ana Pop"), true));
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("newsro-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_damaged_database_is_set_aside_and_the_persons_own_things_come_back() {
        let dir = folder("damaged");
        let path = dir.join("newsro.sqlite");
        {
            let store = Store::open(&path).unwrap();
            let saved = article("a", "Un articol salvat", 5);
            up(&store, std::slice::from_ref(&saved));
            store.add(Shelf::Saved, &saved, 7).unwrap();
            store.set_setting("theme", "dark").unwrap();
            store.compact();
        }
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[..16].fill(0);
        std::fs::write(&path, &bytes).unwrap();
        assert!(Store::open(&path).is_err());
        let opened = Store::open_or_recover(&path, 42).unwrap();
        let copy = opened.damaged_copy.unwrap();
        assert!(copy.exists() && copy.to_string_lossy().ends_with(".deteriorat-42"));
        up(&opened.store, &[article("b", "După reparare", 9)]);
        assert_eq!(opened.store.article_count().unwrap(), 1);
        // A healthy file is opened as it is.
        drop(opened.store);
        assert!(Store::open_or_recover(&path, 43).unwrap().damaged_copy.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_a_damaged_database_still_gives_is_carried_over() {
        let dir = folder("salvage");
        let old = dir.join("old.sqlite");
        {
            let store = Store::open(&old).unwrap();
            let saved = article("a", "Un articol salvat", 5);
            up(&store, std::slice::from_ref(&saved));
            store.add(Shelf::Saved, &saved, 7).unwrap();
            store.set_setting("theme", "dark").unwrap();
            store.conn().execute("INSERT INTO read_marks (id, read_at) VALUES ('x', 3)", []).unwrap();
        }
        let store = Store::open(&dir.join("new.sqlite")).unwrap();
        store.salvage(&old);
        assert_eq!(store.list(Shelf::Saved).unwrap()[0].title, "Un articol salvat");
        assert_eq!(store.setting("theme").unwrap().as_deref(), Some("dark"));
        assert!(store.read_ids(10).unwrap().contains("x"));
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_old_file_is_made_shrinkable_without_mixing_up_its_search_index() {
        let dir = folder("vacuum");
        let path = dir.join("newsro.sqlite");
        {
            // As written before the database could shrink: rows deleted, numbers with gaps.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE filler (x)").unwrap();
            let store = Store { conn: Mutex::new(conn), path: Some(path.clone()), observer: Mutex::default() };
            store.migrate(0).unwrap();
            up(&store, &[article("a", "Prima", 1), article("b", "Cutremur la Vrancea", 2), article("c", "Alegeri la Cluj", 3)]);
            store.conn().execute_batch("DELETE FROM articles_fts WHERE rowid = 1; DELETE FROM articles WHERE id = 'a'").unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.search("cutremur", MatchMode::All, &[], 5, 0).unwrap()[0].id, "b");
        assert_eq!(store.search("alegeri", MatchMode::All, &[], 5, 0).unwrap()[0].id, "c");
        assert_eq!(store.search("prima", MatchMode::All, &[], 5, 0).unwrap().len(), 0);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_source_from_a_newer_version_is_left_out_not_renamed() {
        let store = Store::in_memory().unwrap();
        up(&store, &[article("a", "Prima știre", 1), article("b", "A doua știre", 2)]);
        store.conn().execute("UPDATE articles SET source = 'altceva' WHERE id = 'a'", []).unwrap();
        let ids: Vec<String> = store.between(0, 10, &[]).unwrap().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["b"]);
    }

    #[test]
    fn query_parser_splits_words_and_quoted_phrases() {
        let q = ParsedQuery::parse("guvern \"Ședința CCR\" iași");
        assert_eq!(q.words, vec!["guvern", "iasi"]);
        assert_eq!(q.phrases, vec!["sedinta ccr"]);
    }
}
