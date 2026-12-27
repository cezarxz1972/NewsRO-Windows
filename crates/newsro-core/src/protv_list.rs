//! "Ultimele știri" (`/ultimele-stiri/?page=N`): every story Știrile ProTV ever published, whatever
//! its section, newest first, 48 a page, with headline, exact time, picture and a mark for video.
//!
//! Checked live in December 2026: 12,384 pages, back to 28 July 2008. It is what makes a day of 2012
//! as easy to read as yesterday. The monthly sitemaps start in 2017 and hold addresses only, and the
//! six big sections miss a third of the old stories (show-buzz, bizar, socant, regional pages, and
//! those published at the root of the site). robots.txt leaves it open to programs.
//!
//! New stories push every page further back, so a day has no fixed page number. Counted from the end
//! it does: [`CALENDAR`] says how many pages from the last one a day is, and the paging links say
//! how many pages there are today. That puts the first guess within a few pages; the dates on the
//! page read then lead straight to the right one.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::dates::{parse_romanian_date, CalendarDay};
use crate::model::{Article, Precision, Source};
use crate::parse::{article_from_listing, ListingItem};
use crate::protv::{self, HOME};
use crate::reader::{Fetch, Refusal};
use crate::resolver::ListingPager;
use crate::text::{canonical, plain_text, resolve_url};

pub const PATH: &str = "ultimele-stiri";
const DAY_MS: f64 = 86_400_000.0;
/// Most pages looked at to find where a period starts.
const MAX_PROBES: u32 = 9;
/// Older pages move by a story every half hour at most.
const PAGE_FRESH: Duration = Duration::from_secs(600);
const LENGTH_FRESH: Duration = Duration::from_secs(3600);
const KEPT_PAGES: usize = 6;

/// Days from 29 July 2008 to the middle story of every fiftieth page, counted from the last page of
/// the list (measured live on 26 December 2026).
#[rustfmt::skip]
const CALENDAR: [u16; 248] = [
    0, 39, 61, 80, 100, 121, 149, 180, 206, 233, 263, 296, 324, 354, 387, 420, 451, 482, 519, 553,
    583, 616, 648, 680, 712, 744, 775, 801, 828, 855, 884, 912, 941, 972, 1005, 1038, 1071, 1107, 1144, 1183,
    1218, 1256, 1290, 1319, 1349, 1376, 1401, 1426, 1451, 1479, 1505, 1532, 1558, 1587, 1616, 1643, 1668, 1694, 1718, 1745,
    1771, 1796, 1821, 1847, 1872, 1897, 1920, 1946, 1972, 2001, 2030, 2061, 2091, 2121, 2153, 2188, 2228, 2263, 2297, 2330,
    2365, 2394, 2424, 2453, 2486, 2518, 2551, 2585, 2618, 2649, 2688, 2723, 2755, 2788, 2819, 2849, 2880, 2913, 2947, 2980,
    3012, 3046, 3082, 3116, 3148, 3181, 3216, 3250, 3284, 3321, 3357, 3385, 3411, 3439, 3465, 3490, 3514, 3538, 3563, 3588,
    3612, 3635, 3660, 3686, 3711, 3735, 3759, 3783, 3809, 3833, 3857, 3880, 3904, 3930, 3954, 3979, 4004, 4030, 4054, 4077,
    4103, 4130, 4159, 4192, 4222, 4255, 4285, 4314, 4341, 4368, 4398, 4426, 4454, 4482, 4512, 4543, 4572, 4601, 4629, 4656,
    4686, 4714, 4742, 4773, 4802, 4830, 4859, 4887, 4915, 4943, 4970, 4999, 5029, 5060, 5088, 5112, 5137, 5161, 5186, 5211,
    5235, 5258, 5281, 5306, 5330, 5354, 5377, 5401, 5425, 5450, 5474, 5497, 5517, 5536, 5557, 5577, 5597, 5620, 5642, 5663,
    5683, 5702, 5721, 5740, 5761, 5782, 5802, 5824, 5847, 5870, 5893, 5915, 5938, 5963, 5985, 6009, 6035, 6058, 6080, 6105,
    6127, 6147, 6168, 6190, 6212, 6234, 6258, 6280, 6301, 6324, 6347, 6371, 6393, 6414, 6437, 6458, 6481, 6503, 6525, 6547,
    6571, 6593, 6615, 6636, 6657, 6677, 6694, 6713,
];
const CALENDAR_STEP: f64 = 50.0;
/// New pages a day at the present pace.
const PAGES_PER_DAY: f64 = 2.7;

