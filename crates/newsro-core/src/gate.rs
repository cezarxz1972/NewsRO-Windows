//! Keeps NewsRO polite towards each site, for every request it makes.
//!
//! - **Browser check:** when a site answers with a check meant for a person (Cloudflare's
//!   `cf-mitigated: challenge`), NewsRO does not try to get past it. All requests to that site stop
//!   for a cooldown that doubles with every further refusal, then a single one is let through to
//!   see whether the site answers normally again. The person can open the site and pass the check.
//! - **Allowance:** stirileprotv.ro asks for its check after a few dozen pages in a few minutes,
//!   however slowly they follow each other. Every page counts, but only unhurried readings
//!   (archives, thumbnails and bylines read ahead) wait when it runs low; what the person opens
//!   never does.
//! - **Crawl delay:** pages of sites whose robots.txt asks for a pause are requested that far apart.
//! - **Pages a second:** whatever asks for them, a site's pages never leave in one rush.
//!
//! Uses no timer: the clock is only read when a request is about to start.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use crate::dates::to_local;
use crate::net::NetError;

const BASE_COOLDOWN_MS: i64 = 30 * 60_000;
const MAX_COOLDOWN_MS: i64 = 6 * 3_600_000;
/// How long one trial may take before another is allowed, and the pause between asked-for trials.
const TRIAL_WINDOW_MS: i64 = 60_000;
/// The feed and Latest ask at the same moment: both belong to one trial.
const TRIAL_BURST_MS: i64 = 3_000;

/// `Crawl-delay` in robots.txt (agerpres.ro: 1 s, checked Dec 2026).
fn crawl_delay_ms(site: &str) -> Option<i64> {
    (site == "agerpres.ro").then_some(1_000)
}

/// kanald.ro asks for ten seconds between requests. What a person opens or refreshes is not a
/// crawl; what the app reads on its own (bylines of stories nobody opened) keeps to it.
fn background_delay_ms(site: &str) -> i64 {
    if site == "kanald.ro" { 10_000 } else { crawl_delay_ms(site).unwrap_or(0) }
}

/// After a first handful, which a search needs at once, pages of a long reading follow one per
/// second. Asked for hundreds at once, sites answer with a check meant for a person (seen on
/// stirileprotv.ro in Dec 2026 after some 60 pages in half a minute, and again after about 25 in a
/// minute and a half, so its pages are five times as far apart).
pub const PACED_BURST: i64 = 10;

fn paced_interval_ms(site: &str) -> i64 {
    if site == "stirileprotv.ro" { 5_000 } else { 1_000 }
}

/// Most pages asked of a site within a window of milliseconds (measured in Dec 2026: 53 pages, 6 s
/// apart, were too many, and once about 25 within a minute and a half; five minutes later the site
/// answered again).
fn allowance(site: &str) -> Option<(usize, i64)> {
    (site == "stirileprotv.ro").then_some((32, 300_000))
}

/// Pages of an allowance that readings which only complete a page leave to the archive the person
/// waits for.
pub const COURTESY: usize = 16;
/// The same for what a card on screen lacks (byline, picture).
pub const VISIBLE_COURTESY: usize = 8;

/// Digi24's firewall drops every packet of a reader who asks for some 30 pages within two seconds,
/// for more than ten minutes (measured from several networks, Dec 2026: 4 pages at a time without a
/// pause were cut off at page 29; 80 pages in ten seconds and 160 in fifty were all answered).
/// Bylines, results and the story on screen together could reach that, and Digi24 then read as
/// "nu a răspuns" in every search. After [`RUSH_BURST`] pages at once, a site gets four a second.
const RUSH_BURST: i64 = 8;
const RUSH_INTERVAL_MS: i64 = 250;

/// "foto.agerpres.ro" → "agerpres.ro": a site's subdomains share one block.
fn site(url: &str) -> String {
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    labels[labels.len().saturating_sub(2)..].join(".")
}

/// The first full minute after a moment: "05:53".
pub fn clock(at: i64) -> String {
    to_local(at + 59_000).format("%H:%M").to_string()
}

