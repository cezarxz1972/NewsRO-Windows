//! "Dosare": a saved query, journalist or source + category filter pinned in the sidebar. Evaluated
//! only inside the local SQLite index, so a folder never touches the network.

use rusqlite::{params, params_from_iter, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::model::{Article, Category, Source};
use crate::dates::now_ms;
use crate::store::{Result, Store, ARTICLE_COLUMNS};
use crate::sync::Kind;
use crate::sync_store::{note_change, note_deletion};
use crate::text::fold;

/// Unread matches of the last 7 days count towards the badge.
pub const UNREAD_WINDOW_MS: i64 = 7 * 24 * 3_600_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Folder {
    pub id: String,
    pub name: String,
    /// Words (prefix match), `"exact phrases"` and `OR` / `SAU` between alternatives.
    pub query: String,
    pub author: Option<String>,
    /// Source ids; empty = every source.
    pub sources: Vec<String>,
    /// Category ids; empty = every category.
    pub categories: Vec<String>,
    pub created_at: i64,
    pub sort_order: i64,
}

impl Folder {
    /// Nothing to filter on: it would list the whole index, so it cannot be saved.
    pub fn is_empty(&self) -> bool {
        self.filter().is_none()
    }

    pub fn suggested_name(&self) -> String {
        let query = self.query.trim();
        if !query.is_empty() {
            return crate::text::truncate(query, 40);
        }
        if let Some(author) = self.author.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            return format!("Autor: {author}");
        }
        let sources: Vec<&str> = self.sources.iter().filter_map(|s| Source::from_id(s)).map(Source::display_name).collect();
        if !sources.is_empty() {
            return sources.join(", ");
        }
        let categories: Vec<&str> = self.categories.iter().map(|c| Category::from_id(c).display_name()).collect();
        if categories.is_empty() { "Dosar nou".into() } else { categories.join(", ") }
    }

    /// WHERE clause over `articles a` and its values.
    fn filter(&self) -> Option<(String, Vec<String>)> {
        let mut clauses = Vec::new();
        let mut values = Vec::new();
        if let Some(expression) = fts_expression(&self.query) {
            clauses.push("a.rowid IN (SELECT rowid FROM articles_fts WHERE articles_fts MATCH ?)".to_string());
            values.push(expression);
        }
        let author = fold(self.author.as_deref().unwrap_or(""));
        if !author.is_empty() {
            clauses.push("a.rowid IN (SELECT rowid FROM articles_fts WHERE author_norm LIKE ?)".into());
            values.push(format!("%{author}%"));
        }
        for (column, list) in [("source", &self.sources), ("category", &self.categories)] {
            if !list.is_empty() {
                clauses.push(format!("a.{column} IN ({})", vec!["?"; list.len()].join(",")));
                values.extend(list.iter().cloned());
            }
        }
        (!clauses.is_empty()).then(|| (format!("a.is_noise = 0 AND {}", clauses.join(" AND ")), values))
    }
}

/// OR-groups of AND-ed prefixes and phrases over headline, summary and byline. Every value is a
/// quoted FTS5 string of `[a-z0-9 ]`, so typed text can never inject FTS5 syntax.
fn fts_expression(query: &str) -> Option<String> {
    let is_quote = |c: char| "\"„”“".contains(c);
    let mut groups: Vec<Vec<String>> = vec![Vec::new()];
    let mut rest = query.trim_start();
    while let Some(first) = rest.chars().next() {
        let last = groups.last_mut().unwrap();
        if is_quote(first) {
            let inner = &rest[first.len_utf8()..];
            let end = inner.find(is_quote).unwrap_or(inner.len());
            let phrase = fold(&inner[..end]);
            if !phrase.is_empty() {
                last.push(format!("\"{phrase}\""));
            }
            rest = inner[end..].strip_prefix(is_quote).unwrap_or("");
        } else {
            let end = rest.find(|c: char| c.is_whitespace() || is_quote(c)).unwrap_or(rest.len());
            let word = &rest[..end];
            if matches!(word, "OR" | "SAU" | "|") {
                if !last.is_empty() {
                    groups.push(Vec::new());
                }
            } else {
                last.extend(fold(word).split(' ').filter(|w| !w.is_empty()).map(|w| format!("\"{w}\"*")));
            }
            rest = &rest[end..];
        }
        rest = rest.trim_start();
    }
    let groups: Vec<String> = groups.into_iter().filter(|g| !g.is_empty()).map(|g| format!("({})", g.join(" AND "))).collect();
    (!groups.is_empty()).then(|| format!("{{title_norm summary_norm author_norm}} : ({})", groups.join(" OR ")))
}

