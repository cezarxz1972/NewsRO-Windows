//! Keeps NewsRO polite towards each site, for every request it makes.
//!
//! - **Browser check:** when a site answers with a check meant for a person (Cloudflare's
//!   `cf-mitigated: challenge`), NewsRO does not try to get past it. All requests to that site stop
//!   for a cooldown that doubles with every further refusal, then a single one is let through to
//!   see whether the site answers normally again. The person can open the site and pass the check.
//! - **Crawl delay:** pages of sites whose robots.txt asks for a pause are requested that far apart.
//! - **Pages a second:** whatever asks for them, a site's pages never leave in one rush.
//!
//! Uses no timer: the clock is only read when a request is about to start.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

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
/// stirileprotv.ro in Dec 2026 after some 60 pages in half a minute, and again after two deep
/// searches in a row, so its pages are twice as far apart).
const PACED_BURST: i64 = 12;

fn paced_interval_ms(site: &str) -> i64 {
    if site == "stirileprotv.ro" { 2_000 } else { 1_000 }
}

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

    pub fn record_browser_check(&self, url: &str, now: i64) {
        let mut state = self.state();
        let key = site(url);
        let previous = state.blocks.get(&key).copied();
        // Requests that were already on their way count as one refusal with the first.
        if previous.is_some_and(|p| p.until - now > TRIAL_WINDOW_MS) {
            return;
        }
        let refusals = previous.map_or(0, |p| p.refusals) + 1;
        let cooldown = (BASE_COOLDOWN_MS << (refusals - 1).min(10)).min(MAX_COOLDOWN_MS);
        let block = Block { refusals, until: now + cooldown, last_forced: previous.and_then(|p| p.last_forced), trial_start: previous.and_then(|p| p.trial_start) };
        state.blocks.insert(key, block);
    }

    /// The site answered a page normally.
    pub fn record_answer(&self, url: &str) {
        self.state().blocks.remove(&site(url));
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

    /// Takes the next free moment for a page of an archive being read through; returns how long to
    /// wait for it. Articles the person opens do not go through here and never wait.
    /// Listings and the pages of single results share one allowance: the site counts them together.
    pub fn reserve_paced(&self, url: &str, now: i64) -> Duration {
        self.reserve_burst(url, PACED_BURST, now)
    }

    fn reserve_burst(&self, url: &str, burst: i64, now: i64) -> Duration {
        let key = site(url);
        let interval = paced_interval_ms(&key);
        take_turn(&mut self.state().full_at, key, burst, interval, now)
    }

    /// Every page request takes a turn here right before it leaves; returns how long to wait.
    pub fn reserve_page(&self, url: &str, now: i64) -> Duration {
        take_turn(&mut self.state().rush_full_at, site(url), RUSH_BURST, RUSH_INTERVAL_MS, now)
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
        gate.record_browser_check(PAGE, T);
        assert!(!gate.admits(PAGE, false, T + 10_000));
        assert!(gate.is_blocked(PHOTO));
        assert!(gate.admits(OTHER, false, T + 10_000) && !gate.is_blocked(OTHER));
    }

    #[test]
    fn one_trial_after_the_pause_then_doubling_then_an_answer_ends_it() {
        let gate = SiteGate::default();
        gate.record_browser_check(PAGE, T);
        gate.record_browser_check(PAGE, T + 1_000); // sent with the first one: the same refusal
        assert!(gate.admits(PAGE, false, T + 1_801_000));
        assert!(gate.admits(PAGE, false, T + 1_802_000), "the feed and Latest are one trial");
        assert!(!gate.admits(PAGE, false, T + 1_810_000));
        gate.record_browser_check(PAGE, T + 1_803_000);
        assert!(!gate.admits(PAGE, false, T + 1_803_000 + 3_500_000));
        assert!(gate.admits(PAGE, false, T + 1_803_000 + 3_601_000));
        gate.record_answer(PAGE);
        assert!(gate.admits(PAGE, false, T + 1_803_000 + 3_602_000) && !gate.is_blocked(PHOTO));
    }

    #[test]
    fn a_refresh_may_try_once_a_minute_and_another_network_starts_fresh() {
        let gate = SiteGate::default();
        gate.record_browser_check(PAGE, T);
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
    fn a_long_reading_is_spaced_out_after_the_first_pages_protvs_twice_as_far() {
        let gate = SiteGate::default();
        let page = "https://stirileprotv.ro/autor/sabrina-saghin/";
        let waits = |url: &str| -> Vec<u128> { (0..5).map(|_| gate.reserve_burst(url, 3, T).as_millis()).collect() };
        assert_eq!(waits(page), [0, 0, 0, 2_000, 4_000]);
        assert_eq!(waits(OTHER), [0, 0, 0, 1_000, 2_000]);
        // A result's own page waits behind the listings, and the subdomains count too.
        assert_eq!(gate.reserve_burst("https://www.stirileprotv.ro/stiri/a.html", 3, T).as_millis(), 6_000);
        // The allowance fills up again.
        assert!(gate.reserve_burst(page, 3, T + 60_000).is_zero());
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
}