/// Whether only a few pages of this site may be read in a few minutes.
pub fn is_slow(url: &str) -> bool {
    allowance(&site(url)).is_some()
}

/// Whether the site asks crawlers to go slowly, so optional background reads skip it.
pub fn asks_for_crawl_delay(url: &str) -> bool {
    crawl_delay_ms(&site(url)).is_some()
}

#[derive(Clone, Copy)]
struct Block {
    refusals: u32,
    until: i64,
    last_forced: Option<i64>,
    trial_start: Option<i64>,
}

#[derive(Default)]
struct State {
    blocks: HashMap<String, Block>,
    next_slot: HashMap<String, i64>,
    /// Per site: when the allowance of a long reading is full again.
    full_at: HashMap<String, i64>,
    /// The same for every page the app asks for, whatever the reason.
    rush_full_at: HashMap<String, i64>,
    /// When the app last read a page of this site on its own.
    background_at: HashMap<String, i64>,
    /// When pages of the sites with an [`allowance`] were asked for.
    asked: HashMap<String, VecDeque<i64>>,
}

/// Takes one turn of an allowance of `burst` that fills up again by one every `interval`; returns
/// how long to wait for it.
fn take_turn(full_at: &mut HashMap<String, i64>, key: String, burst: i64, interval: i64, now: i64) -> Duration {
    let full = now.max(full_at.get(&key).copied().unwrap_or(now)) + interval;
    full_at.insert(key, full);
    Duration::from_millis((full - now - burst * interval).max(0) as u64)
}

#[derive(Default)]
pub struct SiteGate {
    state: Mutex<State>,
}

impl SiteGate {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a page request may start now. While a site is blocked only a trial may start: one
    /// after the cooldown, or one per minute when the person asks for a refresh.
    pub fn admits(&self, url: &str, forced: bool, now: i64) -> bool {
        let mut state = self.state();
        let Some(block) = state.blocks.get_mut(&site(url)) else { return true };
        if block.trial_start.is_some_and(|t| (0..TRIAL_BURST_MS).contains(&(now - t))) {
            return true;
        }
        if block.until <= now {
            block.until = now + TRIAL_WINDOW_MS;
        } else if forced && block.last_forced.is_none_or(|t| now - t >= TRIAL_WINDOW_MS) {
            block.last_forced = Some(now);
        } else {
            return false;
        }
        block.trial_start = Some(now);
        true
    }

    /// Pictures wait for the site's pages to work again; they are never the trial.
    pub fn is_blocked(&self, url: &str) -> bool {
        self.state().blocks.contains_key(&site(url))
    }

    /// Why this site is not asked now, and until when, in words for the person; None when it may be.
    pub fn refusal(&self, url: &str, now: i64) -> Option<String> {
        let block = self.state().blocks.get(&site(url)).copied()?;
        let check = NetError::BrowserCheck;
        Some(if block.until > now { format!("{check}; NewsRO revine după {}", clock(block.until)) } else { check.to_string() })
    }

    /// `is_rate_limit`: the check came as "429 Too Many Requests", which passes sooner.
    pub fn record_browser_check(&self, url: &str, is_rate_limit: bool, now: i64) {
        let mut state = self.state();
        let key = site(url);
        let previous = state.blocks.get(&key).copied();
        // Requests that were already on their way count as one refusal with the first.
        if previous.is_some_and(|p| p.until - now > TRIAL_WINDOW_MS) {
            return;
        }
        let refusals = previous.map_or(0, |p| p.refusals) + 1;
        let base = if is_rate_limit { BASE_COOLDOWN_MS / 3 } else { BASE_COOLDOWN_MS };
        let cooldown = (base << (refusals - 1).min(10)).min(MAX_COOLDOWN_MS);
        let block = Block { refusals, until: now + cooldown, last_forced: previous.and_then(|p| p.last_forced), trial_start: previous.and_then(|p| p.trial_start) };
        state.blocks.insert(key, block);
    }

    /// The site answered a page normally.
    pub fn record_answer(&self, url: &str) {
        self.state().blocks.remove(&site(url));
    }