pub fn url(page: u32) -> String {
    protv::paged(format!("{HOME}/{PATH}/"), page)
}

// ---------- Where a day is ----------

/// Pages between the end of the list and the story published at `at`.
fn pages_from_end(at: i64) -> f64 {
    let day = (at - protv::first_day().next_start()) as f64 / DAY_MS;
    if day <= 0.0 {
        return 0.0;
    }
    let after = CALENDAR.partition_point(|d| f64::from(*d) <= day);
    let from = f64::from(CALENDAR[after - 1]);
    let steps = (after - 1) as f64;
    match CALENDAR.get(after) {
        Some(to) => CALENDAR_STEP * (steps + (day - from) / (f64::from(*to) - from)),
        None => CALENDAR_STEP * steps + (day - from) * PAGES_PER_DAY,
    }
}

/// About where the stories from right before `at` are, on a list of `pages` pages.
fn page_before(at: i64, pages: u32) -> u32 {
    (f64::from(pages) - pages_from_end(at)).round().clamp(1.0, f64::from(pages.max(1))) as u32
}

/// The same before any page said how long the list is, for readers that find their own way.
pub fn estimate(at: i64, now: i64) -> u32 {
    page_before(at, expected_pages(now))
}

fn expected_pages(now: i64) -> u32 {
    pages_from_end(now).ceil() as u32 + 1
}

// ---------- Reading ----------

/// One page as read.
#[derive(Debug, Clone)]
pub struct Page {
    pub number: u32,
    /// How many pages the list has, when this one said.
    pub last: u32,
    /// Newest first, as printed.
    pub stories: Vec<Article>,
    pub newest: Option<i64>,
    pub oldest: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The page is past the end of the list.
    Missing,
    /// The site answered with something that is not the list.
    Unreadable,
    Refused(Refusal),
}

/// What a reading of a period came to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Pages asked of the site.
    pub pages: u32,
    pub stories: usize,
    /// The list was read past both ends of the period.
    pub is_complete: bool,
}

