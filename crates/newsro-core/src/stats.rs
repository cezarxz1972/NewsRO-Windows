//! „Statistici redacții": which newsroom publishes first, what the archive is about and who signs
//! most, computed from the local archive only when the panel opens.

use std::collections::{BTreeMap, HashMap};

use rusqlite::params;
use serde::Serialize;

use crate::author::{is_desk, normalize_author};
use crate::cluster;
use crate::model::{Article, Category, Source};
use crate::ranking::RankingConfig;
use crate::store::{Result, Store, ARTICLE_COLUMNS};
use crate::text::fold;

/// Articles compared for the speed score, newest first: bounds memory and CPU on a large archive.
const SAMPLE: i64 = 4000;
/// A copy this far behind is a follow-up, not the same race.
const MAX_LAG_MS: i64 = 12 * 3_600_000;
const REPORTERS: usize = 15;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Speed {
    pub source: Source,
    /// Stories told by at least two outlets that this one also told.
    pub stories: usize,
    /// …and published first.
    pub firsts: usize,
    /// Minutes behind the first outlet, when it was not first.
    pub median_behind: Option<f64>,
    pub average_behind: Option<f64>,
}

impl Speed {
    fn rate(&self) -> f64 {
        self.firsts as f64 / self.stories.max(1) as f64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CategoryCount {
    pub label: &'static str,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reporter {
    pub name: String,
    pub count: i64,
    /// The outlet they sign for most.
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PressroomStats {
    pub articles: i64,
    /// Stories behind the speed score.
    pub compared: usize,
    pub speed: Vec<Speed>,
    pub categories: Vec<CategoryCount>,
    pub reporters: Vec<Reporter>,
}

/// Outlets by how often they were first. Only articles with a real hour count, and outlets within
/// the same minute share the first place.
pub fn speed(stories: &[Vec<&Article>]) -> (Vec<Speed>, usize) {
    let mut found: BTreeMap<Source, (usize, usize, Vec<f64>)> = BTreeMap::new();
    let mut compared = 0;
    for story in stories {
        let mut earliest: BTreeMap<Source, i64> = BTreeMap::new();
        for a in story.iter().filter(|a| a.has_exact_time() && !a.is_noise) {
            let at = earliest.entry(a.source).or_insert(a.published_at);
            *at = a.published_at.min(*at);
        }
        let Some(first) = earliest.values().min().copied().filter(|_| earliest.len() > 1) else { continue };
        compared += 1;
        for (source, at) in earliest {
            let (stories, firsts, lags) = found.entry(source).or_default();
            *stories += 1;
            let lag = at - first;
            if lag < 60_000 {
                *firsts += 1;
            } else if lag <= MAX_LAG_MS {
                lags.push(lag as f64 / 60_000.0);
            }
        }
    }
    let mut list: Vec<Speed> = found
        .into_iter()
        .map(|(source, (stories, firsts, mut lags))| {
            lags.sort_by(f64::total_cmp);
            let n = lags.len();
            let median = (n > 0).then(|| if n % 2 == 1 { lags[n / 2] } else { (lags[n / 2 - 1] + lags[n / 2]) / 2.0 });
            Speed { source, stories, firsts, median_behind: median, average_behind: (n > 0).then(|| lags.iter().sum::<f64>() / n as f64) }
        })
        .collect();
    let behind = |s: &Speed| s.median_behind.unwrap_or(f64::INFINITY);
    list.sort_by(|a, b| b.firsts.cmp(&a.firsts).then(b.rate().total_cmp(&a.rate())).then(behind(a).total_cmp(&behind(b))));
    (list, compared)
}

/// People only: desks, initials and outlet names are left out; spellings with and without
/// diacritics are one person.
fn reporters(rows: Vec<(String, Source, i64)>) -> Vec<Reporter> {
    let mut people: HashMap<String, (String, HashMap<Source, i64>)> = HashMap::new();
    for (signed, source, count) in rows {
        for name in signed.split([',', ';', '/']).filter_map(normalize_author) {
            let initials = name.split_whitespace().all(|w| w.trim_end_matches('.').chars().count() <= 1);
            if is_desk(&name) || initials || name.split_whitespace().count() < 2 {
                continue;
            }
            let person = people.entry(fold(&name)).or_insert_with(|| (name.clone(), HashMap::new()));
            if person.0.is_ascii() && !name.is_ascii() {
                person.0 = name;
            }
            *person.1.entry(source).or_default() += count;
        }
    }
    let mut list: Vec<Reporter> = people
        .into_values()
        .filter_map(|(name, by)| {
            let count = by.values().sum();
            let source = by.into_iter().max_by_key(|(s, n)| (*n, std::cmp::Reverse(*s)))?.0;
            Some(Reporter { name, count, source })
        })
        .collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    list.truncate(REPORTERS);
    list
}

impl Store {
    /// Statistics for what was published since `since` (0 = the whole archive).
    pub fn pressroom_stats(&self, since: i64) -> Result<PressroomStats> {
        let (articles, mut counts, signed, sample) = {
            let conn = self.conn();
            let articles = conn.query_row("SELECT COUNT(*) FROM articles WHERE published_at >= ?1", params![since], |r| r.get(0))?;
            let mut stmt = conn.prepare("SELECT category, COUNT(*) FROM articles WHERE published_at >= ?1 GROUP BY category")?;
            let counts: HashMap<String, i64> = stmt.query_map(params![since], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
            let mut stmt = conn.prepare(
                "SELECT author, source, COUNT(*) AS n FROM articles WHERE published_at >= ?1 AND author IS NOT NULL AND author != ''
                 GROUP BY author, source ORDER BY n DESC LIMIT 200",
            )?;
            let rows = stmt.query_map(params![since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
            let signed: Vec<_> = rows.flatten().filter_map(|(a, s, n)| Some((a, Source::from_id(&s)?, n))).collect();
            let mut stmt = conn.prepare(&format!(
                "SELECT {ARTICLE_COLUMNS} FROM articles a WHERE a.published_at >= ?1 AND COALESCE(a.precision, 3) > 1 AND a.is_noise = 0
                 ORDER BY a.published_at DESC LIMIT ?2"
            ))?;
            let sample: Vec<Article> = stmt.query_map(params![since, SAMPLE], Self::row_to_article)?.flatten().collect();
            (articles, counts, signed, sample)
        };
        let listed: Vec<&Article> = sample.iter().collect();
        let groups = cluster::groups(&listed, &RankingConfig::default());
        let stories: Vec<Vec<&Article>> = groups.iter().map(|g| g.iter().map(|&i| listed[i]).collect()).collect();
        let (speed, compared) = speed(&stories);
        let mut categories: Vec<CategoryCount> =
            Category::SIDEBAR.iter().map(|c| CategoryCount { label: c.display_name(), count: counts.remove(c.id()).unwrap_or(0) }).collect();
        if let Some(count) = counts.remove(Category::Divers.id()) {
            categories.push(CategoryCount { label: Category::Divers.display_name(), count });
        }
        Ok(PressroomStats { articles, compared, speed, categories, reporters: reporters(signed) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{sample, Precision};

    #[test]
    fn the_first_outlet_wins_and_late_copies_are_follow_ups() {
        let min = 60_000;
        let at = |s: Source, m: i64| sample("Titlu", s, 1_000 * min + m * min);
        let one = [at(Source::Digi24, 0), at(Source::Hotnews, 10), at(Source::Protv, 13 * 60)];
        let two = [at(Source::Digi24, 5), at(Source::Hotnews, 25)];
        let mut vague = at(Source::Agerpres, -50);
        vague.precision = Some(Precision::Day);
        let three = [vague, at(Source::Digi24, 0)];
        let stories: Vec<Vec<&Article>> = vec![one.iter().collect(), two.iter().collect(), three.iter().collect()];
        let (list, compared) = speed(&stories);
        assert_eq!(compared, 2);
        assert_eq!((list[0].source, list[0].firsts, list[0].stories, list[0].median_behind), (Source::Digi24, 2, 2, None));
        let hot = list.iter().find(|s| s.source == Source::Hotnews).unwrap();
        assert_eq!((hot.firsts, hot.median_behind, hot.average_behind), (0, Some(15.0), Some(15.0)));
        assert_eq!(list.iter().find(|s| s.source == Source::Protv).unwrap().median_behind, None);
    }

    #[test]
    fn stats_count_the_period_and_real_people() {
        let store = Store::in_memory().unwrap();
        let mut list = vec![
            sample("Guvernul a adoptat bugetul pentru anul viitor", Source::Digi24, 5_000_000),
            sample("Guvernul a adoptat bugetul pentru anul viitor, joi", Source::Hotnews, 5_600_000),
            sample("Un meci foarte lung la tenis", Source::Hotnews, 1_000),
        ];
        list[0].author = Some("Andreea Stefan".into());
        list[1].author = Some("Andreea Ștefan".into());
        list[2].author = Some("Redacția".into());
        store.upsert_articles(&mut list).unwrap();
        let s = store.pressroom_stats(10_000).unwrap();
        assert_eq!((s.articles, s.compared), (2, 1));
        assert_eq!(s.categories.iter().find(|c| c.label == "Actualitate").unwrap().count, 2);
        assert_eq!(s.reporters, [Reporter { name: "Andreea Ștefan".into(), count: 2, source: Source::Digi24 }]);
        assert_eq!(s.speed[0].source, Source::Digi24);
        assert_eq!(store.pressroom_stats(0).unwrap().articles, 3);
    }
}
