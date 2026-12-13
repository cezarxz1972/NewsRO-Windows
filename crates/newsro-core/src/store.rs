//! SQLite persistence (bundled SQLite): every article ever seen (for all-time local search),
//! enriched authors, the reading library (saved + history) and small settings.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

use crate::model::{Article, Category, Source};
use crate::search::{matches, MatchMode};
use crate::text::fold;

pub struct Store {
    conn: Mutex<Connection>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Rows kept in the local article cache (newest first); ~25 MB on disk at most.
const MAX_ARTICLES: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    Saved,
    History,
}

impl Shelf {
    fn key(self) -> &'static str {
        match self {
            Shelf::Saved => "saved",
            Shelf::History => "history",
        }
    }
    fn cap(self) -> i64 {
        match self {
            Shelf::Saved => 1000,
            Shelf::History => 300,
        }
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        // Small page cache and no mmap: the store must not grow the app's working set.
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-1024; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;
             CREATE TABLE IF NOT EXISTS articles (
                id TEXT PRIMARY KEY, source TEXT NOT NULL, title TEXT NOT NULL, summary TEXT NOT NULL, url TEXT NOT NULL,
                image_url TEXT, published_at INTEGER NOT NULL, category TEXT NOT NULL, is_noise INTEGER NOT NULL,
                author TEXT, video INTEGER NOT NULL, folded TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS articles_published ON articles(published_at DESC);
             CREATE TABLE IF NOT EXISTS authors (id TEXT PRIMARY KEY, author TEXT, checked_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS library (shelf TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, at INTEGER NOT NULL,
                PRIMARY KEY (shelf, id));
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        Ok(Store { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Inserts or refreshes articles; a known author is never replaced by a missing one.
    pub fn upsert_articles(&self, articles: &[Article]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO articles (id, source, title, summary, url, image_url, published_at, category, is_noise, author, video, folded)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title,
                    summary=CASE WHEN excluded.summary <> '' THEN excluded.summary ELSE articles.summary END,
                    image_url=COALESCE(excluded.image_url, articles.image_url),
                    author=COALESCE(excluded.author, articles.author),
                    published_at=MIN(articles.published_at, excluded.published_at),
                    folded=excluded.folded",
            )?;
            for a in articles {
                let folded = fold(&format!("{} {} {}", a.title, a.summary, a.author.as_deref().unwrap_or("")));
                stmt.execute(params![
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
                    folded
                ])?;
            }
        }
        tx.execute(
            "DELETE FROM articles WHERE id IN (SELECT id FROM articles ORDER BY published_at DESC LIMIT -1 OFFSET ?1)",
            params![MAX_ARTICLES],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn row_to_article(row: &rusqlite::Row) -> rusqlite::Result<Article> {
        let source: String = row.get(1)?;
        let category: String = row.get(7)?;
        Ok(Article {
            id: row.get(0)?,
            source: Source::from_id(&source).unwrap_or(Source::Digi24),
            title: row.get(2)?,
            summary: row.get(3)?,
            url: row.get(4)?,
            image_url: row.get(5)?,
            published_at: row.get(6)?,
            category: Category::from_id(&category),
            is_noise: row.get(8)?,
            author: row.get(9)?,
            video: row.get(10)?,
            precision: None,
        })
    }

    /// Diacritic-insensitive search over everything ever cached (no date cutoff).
    pub fn search(&self, query: &str, mode: MatchMode, sources: &[Source], limit: usize) -> Result<Vec<Article>> {
        let terms = crate::search::terms(query);
        let Some(longest) = terms.iter().max_by_key(|t| t.len()) else { return Ok(Vec::new()) };
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, source, title, summary, url, image_url, published_at, category, is_noise, author, video
             FROM articles WHERE folded LIKE ?1 ESCAPE '\\' ORDER BY published_at DESC LIMIT 2000",
        )?;
        let pattern = format!("%{}%", longest.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let rows = stmt.query_map(params![pattern], Self::row_to_article)?;
        let mut out = Vec::new();
        for a in rows.flatten() {
            if (sources.is_empty() || sources.contains(&a.source)) && !a.is_noise && matches(&a, query, mode) {
                out.push(a);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Cached articles published within [start, end) (exact-day archive from the local cache).
    pub fn between(&self, start: i64, end: i64, sources: &[Source]) -> Result<Vec<Article>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, source, title, summary, url, image_url, published_at, category, is_noise, author, video
             FROM articles WHERE published_at >= ?1 AND published_at < ?2 ORDER BY published_at DESC LIMIT 3000",
        )?;
        let rows = stmt.query_map(params![start, end], Self::row_to_article)?;
        Ok(rows.flatten().filter(|a| sources.is_empty() || sources.contains(&a.source)).collect())
    }

    pub fn article_count(&self) -> Result<i64> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM articles", [], |r| r.get(0))?)
    }

    // ---------- Authors ----------

    /// Some(Some(name)) known, Some(None) checked without result, None never checked.
    pub fn author(&self, id: &str) -> Result<Option<Option<String>>> {
        Ok(self.conn().query_row("SELECT author FROM authors WHERE id = ?1", params![id], |r| r.get(0)).optional()?)
    }

    pub fn set_author(&self, id: &str, author: Option<&str>, now: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO authors (id, author, checked_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET author=COALESCE(excluded.author, authors.author), checked_at=excluded.checked_at",
            params![id, author, now],
        )?;
        if let Some(name) = author {
            conn.execute("UPDATE articles SET author = ?2 WHERE id = ?1", params![id, name])?;
        }
        Ok(())
    }

    /// Fills missing authors from the enrichment cache.
    pub fn apply_authors(&self, articles: &mut [Article]) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT author FROM authors WHERE id = ?1 AND author IS NOT NULL")?;
        for a in articles.iter_mut().filter(|a| a.author.is_none()) {
            if let Some(name) = stmt.query_row(params![a.id], |r| r.get::<_, String>(0)).optional()? {
                a.author = Some(name);
            }
        }
        Ok(())
    }

    // ---------- Library ----------

    pub fn add(&self, shelf: Shelf, article: &Article, now: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO library (shelf, id, json, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(shelf, id) DO UPDATE SET json=excluded.json, at=excluded.at",
            params![shelf.key(), article.id, serde_json::to_string(article)?, now],
        )?;
        conn.execute(
            "DELETE FROM library WHERE shelf = ?1 AND id IN (SELECT id FROM library WHERE shelf = ?1 ORDER BY at DESC LIMIT -1 OFFSET ?2)",
            params![shelf.key(), shelf.cap()],
        )?;
        Ok(())
    }

    pub fn remove(&self, shelf: Shelf, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM library WHERE shelf = ?1 AND id = ?2", params![shelf.key(), id])?;
        Ok(())
    }

    pub fn clear(&self, shelf: Shelf) -> Result<()> {
        self.conn().execute("DELETE FROM library WHERE shelf = ?1", params![shelf.key()])?;
        Ok(())
    }

    pub fn list(&self, shelf: Shelf) -> Result<Vec<Article>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT json FROM library WHERE shelf = ?1 ORDER BY at DESC")?;
        let rows = stmt.query_map(params![shelf.key()], |r| r.get::<_, String>(0))?;
        Ok(rows.flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }

    pub fn contains(&self, shelf: Shelf, id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row("SELECT 1 FROM library WHERE shelf = ?1 AND id = ?2", params![shelf.key(), id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    // ---------- Settings ----------

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn().query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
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
        }
    }

    #[test]
    fn all_time_diacritic_insensitive_local_search() {
        let store = Store::in_memory().unwrap();
        store
            .upsert_articles(&[article("a", "Klaus Iohannis la Iași", 1_000), article("b", "Bugetul pe 2019", 1_500_000_000_000), article("c", "Altceva", 3)])
            .unwrap();
        let found = store.search("iasi IOHAN", MatchMode::All, &[], 50).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "a");
        assert_eq!(store.search("bugetul", MatchMode::Title, &[], 50).unwrap().len(), 1, "no date cutoff");
        assert!(store.search("bugetul", MatchMode::All, &[Source::Digi24], 50).unwrap().is_empty());
        assert_eq!(store.between(0, 2_000, &[]).unwrap().len(), 2);
    }

    #[test]
    fn authors_persist_and_are_never_lost() {
        let store = Store::in_memory().unwrap();
        let mut a = article("a", "Titlu", 1);
        store.upsert_articles(&[a.clone()]).unwrap();
        assert_eq!(store.author("a").unwrap(), None);
        store.set_author("a", Some("Ana Pop"), 5).unwrap();
        store.set_author("a", None, 6).unwrap();
        assert_eq!(store.author("a").unwrap(), Some(Some("Ana Pop".into())));
        store.upsert_articles(&[a.clone()]).unwrap();
        assert_eq!(store.search("titlu", MatchMode::All, &[], 5).unwrap()[0].author.as_deref(), Some("Ana Pop"));
        let mut list = [a.clone()];
        store.apply_authors(&mut list).unwrap();
        assert_eq!(list[0].author.as_deref(), Some("Ana Pop"));
        a.author = Some("Ion".into());
        store.set_author("b", None, 1).unwrap();
        assert_eq!(store.author("b").unwrap(), Some(None));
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
}