pub struct Timeline {
    fetch: Arc<dyn Fetch>,
    recent: Mutex<Vec<(Instant, Page)>>,
    length: Mutex<Option<(Instant, u32)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Timeline {
    pub fn new(fetch: Arc<dyn Fetch>) -> Timeline {
        Timeline { fetch, recent: Mutex::default(), length: Mutex::default() }
    }

    /// Every story from `first` to `last` (both included), page by page, newest first. `on_page`
    /// gets the wanted stories of a page as soon as it is read.
    pub async fn read(&self, first: CalendarDay, last: CalendarDay, max_pages: u32, now: i64, mut on_page: impl FnMut(Vec<Article>, &Page) + Send) -> Result<Report, Failure> {
        let mut report = Report::default();
        let (start, end) = (first.max(protv::first_day()).start(), last.next_start());
        if start >= end {
            report.is_complete = true;
            return Ok(report);
        }
        let mut number = self.first_page(end, now, &mut report.pages).await?;
        while report.pages < max_pages {
            let page = match self.page(number, now, &mut report.pages).await {
                // The end of the list.
                Err(Failure::Missing) if number > 1 => {
                    report.is_complete = true;
                    return Ok(report);
                }
                page => page?,
            };
            let wanted: Vec<Article> = page.stories.iter().filter(|a| a.has_verified_date() && (start..end).contains(&a.published_at)).cloned().collect();
            report.stories += wanted.len();
            on_page(wanted, &page);
            if page.oldest.is_none_or(|oldest| oldest < start) || number >= page.last {
                report.is_complete = true;
                return Ok(report);
            }
            number += 1;
        }
        Ok(report)
    }

    /// The first page that holds a story from before `end`.
    async fn first_page(&self, end: i64, now: i64, reads: &mut u32) -> Result<u32, Failure> {
        // Stories already read say more than the calendar.
        let near = lock(&self.recent).iter().rev().find(|(read, p)| read.elapsed() < PAGE_FRESH && p.oldest.is_some_and(|o| o < end) && p.newest.is_some_and(|n| n >= end)).map(|(_, p)| p.number);
        if let Some(near) = near {
            return Ok(near);
        }
        let mut pages = lock(&self.length).filter(|(read, _)| read.elapsed() < LENGTH_FRESH).map_or_else(|| expected_pages(now), |(_, pages)| pages);
        // Every page below `low` is too new, and the one wanted is not above `high`.
        let (mut low, mut high) = (1u32, None::<u32>);
        // The closest pages known on either side, with the date that bounds them.
        let (mut newer, mut older) = (None::<(u32, i64)>, None::<(u32, i64)>);
        // A guess that misses on the same side again goes twice as far beyond it, so the page is
        // closed in on from both sides however unevenly the site published.
        let (mut was_older, mut pull) = (None::<bool>, 1.0f64);
        let mut number = page_before(end, pages);
        for _ in 0..MAX_PROBES {
            let page = match self.page(number, now, reads).await {
                Err(Failure::Missing) if number > 1 => {
                    // The list is shorter than expected: its first page says how long it is.
                    if number <= low {
                        return Ok(low);
                    }
                    high = Some(number - 1);
                    number = low;
                    continue;
                }
                page => page?,
            };
            pages = page.last;
            let (Some(newest), Some(oldest)) = (page.newest, page.oldest) else { return Err(Failure::Unreadable) };
            if newest >= end && oldest < end {
                return Ok(number);
            }
            let is_older = oldest < end;
            pull = if was_older == Some(is_older) { pull * 2.0 } else { 1.0 };
            was_older = Some(is_older);
            if is_older {
                // Everything here is older: this page is the one, unless the one before it is.
                if number <= low {
                    return Ok(number);
                }
                high = Some(number);
                older = Some((number, newest));
            } else {
                low = number + 1;
                newer = Some((number, oldest));
            }
            let top = high.map_or(pages, |h| h.min(pages));
            if low >= top {
                return Ok(top.max(1));
            }
            let step = |from: i64, to: i64| (pages_from_end(from) - pages_from_end(to)).abs().max(1.0);
            number = match (newer, older) {
                // Between two pages read, the calendar is stretched to fit them.
                (Some((a, newer_at)), Some((b, older_at))) => {
                    let (above, below) = (step(newer_at, end), step(end, older_at));
                    let (above, below) = if is_older { (above / pull, below) } else { (above, below / pull) };
                    a + (f64::from(b - a) * above / (above + below)).round() as u32
                }
                (Some((a, newer_at)), None) => a.saturating_add((step(newer_at, end) * pull) as u32),
                (None, Some((b, older_at))) => b.saturating_sub((step(end, older_at) * pull) as u32),
                (None, None) => (low + top) / 2,
            }
            .clamp(low, top.saturating_sub(u32::from(older.is_some())).max(low));
        }
        // Close enough: from here on nothing is skipped, only a few pages too new are read.
        Ok(low)
    }

    async fn page(&self, number: u32, now: i64, reads: &mut u32) -> Result<Page, Failure> {
        if let Some((_, page)) = lock(&self.recent).iter().find(|(read, p)| p.number == number && read.elapsed() < PAGE_FRESH) {
            return Ok(page.clone());
        }
        *reads += 1;
        let data = match self.fetch.page(&url(number)).await {
            Err(Refusal::Status(404 | 410)) => return Err(Failure::Missing),
            answer => answer.map_err(Failure::Refused)?,
        };
        let page = tokio::task::spawn_blocking(move || parse(&String::from_utf8_lossy(&data), number, now)).await.ok().flatten().ok_or(Failure::Unreadable)?;
        *lock(&self.length) = Some((Instant::now(), page.last));
        let mut recent = lock(&self.recent);
        recent.push((Instant::now(), page.clone()));
        if recent.len() > KEPT_PAGES {
            recent.remove(0);
        }
        Ok(page)
    }

    /// Forgets the pages kept for stepping from day to day.
    pub fn release_memory(&self) {
        lock(&self.recent).clear();
    }
}

/// None when the answer is not the list.
pub fn parse(html: &str, number: u32, now: i64) -> Option<Page> {
    let stories: Vec<Article> = cards(html, now).iter().map(|i| article_from_listing(i, Source::Protv, now)).collect();
    let last = ListingPager::read(html, "page", PATH).last.unwrap_or(number).max(number);
    let mut dates = stories.iter().filter(|a| a.has_verified_date()).map(|a| a.published_at);
    let newest = dates.next();
    let oldest = dates.next_back().or(newest);
    (!stories.is_empty()).then_some(Page { number, last, stories, newest, oldest })
}

// ---------- Cards ----------

const CARD: &str = "<article class=\"article-card category-card";
const VIDEO_MARK: &str = "class=\"video-icon\"";

/// The cards of any Știrile ProTV list (all news, a section, a topic, an author): address, headline,
/// time, picture and the play mark, in order. None when the page has another layout, as the
/// homepage does.
pub fn cards(html: &str, now: i64) -> Vec<ListingItem> {
    // A page without a single mark proves nothing: the design may have changed.
    let marks_videos = html.contains(VIDEO_MARK);
    let today = CalendarDay::containing(now);
    let mut seen = HashSet::new();
    html.split(CARD)
        .skip(1)
        .filter_map(|rest| {
            let card = rest.split_once("</article>").map_or_else(|| cut(rest, 6000), |(card, _)| card);
            let url = value(card, "href=\"")?.replace("&amp;", "&");
            if !protv::is_story(&url) {
                return None;
            }
            let title = plain_text(heading(card)?);
            if title.chars().count() < 3 || !seen.insert(canonical(&url)) {
                return None;
            }
            let published = value(card, "datetime=\"").and_then(parse_romanian_date).and_then(|d| protv::settled(d, &url)).filter(|d| CalendarDay::containing(d.0) <= today);
            // The largest of the sizes offered that a card needs, else the plain picture.
            let picture = value(card, "srcset=\"").and_then(crate::picture::from_srcset).or_else(|| value(card, "<img src=\"").map(str::to_string)).filter(|p| !crate::hygiene::is_promo_image(p));
            Some(ListingItem {
                image_url: picture.and_then(|p| resolve_url(&p.replace("&amp;", "&"), &url)),
                url,
                title,
                summary: String::new(),
                author: None,
                published: published.map(|(at, precision)| (at, if precision == Precision::Unknown { Precision::Day } else { precision })),
                has_video: marks_videos.then(|| card.contains("video-icon")),
            })
        })
        .collect()
}

fn cut(text: &str, most: usize) -> &str {
    let mut end = most.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn value<'a>(card: &'a str, opening: &str) -> Option<&'a str> {
    card.split_once(opening)?.1.split_once('"').map(|(value, _)| value)
}