    /// A page of this site is being asked for, by whoever.
    pub fn record_request(&self, url: &str, now: i64) {
        let key = site(url);
        let Some((_, window)) = allowance(&key) else { return };
        let mut state = self.state();
        let asked = state.asked.entry(key).or_default();
        asked.retain(|at| (0..window).contains(&(now - at)));
        asked.push_back(now);
    }

    /// How long an unhurried reading should wait before its next page of this site. `spare`: pages
    /// left to more pressing readings.
    pub fn pause(&self, url: &str, spare: usize, now: i64) -> Duration {
        let key = site(url);
        let Some((pages, window)) = allowance(&key) else { return Duration::ZERO };
        let state = self.state();
        let recent: Vec<i64> = state.asked.get(&key).into_iter().flatten().copied().filter(|at| (0..window).contains(&(now - at))).collect();
        let pages = pages.saturating_sub(spare).max(1);
        match recent.len().checked_sub(pages) {
            Some(first) => Duration::from_millis((recent[first] + window - now).max(100) as u64),
            None => Duration::ZERO,
        }
    }

    /// How many pages of this site may be asked for within the next moments, `spare` left to others.
    pub fn room(&self, url: &str, spare: usize, now: i64) -> usize {
        let key = site(url);
        let Some((pages, window)) = allowance(&key) else { return usize::MAX };
        let state = self.state();
        let recent = state.asked.get(&key).into_iter().flatten().filter(|at| (0..window).contains(&(now - **at))).count();
        pages.saturating_sub(spare).saturating_sub(recent)
    }

    /// The PC joined another network. Sites judge the connection, so what one network was refused
    /// says nothing about the next. Returns whether any site was blocked.
    pub fn network_changed(&self) -> bool {
        let mut state = self.state();
        let any = !state.blocks.is_empty();
        state.blocks.clear();
        any
    }

    /// May the app read a page of this site on its own now? If so, that turn is taken.
    pub fn takes_background_turn(&self, url: &str, now: i64) -> bool {
        let key = site(url);
        let delay = background_delay_ms(&key);
        if delay == 0 {
            return true;
        }
        let mut state = self.state();
        if state.background_at.get(&key).is_some_and(|at| (0..delay).contains(&(now - at))) {
            return false;
        }
        state.background_at.insert(key, now);
        true
    }

    /// Reserves the next free moment for a page of this site; returns how long to wait for it.
    pub fn reserve_slot(&self, url: &str, now: i64) -> Duration {
        let key = site(url);
        let Some(delay) = crawl_delay_ms(&key) else { return Duration::ZERO };
        let mut state = self.state();
        let start = now.max(state.next_slot.get(&key).copied().unwrap_or(now));
        state.next_slot.insert(key, start + delay);
        Duration::from_millis((start - now) as u64)
    }

    /// Takes the next free moment for a page of an archive being read through, `burst` of them at
    /// once at most; returns how long to wait for it. Articles the person opens do not go through
    /// here and never wait. Listings and the pages of single results share one allowance: the site
    /// counts them together.
    pub fn reserve_paced(&self, url: &str, burst: i64, now: i64) -> Duration {
        let key = site(url);
        let interval = paced_interval_ms(&key);
        take_turn(&mut self.state().full_at, key, burst, interval, now)
    }

    /// Every page request takes a turn here right before it leaves; returns how long to wait.
    pub fn reserve_page(&self, url: &str, now: i64) -> Duration {
        take_turn(&mut self.state().rush_full_at, site(url), RUSH_BURST, RUSH_INTERVAL_MS, now)
    }

    /// The turn of a page given up while it waited goes to the next one.
    pub fn release_page(&self, url: &str) {
        if let Some(full) = self.state().rush_full_at.get_mut(&site(url)) {
            *full -= RUSH_INTERVAL_MS;
        }
    }

