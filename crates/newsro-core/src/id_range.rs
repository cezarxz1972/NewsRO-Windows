//! Which stories of a sitemap belong to a day when its dates are those of the last edit.
//!
//! The outlets' story ids grow with time (Digi24 `-2633479`, Observator `-670311.html`, Kanal D
//! `-20552473`, HotNews `-1537427`; Știrile ProTV has none), but they are given when writing begins:
//! of 336 stories edited later whose id falls among a day's, a third had appeared on another day
//! (Dec 2026). So ids only tell which stories are in doubt; their own page decides
//! (`DayArchive::confirm`).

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

/// What a file says about one day.
#[derive(Debug, Default)]
pub struct Listed {
    /// Dated by the file itself.
    pub sure: Vec<Article>,
    /// Maybe of the day: their own page tells. Until then they carry an estimated time.
    pub doubtful: Vec<Article>,
}

/// The stories of `day` in a file of many days.
///
/// Digi24's files give the time of publication, so their dates are all there is to it. (Stories
/// written days ahead, one in 25, carry far lower ids than the day's; checked Dec 2026.)
///
/// Observator and Kanal D give the last edit. The day's own ids (`band`) show which stories edited
/// later may belong to it, and which ones dated on it are old and were only saved again.
pub fn listed(entries: &[SitemapEntry], day: CalendarDay, source: Source) -> Listed {
    let dated = articles_from_entries(entries, day, source);
    if source == Source::Digi24 {
        return Listed { sure: dated, doubtful: Vec::new() };
    }
    let mut own: Vec<(i64, i64)> = dated.iter().filter_map(|a| Some((story_id(&a.url)?, a.published_at))).collect();
    own.sort_unstable();
    let Some((low, high)) = band(&own.iter().map(|k| k.0).collect::<Vec<_>>()) else {
        // Kanal D's own dates were weighed against their neighbours already (`settle_last_edits`).
        return if source == Source::Kanald { Listed { sure: dated, doubtful: Vec::new() } } else { Listed { sure: Vec::new(), doubtful: dated } };
    };
    own.retain(|(id, _)| (low..=high).contains(id));
    let late = if source == Source::Kanald { HashSet::new() } else { edited_late(&own, day) };
    let mut seen: HashSet<String> = dated.iter().map(|a| a.id.clone()).collect();
    let mut found = Listed::default();
    for mut story in dated {
        match story_id(&story.url).filter(|id| !(low..=high).contains(id) || late.contains(id)) {
            Some(id) if !story.has_exact_time() => {
                (story.published_at, story.precision) = (between(id, &own, day), Some(Precision::Day));
                found.doubtful.push(story);
            }
            _ => found.sure.push(story),
        }
    }
    for entry in entries {
        let Some(id) = story_id(&entry.url).filter(|id| (low..=high).contains(id)) else { continue };
        // Dated before the day: it had appeared by then.
        if !entry.is_publication && entry.date.is_none_or(|d| d >= day.next_start()) && is_article_url(&entry.url, source) && seen.insert(canonical(&entry.url)) {
            found.doubtful.push(article(entry, between(id, &own, day), Precision::Day, source));
        }
    }
    found
}

/// Stories dated over an hour after a higher id, one from before nine in the morning: they were
/// edited then, and may have appeared the evening before. So may those edited in the night (14 of 24
/// checked had). `known` is sorted by id.
fn edited_late(known: &[(i64, i64)], day: CalendarDay) -> HashSet<i64> {
    const HOUR: i64 = 3_600_000;
    let (night, morning) = (day.at_hour(3), day.at_hour(9));
    let mut late = HashSet::new();
    let mut earliest = i64::MAX;
    for &(id, at) in known.iter().rev() {
        if at < night || (earliest < morning && at - earliest > HOUR) {
            late.insert(id);
        }
        earliest = earliest.min(at);
    }
    late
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
            (Some(at), _) => article(e, at, e.precision(source), source),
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

    /// Observator: eight stories two hours apart, and the given others.
    fn listed_with(others: &[(i64, i64)]) -> Listed {
        let day = CalendarDay::new(2023, 12, 5).unwrap();
        let own = (0..8).map(|n| (542_000 + n * 10, day.at_hour(8 + n as u32 * 2)));
        let entries: Vec<SitemapEntry> = own
            .chain(others.iter().copied())
            .map(|(id, at)| SitemapEntry { url: format!("https://observatornews.ro/social/o-stire-din-arhiva-{id}.html"), date: Some(at), is_publication: false, title: None, image_url: None })
            .collect();
        listed(&entries, day, Source::Observator)
    }

    #[test]
    fn a_morning_edit_after_higher_ids_may_be_from_the_evening_before() {
        let day = CalendarDay::new(2023, 12, 5).unwrap();
        let minutes = |hour: u32, minutes: i64| day.at_hour(hour) + minutes * 60_000;
        let doubtful = |others: &[(i64, i64)]| {
            let found = listed_with(others);
            assert_eq!(found.sure.len() + found.doubtful.len(), 8 + others.len());
            assert!(found.doubtful.iter().all(|a| a.precision == Some(Precision::Day)));
            found.doubtful.iter().filter_map(|a| story_id(&a.url)).collect::<Vec<_>>()
        };
        assert_eq!(doubtful(&[(541_990, minutes(10, 46)), (541_995, minutes(15, 50))]), [541_990, 541_995]);
        // An edit in the afternoon of a story numbered among the afternoon's says nothing of the kind.
        assert_eq!(doubtful(&[(542_045, minutes(21, 50))]), [0; 0]);
        assert_eq!(doubtful(&[(541_990, minutes(0, 28))]), [541_990]);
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
