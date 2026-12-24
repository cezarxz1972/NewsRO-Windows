//! "ACTUALIZAT": decides whether a headline or summary seen again on the same canonical URL was
//! meaningfully edited by the outlet, ignoring feed noise (whitespace, HTML entities, smart vs
//! straight quotes, punctuation, casing and diacritics).

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::diff::{self, Paragraph, Segment};
use crate::store::{Result, Store};
use crate::text::{normalize, plain_text};

/// Comparison key: entities decoded, diacritics and case folded, then only letters and digits kept.
pub fn key(text: &str) -> String {
    normalize(&plain_text(text)).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Whether `new` is a different headline than `old` (any real word or number change).
pub fn is_meaningful_title_change(old: &str, new: &str) -> bool {
    let (a, b) = (key(old), key(new));
    !a.is_empty() && !b.is_empty() && a != b
}

fn words(text: &str) -> HashSet<String> {
    normalize(&plain_text(text)).split_whitespace().map(str::to_string).collect()
}

fn strip_ellipsis(text: &str) -> String {
    let mut t = plain_text(text);
    for marker in ["[…]", "[...]", "…", "..."] {
        if let Some(stripped) = t.strip_suffix(marker) {
            t = stripped.trim().to_string();
        }
    }
    t
}

/// A substantially revised summary: both present, not merely a shorter or longer cut of the same
/// text (feeds truncate excerpts at different lengths), with several new words or a large share
/// of the wording replaced.
pub fn is_meaningful_summary_change(old: &str, new: &str) -> bool {
    let (a, b) = (key(&strip_ellipsis(old)), key(&strip_ellipsis(new)));
    if a.is_empty() || b.is_empty() || a == b || a.starts_with(&b) || b.starts_with(&a) {
        return false;
    }
    let (ow, nw) = (words(old), words(new));
    if ow.is_empty() || nw.is_empty() {
        return false;
    }
    let added = nw.difference(&ow).count();
    let overlap = nw.intersection(&ow).count() as f64 / nw.union(&ow).count() as f64;
    added >= 5 || (added >= 2 && overlap < 0.6)
}

/// "Titlu anterior: „…” (actualizat la HH:mm)" tooltip text.
pub fn tooltip(previous_title: &str, updated_at: i64) -> String {
    let t = crate::dates::to_local(updated_at);
    format!("Titlu anterior: „{}” (actualizat la {})", previous_title, t.format("%H:%M"))
}

/// "ACTUALIZAT": what the newsroom changed after publishing, as far as this computer saw it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub title: Option<Vec<Segment>>,
    pub summary: Option<Vec<Segment>>,
    /// When the headline or the summary was seen changed.
    pub headline_at: Option<i64>,
    pub body: Option<BodyChanges>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyChanges {
    pub at: i64,
    /// "+2 paragrafe · 14 cuvinte modificate"; None when the current text is not kept any more.
    pub summary: Option<String>,
    /// The comparison, or only the earlier text.
    pub paragraphs: Vec<Paragraph>,
}

impl Store {
    /// None when no edit of this article was ever seen.
    pub fn changes(&self, id: &str) -> Result<Option<Changes>> {
        type Row = (String, String, Option<String>, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>);
        let row: Option<Row> = self
            .conn()
            .query_row(
                "SELECT title, summary, previous_title, previous_summary, content_updated_at, body_text, previous_body, body_updated_at FROM articles WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
            )
            .optional()?;
        let Some((title, summary, old_title, old_summary, headline_at, body, old_body, body_at)) = row else { return Ok(None) };
        let compare = |old: Option<String>, new: &str| old.filter(|o| key(o) != key(new)).map(|o| diff::words(&plain_text(&o), &plain_text(new)));
        let changes = Changes {
            title: compare(old_title, &title),
            summary: compare(old_summary, &summary),
            headline_at,
            body: old_body.zip(body_at).map(|(old, at)| match body {
                Some(new) => {
                    let d = diff::texts(&old, &new);
                    BodyChanges { at, summary: Some(d.stats.summary()), paragraphs: d.paragraphs }
                }
                None => BodyChanges { at, summary: None, paragraphs: diff::texts(&old, &old).paragraphs },
            }),
        };
        Ok((changes.title.is_some() || changes.summary.is_some() || changes.body.is_some()).then_some(changes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_quotes_entities_and_case_are_not_edits() {
        assert!(!is_meaningful_title_change("Guvernul „a căzut”", "Guvernul &quot;a căzut&quot; "));
        assert!(!is_meaningful_title_change("Ședința  CCR", "sedinta ccr"));
        assert!(!is_meaningful_title_change("A &amp; B", "A & B"));
        assert!(is_meaningful_title_change("Explozie la Belgrad: 3 răniți", "UPDATE Explozie la Belgrad: 7 răniți"));
    }

    #[test]
    fn truncated_summaries_are_not_edits_but_rewrites_are() {
        let long = "Guvernul a adoptat joi ordonanța privind bugetul pe anul viitor, cu noi taxe pe energie și pe carburanți.";
        assert!(!is_meaningful_summary_change(long, "Guvernul a adoptat joi ordonanța privind bugetul…"));
        assert!(is_meaningful_summary_change(long, "Premierul anunță demisia întregului cabinet după votul de neîncredere din Parlament."));
        assert!(!is_meaningful_summary_change("", long));
    }

    #[test]
    fn tooltip_uses_bucharest_time() {
        let ms = crate::dates::bucharest_time(2026, 12, 15, 14, 5, 0).unwrap();
        assert_eq!(tooltip("Vechi", ms), "Titlu anterior: „Vechi” (actualizat la 14:05)");
    }

    #[test]
    fn an_edited_text_is_kept_and_compared() {
        use crate::model::{sample, Source};
        let store = Store::in_memory().unwrap();
        let mut a = sample("Explozie la Brașov, trei răniți", Source::Digi24, 1);
        store.upsert_articles(std::slice::from_mut(&mut a)).unwrap();
        store.store_body(&a.id, "Primul paragraf.\nSunt trei răniți.", 10).unwrap();
        store.store_body(&a.id, "Primul  paragraf\nSunt trei răniți.", 20).unwrap();
        assert_eq!(store.changes(&a.id).unwrap(), None, "spacing is not an edit");
        store.store_body(&a.id, "Primul paragraf.\nSunt șapte răniți.\nAutoritățile fac o anchetă.", 30).unwrap();
        let c = store.changes(&a.id).unwrap().unwrap();
        let body = c.body.unwrap();
        assert_eq!((body.at, body.summary.as_deref()), (30, Some("+1 paragraf · 1 paragraf modificat · 6 cuvinte modificate")));
        assert!(c.title.is_none() && c.summary.is_none());
        // Dropped with the rolling cache, kept for saved articles.
        store.prune_bodies(30 + crate::store::BODY_TTL_MS + 1).unwrap();
        assert_eq!(store.changes(&a.id).unwrap(), None);
    }
}