/// `<h2>…</h2>` or `<h3 class="…">…</h3>`.
fn heading(card: &str) -> Option<&str> {
    [("<h2", "</h2>"), ("<h3", "</h3>")].iter().find_map(|(opening, closing)| {
        let inside = card.split_once(opening)?.1.split_once('>')?.1;
        inside.split_once(closing).map(|(text, _)| text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sitemap_cache::Validators;
    use futures::future::BoxFuture;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 27 Dec 2026, noon in Bucharest.
    const NOW: i64 = 1_798_365_600_000;

    fn day(year: i32, month: u32, day: u32) -> CalendarDay {
        CalendarDay::new(year, month, day).unwrap()
    }

    /// A site of `pages` pages with 48 stories each, spread over the years the way `at` says
    /// (0 = newest story, 1 = oldest).
    struct Site {
        pages: u32,
        at: fn(f64) -> f64,
        asked: AtomicU32,
        broken: bool,
    }

    impl Site {
        fn time(&self, story: u32) -> i64 {
            let (newest, oldest) = (day(2026, 12, 26).at_hour(20), protv::first_day().noon());
            newest - ((newest - oldest) as f64 * (self.at)(f64::from(story) / f64::from(self.pages * 48))) as i64
        }

        fn html(&self, page: u32) -> String {
            let cards: String = (0..48)
                .map(|i| {
                    let n = (page - 1) * 48 + i;
                    let at = crate::dates::to_local(self.time(n)).to_rfc3339();
                    format!(r#"{CARD} "><a href="{HOME}/stiri/social/stirea-cu-numarul-{n}.html"><h2>Știrea cu numărul {n}</h2><time datetime="{at}">x</time></a></article>"#)
                })
                .collect();
            format!(r#"{cards}<a href="{HOME}/{PATH}/?page={}">»</a>"#, self.pages)
        }
    }

    impl Fetch for Site {
        fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let number: u32 = url.split_once("page=").map_or(1, |(_, n)| n.parse().unwrap());
            Box::pin(async move {
                match number {
                    _ if self.broken => Ok(b"<html>altceva</html>".to_vec()),
                    n if n > self.pages => Err(Refusal::Status(404)),
                    n => Ok(self.html(n).into_bytes()),
                }
            })
        }
        fn prefix<'a>(&'a self, _: &'a str, _: usize) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
            unreachable!()
        }
        fn if_changed<'a>(&'a self, _: &'a str, _: &'a Validators) -> BoxFuture<'a, Result<Option<(Vec<u8>, Validators)>, Refusal>> {
            unreachable!()
        }
    }

    fn site(pages: u32, at: fn(f64) -> f64) -> Arc<Site> {
        Arc::new(Site { pages, at, asked: AtomicU32::new(0), broken: false })
    }

    #[test]
    fn a_day_is_found_from_the_end_of_the_list() {
        assert_eq!(url(1), "https://stirileprotv.ro/ultimele-stiri/");
        assert_eq!(url(7), "https://stirileprotv.ro/ultimele-stiri/?page=7");
        assert_eq!(pages_from_end(protv::first_day().start()), 0.0);
        // Read live: 14 May 2012 was on page 10,118 of 12,384.
        assert!(page_before(day(2012, 5, 15).start(), 12_384).abs_diff(10_118) < 8);
        assert!(expected_pages(NOW).abs_diff(12_384) < 5);
        assert_eq!(page_before(NOW + 86_400_000, 12_384), 1);
        let pages: Vec<u32> = (2009..=2026).map(|y| estimate(day(y, 1, 1).start(), NOW)).collect();
        assert!(pages.windows(2).all(|w| w[0] > w[1]), "{pages:?}");
    }

    #[tokio::test]
    async fn any_day_is_read_whole_however_unevenly_the_site_published() {
        // Even, front-loaded, and back-loaded sites, longer and shorter than expected.
        type Shape = (u32, fn(f64) -> f64);
        let shapes: [Shape; 4] = [(12_384, |x| x), (13_900, |x| x * x), (9_000, f64::sqrt), (400, |x| x)];
        for (pages, shape) in shapes {
            let site = site(pages, shape);
            for wanted in [day(2009, 3, 14), day(2012, 5, 14), day(2016, 2, 29), day(2019, 12, 31), day(2026, 12, 20)] {
                let timeline = Timeline::new(site.clone());
                let mut found = Vec::new();
                let report = timeline.read(wanted, wanted, 400, NOW, |stories, _| found.extend(stories)).await.unwrap();
                let expected = (0..pages * 48).filter(|n| wanted.contains(site.time(*n))).count();
                assert!(report.is_complete && report.pages < 16 + expected as u32 / 48, "{pages} pages, {wanted:?}: {report:?}");
                assert_eq!((found.len(), report.stories), (expected, expected), "{pages} pages, {wanted:?}");
            }
        }
    }

    #[tokio::test]
    async fn stepping_to_the_next_day_uses_the_pages_already_read() {
        let site = site(12_384, |x| x);
        let timeline = Timeline::new(site.clone());
        timeline.read(day(2014, 5, 14), day(2014, 5, 14), 400, NOW, |_, _| {}).await.unwrap();
        let before = site.asked.load(Ordering::SeqCst);
        timeline.read(day(2014, 5, 13), day(2014, 5, 13), 400, NOW, |_, _| {}).await.unwrap();
        assert!(site.asked.load(Ordering::SeqCst) - before <= 4);
        // Before the first story there is nothing to ask for.
        let nothing = timeline.read(day(2007, 5, 13), day(2007, 5, 13), 400, NOW, |_, _| panic!()).await.unwrap();
        assert!(nothing.is_complete && nothing.pages == 0);
        let broken = Timeline::new(Arc::new(Site { pages: 5, at: |x| x, asked: AtomicU32::new(0), broken: true }));
        assert_eq!(broken.read(day(2014, 5, 13), day(2014, 5, 13), 400, NOW, |_, _| {}).await, Err(Failure::Unreadable));
    }

    #[test]
    fn a_card_gives_what_it_prints_and_nothing_else() {
        let card = |href: &str, date: &str, extra: &str| format!(r#"{CARD} "><a href="{href}">{extra}<h3 class="t">Titlu &amp; „ghilimele"</h3><time datetime="{date}">x</time></a></article>"#);
        let html = [
            card("https://stirileprotv.ro/stiri/social/primul-titlu.html?a=1&amp;b=2", "2012-05-14T17:28:00+03:00", r#"<source srcset="https://stirileprotv.ro/img/a.jpg?w=360&amp;x=1 360w, https://stirileprotv.ro/img/a.jpg?w=640 640w"><svg class="video-icon"></svg>"#),
            card("https://stirileprotv.ro/bizar/al-doilea-titlu.html", "2009-05-14T00:00:00+03:00", r#"<img src="/img/b.jpg">"#),
            card("https://stirileprotv.ro/bizar/al-treilea-titlu.html", "2000-01-01T00:00:00+02:00", ""),
            card("https://protv.md/bizar/al-patrulea-titlu.html", "2012-05-14T17:28:00+03:00", ""),
            card("https://www.sport.ro/bizar/al-cincilea-titlu.html", "2012-05-14T17:28:00+03:00", ""),
            card("https://stirileprotv.ro/bizar/al-doilea-titlu.html", "2009-05-14T00:00:00+03:00", ""),
            card("https://stirileprotv.ro/bizar/din-viitor.html", "2030-05-14T00:00:00+03:00", ""),
        ]
        .join("\n");
        let found = cards(&html, NOW);
        assert_eq!(found.len(), 4, "{found:#?}");
        assert_eq!(found[0].title, "Titlu & „ghilimele\"");
        assert_eq!(found[0].image_url.as_deref(), Some("https://stirileprotv.ro/img/a.jpg?w=640"));
        assert_eq!((found[0].has_video, found[1].has_video), (Some(true), Some(false)));
        assert_eq!(found[1].published, Some((day(2009, 5, 14).noon(), Precision::Day)));
        assert_eq!(found[1].image_url.as_deref(), Some("https://stirileprotv.ro/img/b.jpg"));
        assert_eq!((found[2].published, found[3].published), (None, None), "a stand-in and a future date are no dates");
        assert!(cards("<article class=\"alt-card\">", NOW).is_empty());
    }
}
