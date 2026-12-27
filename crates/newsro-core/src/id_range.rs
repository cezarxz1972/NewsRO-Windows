//! Which stories of a sitemap belong to a day when its dates are those of the last edit.
//!
//! The outlets' story ids grow with time (Digi24 `-2633479`, Observator `-670311.html`, Kanal D
//! `-20552473`, HotNews `-1537427`; Știrile ProTV has none). The ids of the stories dated on a day
//! bracket those edited later, which are kept with a day instead of a time; an old story saved again
//! on that day stands far from the others and is left out.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::archive::{articles_from_entries, day_article, is_article_url, SitemapEntry};
use crate::dates::CalendarDay;
use crate::model::{Article, Precision, Source};
use crate::text::{canonical, slug, title_from_slug};

pub fn story_id(url: &str) -> Option<i64> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-(\d{4,9})$").unwrap());
    ID.captures(&slug(url)).and_then(|m| m[1].parse().ok())
}

/// The largest run of ids without a big jump (over 20 times the median gap); None with too few.
fn band(ids: &[i64]) -> Option<(i64, i64)> {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.len() < 5 {
        return None;
    }
    let mut gaps: Vec<i64> = sorted.windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort_unstable();
    let limit = (gaps[gaps.len() / 2].max(1) * 20).max(50);
    sorted.chunk_by(|a, b| b - a <= limit).max_by_key(|run| run.len()).map(|run| (run[0], run[run.len() - 1]))
}

/// About when a story edited later was published, from the ids around it.
fn between(id: i64, known: &[(i64, i64)], day: CalendarDay) -> i64 {
    let after = known.partition_point(|(k, _)| *k < id);
    let at = match (after.checked_sub(1).map(|i| known[i]), known.get(after)) {
        (Some((a, from)), Some((b, to))) if *b > a => from + ((to - from) as f64 * (id - a) as f64 / (b - a) as f64) as i64,
        (_, Some((_, at))) => *at,
        (Some((_, at)), None) => at,
        (None, None) => day.noon(),
    };
    if day.contains(at) { at } else { day.noon() }
}

fn article(entry: &SitemapEntry, published: i64, precision: Precision, source: Source) -> Article {
    let mut a = day_article(&entry.url, entry.title.clone().unwrap_or_else(|| title_from_slug(&entry.url)), entry.image_url.clone(), published, source);
    a.precision = Some(precision);
    a
}

/// The stories of `day` in a file of many days.
pub fn stories_of(entries: &[SitemapEntry], day: CalendarDay, source: Source) -> Vec<Article> {
    let candidates: Vec<(&SitemapEntry, Option<i64>)> = entries.iter().filter(|e| is_article_url(&e.url, source)).map(|e| (e, story_id(&e.url))).collect();
    let mut known: Vec<(i64, i64)> = candidates.iter().filter_map(|(e, id)| Some(((*id)?, e.date.filter(|d| day.contains(*d))?))).collect();
    let Some((low, high)) = band(&known.iter().map(|k| k.0).collect::<Vec<_>>()) else {
        return articles_from_entries(entries, day, source);
    };
    known.retain(|(id, _)| (low..=high).contains(id));
    known.sort_unstable();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (entry, id) in candidates {
        let on_day = entry.date.filter(|d| day.contains(*d));
        let dated = match (id, on_day) {
            (Some(id), _) if !(low..=high).contains(&id) => None,
            (_, Some(at)) => Some((at, entry.precision())),
            // Dated before the day: it belongs to an earlier one.
            (Some(_), None) if entry.date.is_some_and(|d| d < day.start()) => None,
            (Some(id), None) => Some((between(id, &known, day), Precision::Day)),
            (None, None) => None,
        };
        if let Some((at, precision)) = dated.filter(|_| seen.insert(canonical(&entry.url))) {
            out.push(article(entry, at, precision, source));
        }
    }
    out
}

/// A file that holds one day only (HotNews): every story belongs to it, whatever its last edit.
pub fn stories_of_day_file(entries: &[SitemapEntry], day: CalendarDay, source: Source) -> Vec<Article> {
    let mut known: Vec<(i64, i64)> = entries.iter().filter_map(|e| Some((story_id(&e.url)?, e.date.filter(|d| day.contains(*d))?))).collect();
    known.sort_unstable();
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter(|e| is_article_url(&e.url, source) && seen.insert(canonical(&e.url)))
        .map(|e| match (e.date.filter(|d| day.contains(*d)), story_id(&e.url)) {
            (Some(at), _) => article(e, at, e.precision(), source),
            (None, Some(id)) => article(e, between(id, &known, day), Precision::Day, source),
            (None, None) => article(e, day.noon(), Precision::Day, source),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_runs() {
        assert_eq!(story_id("https://www.digi24.ro/stiri/x-2633479"), Some(2_633_479));
        assert_eq!(story_id("https://observatornews.ro/social/x-670311.html"), Some(670_311));
        assert_eq!(story_id("https://stirileprotv.ro/stiri/social/un-titlu.html"), None);
        assert_eq!(band(&[1, 2, 3, 4]), None);
        assert_eq!(band(&[1_200_000, 2_600_100, 2_600_110, 2_600_120, 2_600_130, 2_600_140]), Some((2_600_100, 2_600_140)));
    }

    #[test]
    fn times_between_two_ids() {
        let day = CalendarDay::new(2023, 12, 5).unwrap();
        let known = [(10, day.at_hour(10)), (20, day.at_hour(12))];
        assert_eq!(between(15, &known, day), day.at_hour(11));
        assert_eq!(between(5, &known, day), day.at_hour(10));
        assert_eq!(between(30, &known, day), day.at_hour(12));
        assert_eq!(between(30, &[], day), day.noon());
    }
}