    /// A page nobody waits for any more takes no one's turn.
    pub fn release_paced(&self, url: &str) {
        let key = site(url);
        let interval = paced_interval_ms(&key);
        if let Some(full) = self.state().full_at.get_mut(&key) {
            *full -= interval;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://agerpres.ro/politic";
    const PHOTO: &str = "https://foto.agerpres.ro/storage/1.jpg";
    const OTHER: &str = "https://www.digi24.ro/rss";
    const T: i64 = 1_798_000_000_000;

    #[test]
    fn a_check_stops_the_whole_site_pictures_included_and_no_other() {
        let gate = SiteGate::default();
        gate.record_browser_check(PAGE, false, T);
        assert!(!gate.admits(PAGE, false, T + 10_000));
        assert!(gate.is_blocked(PHOTO));
        assert!(gate.refusal(PHOTO, T + 10_000).is_some_and(|r| r == format!("site-ul cere o verificare în browser; NewsRO revine după {}", clock(T + 1_800_000))));
        assert_eq!(gate.refusal(PAGE, T + 1_900_000).as_deref(), Some("site-ul cere o verificare în browser"));
        assert_eq!(gate.refusal(OTHER, T), None);
        assert!(gate.admits(OTHER, false, T + 10_000) && !gate.is_blocked(OTHER));
    }

    #[test]
    fn one_trial_after_the_pause_then_doubling_then_an_answer_ends_it() {
        let gate = SiteGate::default();
        gate.record_browser_check(PAGE, false, T);
        gate.record_browser_check(PAGE, false, T + 1_000); // sent with the first one: the same refusal
        assert!(gate.admits(PAGE, false, T + 1_801_000));
        assert!(gate.admits(PAGE, false, T + 1_802_000), "the feed and Latest are one trial");
        assert!(!gate.admits(PAGE, false, T + 1_810_000));
        gate.record_browser_check(PAGE, false, T + 1_803_000);
        assert!(!gate.admits(PAGE, false, T + 1_803_000 + 3_500_000));
        assert!(gate.admits(PAGE, false, T + 1_803_000 + 3_601_000));
        gate.record_answer(PAGE);
        assert!(gate.admits(PAGE, false, T + 1_803_000 + 3_602_000) && !gate.is_blocked(PHOTO));
    }

    #[test]
    fn a_refresh_may_try_once_a_minute_and_another_network_starts_fresh() {
        let gate = SiteGate::default();
        gate.record_browser_check(PAGE, false, T);
        assert!(gate.admits(PAGE, true, T + 5_000) && gate.admits(PAGE, true, T + 6_000));
        assert!(!gate.admits(PAGE, true, T + 20_000));
        assert!(gate.admits(PAGE, true, T + 70_000));
        assert!(gate.network_changed());
        assert!(gate.admits(PAGE, false, T + 71_000) && !gate.is_blocked(PHOTO));
        assert!(!gate.network_changed());
    }

    #[test]
    fn agerpres_pages_are_a_second_apart_as_its_robots_txt_asks() {
        let gate = SiteGate::default();
        let waits: Vec<u128> = [T, T, T, T + 60_000].iter().map(|t| gate.reserve_slot(PAGE, *t).as_millis()).collect();
        assert_eq!(waits, [0, 1_000, 2_000, 0]);
        assert!(gate.reserve_slot(OTHER, T).is_zero() && gate.reserve_slot(OTHER, T).is_zero());
        assert!(asks_for_crawl_delay(PHOTO) && !asks_for_crawl_delay(OTHER));
    }

    #[test]
    fn unasked_reading_keeps_the_ten_seconds_kanal_d_asks_for() {
        let gate = SiteGate::default();
        let story = "https://www.kanald.ro/o-stire-1234567";
        assert!(gate.takes_background_turn(story, T));
        assert!(!gate.takes_background_turn(story, T + 9_000));
        assert!(gate.takes_background_turn(story, T + 10_000));
        assert!(gate.takes_background_turn(OTHER, T) && gate.takes_background_turn(OTHER, T));
        assert!(gate.reserve_slot(story, T).is_zero(), "opening an article never waits");
    }

    #[test]
    fn a_long_reading_is_spaced_out_after_the_first_pages_protvs_five_times_as_far() {
        let gate = SiteGate::default();
        let page = "https://stirileprotv.ro/autor/sabrina-saghin/";
        let waits = |url: &str| -> Vec<u128> { (0..5).map(|_| gate.reserve_paced(url, 3, T).as_millis()).collect() };
        assert_eq!(waits(page), [0, 0, 0, 5_000, 10_000]);
        assert_eq!(waits(OTHER), [0, 0, 0, 1_000, 2_000]);
        // A result's own page waits behind the listings, and the subdomains count too.
        assert_eq!(gate.reserve_paced("https://www.stirileprotv.ro/stiri/a.html", 3, T).as_millis(), 15_000);
        // The allowance fills up again.
        assert!(gate.reserve_paced(page, 3, T + 60_000).is_zero());
    }

    #[test]
    fn protv_gives_thirty_two_pages_in_five_minutes_to_everyone_together() {
        let gate = SiteGate::default();
        let page = "https://stirileprotv.ro/ultimele-stiri/?page=9000";
        for i in 0..31 {
            assert!(gate.pause(page, 0, T + i * 1_000).is_zero(), "{i}");
            gate.record_request(if i % 2 == 0 { page } else { "https://www.stirileprotv.ro/stiri/a.html" }, T + i * 1_000);
        }
        // What only completes a page stopped earlier, so that one place is still free here.
        assert!(!gate.pause(page, COURTESY, T + 40_000).is_zero() && gate.pause(page, 0, T + 40_000).is_zero());
        gate.record_request(page, T + 40_000);
        assert_eq!(gate.pause(page, 0, T + 40_000).as_millis(), 260_000, "until the first page is five minutes old");
        assert!(gate.pause(page, 0, T + 300_000).is_zero());
        gate.record_request(OTHER, T);
        assert!(gate.pause(OTHER, 0, T).is_zero() && is_slow(page) && !is_slow(OTHER));
        // Given back when nobody waits for the page any more.
        let gate = SiteGate::default();
        (0..PACED_BURST).for_each(|_| assert!(gate.reserve_paced(page, PACED_BURST, T).is_zero()));
        assert_eq!(gate.reserve_paced(page, PACED_BURST, T).as_millis(), 5_000);
        gate.release_paced(page);
        assert_eq!(gate.reserve_paced(page, PACED_BURST, T).as_millis(), 5_000);
    }

    #[test]
    fn a_check_for_too_many_pages_passes_sooner() {
        let gate = SiteGate::default();
        gate.record_browser_check(PAGE, true, T);
        assert!(!gate.admits(PAGE, false, T + 599_000));
        assert!(gate.admits(PAGE, false, T + 601_000));
    }

    #[test]
    fn no_site_gets_its_pages_in_one_rush() {
        let gate = SiteGate::default();
        // 60 pages wanted at the same moment: when does each leave?
        let sent: Vec<u128> = (0..60).map(|_| gate.reserve_page(OTHER, T).as_millis()).collect();
        assert!(sent[..8].iter().all(|w| *w == 0) && sent[8] == 250);
        let most = |window: u128| sent.iter().map(|from| sent.iter().filter(|w| (*from..from + window).contains(w)).count()).max().unwrap();
        assert!(most(2_000) <= 16 && most(10_000) <= 48, "Digi24 closes at about 28 in two seconds");
        assert!(gate.reserve_page(PAGE, T).is_zero(), "another site has its own");
        assert!(gate.reserve_page(OTHER, T + 60_000).is_zero(), "and the allowance fills up again");
    }

    #[test]
    fn a_page_given_up_leaves_its_turn_to_the_next() {
        let gate = SiteGate::default();
        for _ in 0..8 {
            gate.reserve_page(OTHER, T);
        }
        assert_eq!(gate.reserve_page(OTHER, T).as_millis(), 250);
        gate.release_page(OTHER);
        assert_eq!(gate.reserve_page(OTHER, T).as_millis(), 250);
        assert_eq!(gate.reserve_page(OTHER, T).as_millis(), 500);
    }
}
