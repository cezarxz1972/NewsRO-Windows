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

/// Kanal D's files (`cdn.knd.ro`) list a story under its last edit: half of the 17,936 stories in
/// the file of 2022 were published on another day, many of them years before.
pub fn lists_last_edits(file: &str) -> bool {
    Source::of_url(file) == Some(Source::Kanald) || file.starts_with("https://cdn.knd.ro/")
}

/// Takes the date from the entries of such a file whose date is not that of the publication.
///
/// Ids are given in order: a story existed before every story with a higher id, and cannot be newer
/// than the oldest date among those. When that is the day of the entry, the date stands. When it is
/// an earlier day, the story was either edited later or written earlier and published later (both
/// are common) and only its page knows.
pub fn settle_last_edits(entries: &mut [SitemapEntry]) {
    let mut listed: Vec<(i64, i64, usize)> =
        entries.iter().enumerate().filter(|(_, e)| !e.is_publication).filter_map(|(i, e)| Some((story_id(&e.url)?, e.date?, i))).collect();
    let Some(opening) = listed.iter().map(|l| l.1).min().map(CalendarDay::containing) else { return };
    listed.sort_unstable_by(|a, b| b.cmp(a));
    let (mut oldest, mut oldest_day) = (i64::MAX, opening);
    // The file starts with the edits of its first day, among them stories of earlier years: nothing
    // older is there to compare them with, only the ids of the day itself.
    let mut first: Vec<(i64, usize)> = Vec::new();
    for &(id, date, index) in &listed {
        if date < oldest {
            (oldest, oldest_day) = (date, CalendarDay::containing(date));
        } else if !oldest_day.contains(date) {
            entries[index].date = None;
        }
        if opening.contains(date) {
            first.push((id, index));
        }
    }
    if let Some((low, high)) = band(&first.iter().map(|f| f.0).collect::<Vec<_>>()) {
        for (_, index) in first.into_iter().filter(|(id, _)| !(low..=high).contains(id)) {
            entries[index].date = None;
        }
    }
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
    fn a_file_of_last_edits_keeps_only_the_dates_its_ids_confirm() {
        let day = |d: u32| CalendarDay::new(2022, 3, d).unwrap();
        let entry = |id: i64, date: i64| SitemapEntry { url: format!("https://www.kanald.ro/o-stire-despre-ceva-{id}"), date: Some(date), is_publication: false, title: None, image_url: None };
        // The first day: a run of ids, and two stories of earlier years edited then.
        let mut file: Vec<SitemapEntry> = (0..8).map(|i| entry(20_100_000 + i * 10, day(1).at_hour(8 + i as u32))).collect();
        file.extend([entry(18_000_000, day(1).at_hour(9)), entry(19_000_000, day(1).at_hour(20))]);
        // The days after.
        file.extend((0..8).map(|i| entry(20_101_000 + i * 10, day(2).at_hour(8 + i as u32))));
        file.extend((0..8).map(|i| entry(20_102_000 + i * 10, day(3).at_hour(8 + i as u32))));
        // Edited two days later, and written before midnight but published after it.
        file.push(entry(20_100_035, day(3).at_hour(12)));
        file.push(entry(20_100_999, day(2).at_hour(0)));
        let whole = file.clone();
        settle_last_edits(&mut file);
        let undated: Vec<i64> = file.iter().filter(|e| e.date.is_none()).filter_map(|e| story_id(&e.url)).collect();
        assert_eq!(undated, [18_000_000, 19_000_000, 20_100_035]);
        assert!(file.iter().zip(&whole).all(|(a, b)| a.date.is_none() || a == b));
        // Once more changes nothing.
        let again = &mut file.clone()[..];
        settle_last_edits(again);
        assert_eq!(again, &file[..]);
        assert!(lists_last_edits("https://cdn.knd.ro/media/sitemaps/kanald.ro/sitemap_2022.xml.gz"));
        assert!(!lists_last_edits("https://www.digi24.ro/sitemaps/sitemap-articles-2014-05.xml"));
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
