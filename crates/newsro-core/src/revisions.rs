//! "ACTUALIZAT": decides whether a headline or summary seen again on the same canonical URL was
//! meaningfully edited by the outlet, ignoring feed noise (whitespace, HTML entities, smart vs
//! straight quotes, punctuation, casing and diacritics).

use std::collections::HashSet;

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
}
