//! "Cronologie" / "Evoluția subiectului": search hits grouped by Bucharest day and, within a day,
//! by story. Pure and bounded: one query of at most 200 articles from the local index.

use serde::Serialize;

use crate::dates::CalendarDay;
use crate::model::Article;
use crate::ranking::{cluster, RankingConfig};
use crate::text::{fold, STOPWORDS};

/// Most articles ever placed on a timeline.
pub const LIMIT: usize = 200;
const MAX_KEYWORDS: usize = 4;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Day {
    pub day: String,
    /// "Duminică, 13 decembrie 2026".
    pub title: String,
    pub count: usize,
    /// Each story's articles, earliest first.
    pub clusters: Vec<Vec<Article>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    pub count: usize,
    /// More stories match than a timeline holds.
    pub is_truncated: bool,
    pub days: Vec<Day>,
}

/// Newest day first (within a day too); the page turns it around for "Cele mai vechi întâi".
pub fn build(articles: &[Article], is_truncated: bool) -> Timeline {
    // An unknown publication date cannot be placed on a day.
    let mut by_day: std::collections::BTreeMap<String, (CalendarDay, Vec<Article>)> = Default::default();
    for a in articles.iter().filter(|a| a.has_verified_date()) {
        let day = CalendarDay::containing(a.published_at);
        by_day.entry(day.iso()).or_insert_with(|| (day, Vec::new())).1.push(a.clone());
    }
    let days: Vec<Day> = by_day
        .into_iter()
        .rev()
        .map(|(iso, (day, articles))| {
            let mut clusters = cluster(&articles, &RankingConfig::default());
            for c in &mut clusters {
                c.sort_by(|a, b| (a.published_at, &a.id).cmp(&(b.published_at, &b.id)));
            }
            clusters.sort_by(|a, b| (b[0].published_at, &b[0].id).cmp(&(a[0].published_at, &a[0].id)));
            Day { day: iso, title: day.long_title(), count: clusters.iter().map(Vec::len).sum(), clusters }
        })
        .collect();
    Timeline { count: days.iter().map(|d| d.count).sum(), is_truncated, days }
}

/// The core topic of a headline: names first (not the sentence's first word unless it is an
/// acronym), then longer content words; stopwords, numbers and filler are dropped.
pub fn keywords(title: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut content: Vec<String> = Vec::new();
    for (position, word) in title.split(|c: char| !c.is_alphanumeric() && c != '-').filter(|w| !w.is_empty()).enumerate() {
        let folded = fold(word);
        if folded.len() < 3 || folded.contains(' ') || STOPWORDS.contains(folded.as_str()) || folded.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
        // An all-caps headline word is either an acronym (PSD, ANAF) or a shouted label.
        let is_all_caps = letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase());
        if is_all_caps && letters.len() > 5 {
            continue;
        }
        let is_name = is_all_caps || (position > 0 && word.starts_with(char::is_uppercase));
        let list = if is_name { &mut names } else { &mut content };
        if (is_name || folded.len() >= 5) && !list.contains(&folded) {
            list.push(folded);
        }
    }
    content.sort_by_key(|w| std::cmp::Reverse(w.len()));
    names.extend(content);
    names.truncate(MAX_KEYWORDS);
    names
}

/// FTS5 expression asking for at least two of the keywords (the only one when there is just one),
/// each as a prefix so inflections match ("bugetul" ~ "bugetului").
pub fn match_expression(keywords: &[String]) -> Option<String> {
    let terms: Vec<String> = keywords.iter().map(|w| format!("\"{}\"*", stem(w))).collect();
    if terms.len() < 2 {
        return terms.first().cloned();
    }
    let pairs = terms.iter().enumerate().flat_map(|(i, a)| terms[i + 1..].iter().map(move |b| format!("({a} AND {b})")));
    Some(pairs.collect::<Vec<_>>().join(" OR "))
}

/// Romanian inflects through suffixes, so long words drop their last letters ("guvernului" → "guvern").
fn stem(word: &str) -> &str {
    if word.len() > 7 { &word[..(word.len() - 3).max(6)] } else { word }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::bucharest_time;
    use crate::model::{sample, Source};
    use crate::store::Store;

    #[test]
    fn keywords_are_names_first_without_filler() {
        let words = keywords("VIDEO Nicușor Dan anunță reorganizarea transportului din București");
        assert_eq!(words, ["nicusor", "dan", "bucuresti", "reorganizarea"]);
        assert_eq!(match_expression(&["buget".into(), "parlament".into()]).as_deref(), Some("(\"buget\"* AND \"parlam\"*)"));
        assert_eq!(match_expression(&[]), None);
    }

    #[test]
    fn a_topic_is_followed_over_several_days() {
        let at = |day, h, title: &str, source| sample(title, source, bucharest_time(2026, 12, day, h, 0, 0).unwrap());
        let mut articles = vec![
            at(18, 9, "Bugetul pentru 2027, depus în Parlament", Source::Digi24),
            at(19, 10, "Parlamentul dezbate bugetul pentru 2027", Source::Hotnews),
            at(19, 11, "Parlamentul dezbate bugetul pentru anul 2027", Source::Protv),
            at(20, 12, "Parlamentul a votat bugetul pe 2027", Source::Agerpres),
            at(20, 13, "Meci de fotbal la Cluj", Source::Digi24),
        ];
        let store = Store::in_memory().unwrap();
        store.upsert_articles(&mut articles).unwrap();
        let timeline = store.topic_timeline(&articles[3]).unwrap();
        let days: Vec<(&str, usize, usize)> = timeline.days.iter().map(|d| (d.day.as_str(), d.count, d.clusters.len())).collect();
        assert_eq!(days, [("2026-12-20", 1, 1), ("2026-12-19", 2, 1), ("2026-12-18", 1, 1)]);
        assert_eq!(timeline.days[1].clusters[0][0].source, Source::Hotnews);
        assert_eq!(timeline.days[0].title, "Duminică, 20 decembrie 2026");
        assert!(!timeline.is_truncated);
        assert_eq!(store.search_timeline("meci cluj", &Default::default()).unwrap().count, 1);
    }

    #[test]
    fn the_timeline_of_an_old_story_is_about_its_own_time() {
        let at = |n: i64, year| {
            let mut a = sample("Parlamentul dezbate bugetul", Source::Protv, bucharest_time(year, 5, 14, 9, 0, 0).unwrap() + n * 86_400_000);
            a.id = format!("https://stirileprotv.ro/stiri/politic/buget-{year}-{n}.html");
            a.url.clone_from(&a.id);
            a
        };
        let mut articles: Vec<Article> = (0..20).map(|n| at(n, 2012)).chain((0..LIMIT as i64 + 50).map(|n| at(n, 2025))).collect();
        let store = Store::in_memory().unwrap();
        store.upsert_articles(&mut articles).unwrap();
        let timeline = store.topic_timeline(&articles[3]).unwrap();
        assert!(timeline.is_truncated && timeline.count == LIMIT);
        assert_eq!(timeline.days.iter().filter(|d| d.day.starts_with("2012")).count(), 20);
        // A search starts at the end the person reads from.
        let of = |oldest_first| store.search_timeline("bugetul", &crate::store::Filter { oldest_first, ..Default::default() }).unwrap();
        assert!(of(false).is_truncated && of(false).days.iter().all(|d| d.day.as_str() > "2025"));
        assert_eq!(of(true).days.last().unwrap().day, "2012-05-14");
    }
}
