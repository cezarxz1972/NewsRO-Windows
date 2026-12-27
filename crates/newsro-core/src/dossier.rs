//! „Dosar: [Nume]": what the local archive holds about one person, institution or place, from the
//! `article_entities` index. Extraction is incremental: `articles.entities_v` is NULL for a new or
//! edited row, and [`Store::index_entities`] works through those in small batches, newest first.

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

use crate::citation::escape_markdown;
use crate::dates::{now_ms, CalendarDay};
use crate::entities::{entities, phrase_key, EntityType, NamedEntity};
use crate::model::{Article, Source};
use crate::quotes::{self, Quote};
use crate::revisions;
use crate::store::{Filter, Result, Store, ARTICLE_COLUMNS};
use crate::text::{collapse_whitespace, counted, fold, title_from_slug};
use crate::timeline::{self, Timeline};

const ARTICLE_LIMIT: usize = 200;
const QUOTE_LIMIT: usize = 40;
/// Rows read per batch: a few milliseconds of work each time.
const BATCH: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Outlet {
    pub source: Source,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Statement {
    pub quote: Quote,
    pub article: Article,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dossier {
    pub entity: NamedEntity,
    pub type_label: &'static str,
    /// All indexed articles that name it (`articles` holds the newest 200).
    pub total: usize,
    /// "12 dec 2026 – 21 dec 2026", or one day.
    pub span: String,
    /// Most coverage first.
    pub outlets: Vec<Outlet>,
    /// Newest first.
    pub articles: Vec<Article>,
    pub quotes: Vec<Statement>,
}

fn day(ms: i64) -> String {
    CalendarDay::containing(ms).query_text()
}

fn is_speaker(speaker: &str, entity: &NamedEntity) -> bool {
    let speaker = fold(speaker);
    let words: Vec<&str> = speaker.split(' ').filter(|w| !w.is_empty()).collect();
    let name: Vec<&str> = entity.norm.split(' ').collect();
    match (entity.kind, words.as_slice()) {
        (_, []) => false,
        // Another person with the same surname is not this one.
        (EntityType::Person, [.., last]) if last != name.last().unwrap_or(&"") => false,
        (EntityType::Person, [_]) => true,
        (EntityType::Person, [first, .., before, _]) => *first == name[0] || name.contains(before),
        (EntityType::Person, [first, _]) => name.contains(first),
        _ => speaker == entity.norm || phrase_key(&speaker) == phrase_key(&entity.norm),
    }
}

/// Quotes in one article whose speaker is this entity. Headlines quote too.
fn statements(entity: &NamedEntity, article: &Article, body: Option<&str>) -> Vec<Quote> {
    if entity.kind == EntityType::Location {
        return Vec::new();
    }
    let lines = body.unwrap_or("").lines().chain([article.title.as_str(), article.summary.as_str()]);
    lines.flat_map(quotes::from_text).filter(|q| q.speaker.as_deref().is_some_and(|s| is_speaker(s, entity))).collect()
}

fn entity_of(row: &Row) -> rusqlite::Result<NamedEntity> {
    let kind: String = row.get(2)?;
    Ok(NamedEntity { norm: row.get(0)?, display: row.get(1)?, kind: EntityType::from_id(&kind).unwrap_or(EntityType::Person) })
}

impl Store {
    /// Extracts the entities of the next rows that need it. Returns how many were processed (0 =
    /// nothing left).
    pub fn index_entities(&self) -> Result<usize> {
        type Pending = (i64, String, String, String, bool, Option<String>);
        // The names are found without holding the database.
        let rows: Vec<Pending> = {
            let conn = self.conn();
            let mut stmt = conn.prepare_cached(
                "SELECT rowid, title, summary, url, is_noise, body_text FROM articles WHERE entities_v IS NULL ORDER BY published_at DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![BATCH as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let found: Vec<Vec<NamedEntity>> = rows
            .iter()
            .map(|(_, title, summary, url, is_noise, body)| {
                if *is_noise || *title == title_from_slug(url) { Vec::new() } else { entities(title, summary, body.as_deref()) }
            })
            .collect();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for ((rowid, title, summary, _, _, body), found) in rows.iter().zip(found) {
            // Edited meanwhile: read again next time.
            let same = tx.execute(
                "UPDATE articles SET entities_v = 1 WHERE rowid = ?1 AND title = ?2 AND summary = ?3 AND body_text IS ?4",
                params![rowid, title, summary, body],
            )?;
            if same == 0 {
                continue;
            }
            tx.execute("DELETE FROM article_entities WHERE article_id = ?1", params![rowid])?;
            for e in found {
                tx.execute(
                    "INSERT OR REPLACE INTO article_entities (article_id, entity_norm, entity_display, entity_type) VALUES (?1, ?2, ?3, ?4)",
                    params![rowid, e.norm, e.display, e.kind.id()],
                )?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// People and institutions of an article that also appear elsewhere in the archive (a dossier
    /// with one article says nothing new), most prominent first, at most eight.
    pub fn article_dossiers(&self, title: &str, summary: &str, body: Option<&str>) -> Result<Vec<NamedEntity>> {
        let mut found = entities(title, summary, body);
        found.retain(|e| e.kind != EntityType::Location);
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT COUNT(*) FROM article_entities WHERE entity_norm = ?1")?;
        found.retain(|e| stmt.query_row(params![e.norm], |r| r.get::<_, i64>(0)).unwrap_or(0) >= 2);
        found.truncate(8);
        Ok(found)
    }

    /// The entity a search or topic names: an exact key, or a person's surname ("bolojan"), the
    /// most covered first. None when fewer than two articles name it.
    pub fn matching_entity(&self, text: &str) -> Result<Option<NamedEntity>> {
        const COLUMNS: &str = "SELECT entity_norm, entity_display, entity_type FROM article_entities";
        let word = fold(text);
        if word.is_empty() {
            return Ok(None);
        }
        // The same spelling rules as extraction: "Ministerului Sănătății" finds the ministry.
        let direct = entities(text, "", None).into_iter().next().map(|e| e.norm);
        let conn = self.conn();
        for norm in direct.iter().chain([&word]) {
            let sql = format!("{COLUMNS} WHERE entity_norm = ?1 GROUP BY entity_type HAVING COUNT(*) >= 2 ORDER BY COUNT(*) DESC LIMIT 1");
            if let Some(found) = conn.query_row(&sql, params![norm], entity_of).optional()? {
                return Ok(Some(found));
            }
        }
        if word.len() < 4 || word.contains(' ') {
            return Ok(None);
        }
        let sql = format!(
            "{COLUMNS} WHERE entity_type = 'person' AND entity_norm LIKE ?1 GROUP BY entity_norm HAVING COUNT(*) >= 2 ORDER BY COUNT(*) DESC LIMIT 1"
        );
        Ok(conn.query_row(&sql, params![format!("% {word}")], entity_of).optional()?)
    }

    /// Everything stored about one entity.
    pub fn dossier(&self, norm: &str) -> Result<Option<Dossier>> {
        let conn = self.conn();
        let entity = conn
            .query_row(
                "SELECT entity_norm, entity_display, entity_type FROM article_entities WHERE entity_norm = ?1
                 GROUP BY entity_display, entity_type ORDER BY COUNT(*) DESC LIMIT 1",
                params![norm],
                entity_of,
            )
            .optional()?;
        let Some(entity) = entity else { return Ok(None) };
        const NAMED: &str = "FROM article_entities e JOIN articles a ON a.rowid = e.article_id WHERE e.entity_norm = ?1";
        let mut stmt = conn.prepare(&format!("SELECT a.source, COUNT(*), MIN(a.published_at), MAX(a.published_at) {NAMED} GROUP BY a.source ORDER BY COUNT(*) DESC, a.source"))?;
        let counts: Vec<(String, i64, i64, i64)> =
            stmt.query_map(params![norm], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        let (Some(first), Some(last)) = (counts.iter().map(|c| c.2).min(), counts.iter().map(|c| c.3).max()) else { return Ok(None) };
        let outlets = counts.iter().filter_map(|c| Source::from_id(&c.0).map(|source| Outlet { source, count: c.1 as usize })).collect();
        let mut stmt = conn.prepare(&format!("SELECT {ARTICLE_COLUMNS}, a.body_text {NAMED} ORDER BY a.published_at DESC, a.id LIMIT {ARTICLE_LIMIT}"))?;
        let body_column = ARTICLE_COLUMNS.split(',').count();
        let mut rows = stmt.query(params![norm])?;
        let (mut articles, mut said, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
        while let Some(row) = rows.next()? {
            let Ok(article) = Self::row_to_article(row) else { continue };
            if said.len() < QUOTE_LIMIT {
                let body: Option<String> = row.get(body_column)?;
                let new = statements(&entity, &article, body.as_deref()).into_iter().filter(|q| seen.insert(revisions::key(&q.text)));
                said.extend(new.map(|quote| Statement { quote, article: article.clone() }));
            }
            articles.push(article);
        }
        said.truncate(QUOTE_LIMIT);
        let (first, last) = (day(first), day(last));
        Ok(Some(Dossier {
            type_label: entity.kind.label(),
            entity,
            total: counts.iter().map(|c| c.1 as usize).sum(),
            span: if first == last { last } else { format!("{first} – {last}") },
            outlets,
            articles,
            quotes: said,
        }))
    }

    /// The timeline of an open article's core topic (it is always part of its own timeline). When
    /// more stories match than fit, those closest to it in time are kept: the timeline of a story
    /// from 2012 is about 2012.
    pub fn topic_timeline(&self, article: &Article) -> Result<Timeline> {
        let mut articles = Vec::new();
        if let Some(expression) = timeline::match_expression(&timeline::keywords(&article.title)) {
            let conn = self.conn();
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {ARTICLE_COLUMNS} FROM articles_fts f JOIN articles a ON a.rowid = f.rowid
                 WHERE articles_fts MATCH ?1 AND a.is_noise = 0 ORDER BY abs(a.published_at - ?2) LIMIT ?3"
            ))?;
            let moment = if article.has_verified_date() { article.published_at } else { now_ms() };
            let rows = stmt.query_map(params![format!("{{title_norm summary_norm}} : ({expression})"), moment, timeline::LIMIT as i64], Self::row_to_article)?;
            articles = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        }
        let is_truncated = articles.len() >= timeline::LIMIT;
        if !articles.iter().any(|a| a.id == article.id) {
            articles.push(article.clone());
        }
        Ok(timeline::build(&articles, is_truncated))
    }

    /// The timeline of a typed search, with its filters. When more stories match than fit, it
    /// begins with the first ones in the order asked for.
    pub fn search_timeline(&self, query: &str, filter: &Filter) -> Result<Timeline> {
        let articles = self.search_filtered(query, filter, timeline::LIMIT, 0)?;
        Ok(timeline::build(&articles, articles.len() >= timeline::LIMIT))
    }
}

impl Dossier {
    /// The dossier as Markdown, ready to paste into a document.
    pub fn markdown(&self, now: i64) -> String {
        let escape = |t: &str| escape_markdown(&collapse_whitespace(t));
        let mut out = format!(
            "# Dosar: {}\n\n{} · {} · {}\n\n_Exportat din NewsRO la {}._\n",
            escape(&self.entity.display),
            self.type_label,
            counted(self.total, "articol", "articole"),
            self.span,
            day(now)
        );
        if !self.quotes.is_empty() {
            out += "\n## Declarații & Citate atribuite\n";
        }
        for Statement { quote, article } in &self.quotes {
            out += &format!(
                "\n> „{}”\n>\n> — {}, [{}]({}), {}\n",
                escape(&quote.text),
                escape(quote.speaker.as_deref().unwrap_or(&self.entity.display)),
                article.source.display_name(),
                article.url,
                day(article.published_at)
            );
        }
        out += "\n## Acoperire pe redacții\n\n| Redacție | Articole |\n| --- | ---: |\n";
        for o in &self.outlets {
            out += &format!("| {} | {} |\n", escape(o.source.display_name()), o.count);
        }
        out += "\n## Cronologie articole\n";
        let mut current = String::new();
        for a in &self.articles {
            let on = day(a.published_at);
            if on != current {
                out += &format!("\n### {on}\n\n");
                current = on;
            }
            out += &format!("- [{}]({}) · {}\n", escape(&a.title), a.url, a.source.display_name());
        }
        if self.total > self.articles.len() {
            out += &format!("\n_Sunt afișate cele mai noi {} din {}._\n", self.articles.len(), counted(self.total, "articol", "articole"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;

    const HOUR: i64 = 3_600_000;

    fn store(articles: &mut [Article]) -> Store {
        let store = Store::in_memory().unwrap();
        store.upsert_articles(articles).unwrap();
        while store.index_entities().unwrap() > 0 {}
        store
    }

    fn mentions(store: &Store) -> i64 {
        store.conn().query_row("SELECT COUNT(*) FROM article_entities WHERE entity_norm = 'ilie bolojan'", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn edits_are_read_again_and_removed_articles_leave_nothing() {
        let mut articles: Vec<Article> = (0..60).map(|i| sample(&format!("Ilie Bolojan, la ședința numărul {i}"), Source::Digi24, 1_797_400_000_000 - i * HOUR)).collect();
        let store = store(&mut articles);
        assert_eq!(mentions(&store), 60);
        articles[0].title = "Simona Halep a câștigat finala turneului de la Cluj".into();
        store.upsert_articles(&mut articles[..1]).unwrap();
        assert_eq!(store.index_entities().unwrap(), 1);
        assert_eq!(mentions(&store), 59);
        store.conn().execute("DELETE FROM articles WHERE id = ?1", params![articles[1].id]).unwrap();
        assert_eq!(mentions(&store), 58);
        // Its text arrived: read again; dropping an old text is not an edit.
        store.store_body(&articles[2].id, "Un text despre Ilie Bolojan.", 5).unwrap();
        assert_eq!(store.index_entities().unwrap(), 1);
        store.prune_bodies(i64::MAX / 2).unwrap();
        assert_eq!(store.index_entities().unwrap(), 0);
    }

    #[test]
    fn a_dossier_has_totals_outlets_and_attributed_quotes() {
        let now = 1_797_400_000_000;
        let mut articles = vec![
            sample("Bolojan, despre pensii", Source::Digi24, now - 30 * HOUR),
            sample("Ilie Bolojan, vizită la Cluj", Source::Digi24, now - 2 * HOUR),
            sample("Ilie Bolojan: „Nu vom crește taxele în anul următor”", Source::Protv, now - HOUR),
            sample("Simona Halep, la Cluj", Source::Protv, now - HOUR),
        ];
        articles[0].summary = "Premierul Ilie Bolojan a vorbit la Guvern.".into();
        let store = store(&mut articles);
        let text = "„Pensiile vor fi plătite la timp, avem banii necesari”, a declarat Ilie Bolojan.\n„Aceasta este o altă poveste, spusă de altcineva”, a declarat Sorin Grindeanu.";
        store.store_body(&articles[0].id, text, now).unwrap();
        while store.index_entities().unwrap() > 0 {}
        let dossier = store.dossier("ilie bolojan").unwrap().unwrap();
        assert_eq!((dossier.entity.display.as_str(), dossier.total), ("Ilie Bolojan", 3));
        assert_eq!(dossier.outlets, [Outlet { source: Source::Digi24, count: 2 }, Outlet { source: Source::Protv, count: 1 }]);
        assert_eq!(dossier.articles[0].source, Source::Protv);
        let said: Vec<&str> = dossier.quotes.iter().map(|q| q.quote.text.as_str()).collect();
        assert_eq!(said, ["Nu vom crește taxele în anul următor", "Pensiile vor fi plătite la timp, avem banii necesari"]);
        let markdown = dossier.markdown(now);
        for part in ["# Dosar: Ilie Bolojan", "3 articole", "## Declarații & Citate atribuite", "| Digi24 | 2 |", "## Cronologie articole", "](https://"] {
            assert!(markdown.contains(part), "{part}: {markdown}");
        }
        assert!(!markdown.contains("Grindeanu"));
        assert_eq!(store.dossier("necunoscut").unwrap(), None);
    }

    #[test]
    fn a_search_finds_its_dossier_by_name_case_form_or_surname() {
        let mut articles: Vec<Article> = (0..3).map(|i| sample(&format!("Ilie Bolojan și Ministerul Sănătății, runda {i}"), Source::Digi24, i * HOUR + 1)).collect();
        articles.push(sample("Simona Halep câștigă", Source::Protv, 1));
        let store = store(&mut articles);
        let find = |text: &str| store.matching_entity(text).unwrap().map(|e| e.display);
        for text in ["Ilie Bolojan", "bolojan", "Bolojan"] {
            assert_eq!(find(text).as_deref(), Some("Ilie Bolojan"), "{text}");
        }
        assert_eq!(find("Ministerului Sănătății").as_deref(), Some("Ministerul Sănătății"));
        assert_eq!((find("Simona Halep"), find("")), (None, None));
        let names: Vec<String> = store.article_dossiers("Ilie Bolojan, la Cluj cu Simona Halep", "", None).unwrap().into_iter().map(|e| e.display).collect();
        assert_eq!(names, ["Ilie Bolojan"]);
    }
}