impl Store {
    pub fn folders(&self) -> Result<Vec<Folder>> {
        Self::read_folders(&self.conn())
    }

    pub(crate) fn read_folders(conn: &rusqlite::Connection) -> Result<Vec<Folder>> {
        let mut stmt = conn.prepare("SELECT id, name, query, author, sources, categories, created_at, sort_order FROM smart_folders ORDER BY sort_order, created_at, id")?;
        let rows = stmt.query_map([], |r| {
            let list = |i: usize| -> rusqlite::Result<Vec<String>> { Ok(serde_json::from_str(&r.get::<_, String>(i)?).unwrap_or_default()) };
            Ok(Folder {
                id: r.get(0)?,
                name: r.get(1)?,
                query: r.get(2)?,
                author: r.get(3)?,
                sources: list(4)?,
                categories: list(5)?,
                created_at: r.get(6)?,
                sort_order: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn folder(&self, id: &str) -> Result<Option<Folder>> {
        Ok(self.folders()?.into_iter().find(|f| f.id == id))
    }

    /// Inserts (empty id: a new folder at the end) or updates; returns what was stored.
    pub fn put_folder(&self, mut f: Folder, now: i64) -> Result<Folder> {
        f.name = f.name.trim().to_string();
        f.query = f.query.trim().to_string();
        f.author = f.author.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
        if f.name.is_empty() {
            f.name = f.suggested_name();
        }
        let conn = self.conn();
        if f.id.is_empty() {
            f.sort_order = conn.query_row("SELECT COALESCE(MAX(sort_order), -1) + 1 FROM smart_folders", [], |r| r.get(0))?;
            f.id = format!("{now}-{}", f.sort_order);
            f.created_at = now;
        }
        Self::write_folder(&conn, &f)?;
        note_change(&conn, Kind::Folder, &f.id, now)?;
        drop(conn);
        self.changed_by_person();
        Ok(f)
    }

    pub(crate) fn write_folder(conn: &rusqlite::Connection, f: &Folder) -> Result<()> {
        conn.execute(
            "INSERT INTO smart_folders (id, name, query, author, sources, categories, created_at, sort_order) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, query=excluded.query, author=excluded.author, sources=excluded.sources, categories=excluded.categories",
            params![f.id, f.name, f.query, f.author, serde_json::to_string(&f.sources)?, serde_json::to_string(&f.categories)?, f.created_at, f.sort_order],
        )?;
        Ok(())
    }

    pub fn delete_folder(&self, id: &str) -> Result<()> {
        {
            let conn = self.conn();
            let created = conn.query_row("SELECT created_at FROM smart_folders WHERE id = ?1", params![id], |r| r.get(0)).optional()?;
            conn.execute("DELETE FROM smart_folders WHERE id = ?1", params![id])?;
            note_deletion(&conn, Kind::Folder, id, created, now_ms())?;
        }
        self.changed_by_person();
        Ok(())
    }

    /// One page of the folder, newest first, from the whole local index.
    pub fn folder_articles(&self, folder: &Folder, limit: usize, offset: usize) -> Result<Vec<Article>> {
        let Some((filter, values)) = folder.filter() else { return Ok(Vec::new()) };
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {ARTICLE_COLUMNS} FROM articles a WHERE {filter} ORDER BY a.published_at DESC, a.id DESC LIMIT {limit} OFFSET {offset}"))?;
        let rows = stmt.query_map(params_from_iter(values), Self::row_to_article)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn folder_count(&self, folder: &Folder) -> Result<i64> {
        let Some((filter, values)) = folder.filter() else { return Ok(0) };
        Ok(self.conn().query_row(&format!("SELECT COUNT(*) FROM articles a WHERE {filter}"), params_from_iter(values), |r| r.get(0)).optional()?.unwrap_or(0))
    }

    pub fn folder_unread(&self, folder: &Folder, now: i64) -> Result<i64> {
        let Some((filter, values)) = folder.filter() else { return Ok(0) };
        let since = now - UNREAD_WINDOW_MS;
        let sql = format!("SELECT COUNT(*) FROM articles a WHERE {filter} AND a.read_at IS NULL AND a.published_at >= {since}");
        Ok(self.conn().query_row(&sql, params_from_iter(values), |r| r.get(0))?)
    }

    /// "Marchează toate ca citite": the unread matches behind the badge. Returns their ids.
    pub fn mark_folder_read(&self, folder: &Folder, now: i64) -> Result<Vec<String>> {
        let Some((filter, values)) = folder.filter() else { return Ok(Vec::new()) };
        let since = now - UNREAD_WINDOW_MS;
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("UPDATE articles AS a SET read_at = {now} WHERE {filter} AND a.read_at IS NULL AND a.published_at >= {since} RETURNING id"))?;
        let ids: Vec<String> = stmt.query_map(params_from_iter(values), |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        for id in &ids {
            note_change(&conn, Kind::Read, id, now)?;
        }
        drop(stmt);
        drop(conn);
        if !ids.is_empty() {
            self.changed_by_person();
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{make_article, ArticleInput};

    fn article(n: i64, title: &str, source: Source, author: Option<&str>) -> Article {
        make_article(ArticleInput {
            url: &format!("https://hotnews.ro/articol-{n}"),
            title: title.into(),
            summary: String::new(),
            image_url: None,
            published_at: n,
            source,
            raw_category: Some("Politică"),
            author: author.map(str::to_string),
        })
    }

    fn folder(query: &str) -> Folder {
        Folder { query: query.into(), ..Default::default() }
    }

    #[test]
    fn queries_match_prefixes_phrases_and_alternatives() {
        let store = Store::in_memory().unwrap();
        let mut list = [
            article(1, "Klaus Iohannis pleacă la Bruxelles", Source::Hotnews, Some("Ana Pop")),
            article(2, "Ministerul Sănătății cumpără vaccinuri", Source::Digi24, None),
            article(3, "Sănătatea la control, spune ministerul", Source::Digi24, Some("Ion Ionescu")),
            article(4, "Spitale noi în Iași", Source::Hotnews, None),
        ];
        store.upsert_articles(&mut list).unwrap();
        let found = |f: &Folder| store.folder_articles(f, 10, 0).unwrap().iter().map(|a| a.published_at).collect::<Vec<_>>();
        assert_eq!(found(&folder("iohan")), [1]);
        assert_eq!(found(&folder("„Ministerul Sănătății” OR spitale")), [4, 2]);
        assert_eq!(found(&folder("\"ministerul sanatatii\" SAU \"klaus iohannis\"")), [2, 1]);
        assert_eq!(found(&folder("sanatat minister")), [3, 2]);
        assert_eq!(found(&folder("\" ) OR * NEAR( \"")), Vec::<i64>::new(), "syntax is never interpreted");
        assert_eq!(found(&Folder { author: Some("ionescu".into()), ..Default::default() }), [3]);
        assert_eq!(found(&Folder { sources: vec!["hotnews".into()], ..Default::default() }), [4, 1]);
        assert_eq!(found(&Folder { sources: vec!["hotnews".into()], ..folder("spitale") }), [4]);
        assert!(folder("  ").is_empty() && found(&folder("")).is_empty());
        assert_eq!(store.folder_count(&folder("sanatat")).unwrap(), 2);
    }

    #[test]
    fn saved_edited_counted_and_marked_read() {
        let store = Store::in_memory().unwrap();
        let mut list = [article(1000, "Guvernul decide", Source::Hotnews, None), article(2000, "Guvernul amână", Source::Digi24, None)];
        store.upsert_articles(&mut list).unwrap();
        let mut f = store.put_folder(folder(" guvern "), 3000).unwrap();
        assert_eq!((f.name.as_str(), f.sort_order), ("guvern", 0));
        f.name = "Guvernul".into();
        store.put_folder(f.clone(), 4000).unwrap();
        assert_eq!(store.put_folder(folder("altul"), 3000).unwrap().sort_order, 1);
        assert_eq!(store.folders().unwrap().len(), 2);
        assert_eq!(store.folder(&f.id).unwrap().unwrap().name, "Guvernul");
        store.set_read(&list[0].id, true, 5).unwrap();
        assert_eq!(store.folder_unread(&f, 5000).unwrap(), 1);
        assert_eq!(store.folder_unread(&f, 5000 + UNREAD_WINDOW_MS).unwrap(), 0, "old news never counts");
        assert_eq!(store.mark_folder_read(&f, 5000).unwrap(), [list[1].id.clone()]);
        assert_eq!(store.folder_unread(&f, 5000).unwrap(), 0);
        store.delete_folder(&f.id).unwrap();
        assert_eq!(store.folders().unwrap().len(), 1);
    }
}
