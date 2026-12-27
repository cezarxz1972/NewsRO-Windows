//! Leaves an address alone for a while when it keeps failing, so an outlet that is down costs a
//! refresh nothing and is not asked over and over while it recovers.
//!
//! After [`FAILURES`] failures in a row the host is paused for a minute, then twice as long after
//! every further failure, up to a quarter of an hour. The first request after a pause decides:
//! an answer ends it, another failure starts the next one. What the person asks for themselves
//! ("Reîmprospătează") goes through at any time. A site that names the pause it wants
//! (`Retry-After`) gets that one. No timer: the clock is read when a request is about to start.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

const FAILURES: u32 = 3;
const BASE_PAUSE_MS: i64 = 60_000;
const MAX_PAUSE_MS: i64 = 15 * 60_000;
/// A `Retry-After` longer than this is not believed.
const MAX_ASKED_MS: i64 = 3_600_000;

#[derive(Debug, Clone, Copy, Default)]
struct Host {
    failures: u32,
    until: i64,
    /// The site itself asked for this pause: a refresh waits for it too.
    was_asked: bool,
}

#[derive(Default)]
pub struct Breaker {
    hosts: Mutex<HashMap<String, Host>>,
}

fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default()
}

impl Breaker {
    fn hosts(&self) -> std::sync::MutexGuard<'_, HashMap<String, Host>> {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// May this address be asked now?
    pub fn admits(&self, url: &str, by_person: bool, now: i64) -> bool {
        self.hosts().get(&host(url)).is_none_or(|h| h.until <= now || (by_person && !h.was_asked))
    }

    /// How long the pause in force still lasts.
    pub fn remaining(&self, url: &str, now: i64) -> Option<Duration> {
        let until = self.hosts().get(&host(url))?.until;
        (until > now).then(|| Duration::from_millis((until - now) as u64))
    }

    pub fn failed(&self, url: &str, now: i64) {
        let mut hosts = self.hosts();
        let h = hosts.entry(host(url)).or_default();
        // Requests that were on their way together count once.
        if h.until > now {
            return;
        }
        h.failures += 1;
        h.was_asked = false;
        if h.failures >= FAILURES {
            h.until = now + (BASE_PAUSE_MS << (h.failures - FAILURES).min(8)).min(MAX_PAUSE_MS);
        }
    }

    /// The site answered "too many requests" or "not now" and said for how long.
    pub fn asked_to_wait(&self, url: &str, pause: Duration, now: i64) {
        let mut hosts = self.hosts();
        let h = hosts.entry(host(url)).or_default();
        h.until = h.until.max(now + (pause.as_millis() as i64).min(MAX_ASKED_MS));
        h.was_asked = true;
    }

    pub fn answered(&self, url: &str) {
        self.hosts().remove(&host(url));
    }

    /// Another network, another chance for every site.
    pub fn forget(&self) {
        self.hosts().clear();
    }
}

/// `Retry-After`: seconds, or the moment to come back.
pub fn retry_after(value: &str, now: i64) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value.trim()).ok()?.timestamp_millis();
    (at > now).then(|| Duration::from_millis((at - now) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = "https://observatornews.ro/rss/";
    const PAGE: &str = "https://observatornews.ro/";
    const OTHER: &str = "https://hotnews.ro/feed";
    const T: i64 = 1_798_000_000_000;

    #[test]
    fn three_failures_pause_one_host_and_the_pause_doubles_until_it_answers() {
        let b = Breaker::default();
        b.failed(FEED, T);
        b.failed(FEED, T);
        assert!(b.admits(FEED, false, T));
        b.failed(FEED, T);
        assert!(!b.admits(PAGE, false, T + 59_000) && b.admits(OTHER, false, T));
        assert!(b.admits(FEED, true, T + 1_000), "a refresh by the person always asks");
        b.failed(FEED, T + 1_000); // while paused: the same outage
        assert!(b.admits(FEED, false, T + 60_000));
        b.failed(FEED, T + 60_000);
        assert_eq!(b.remaining(FEED, T + 60_000), Some(Duration::from_secs(120)));
        for i in 0..20 {
            b.failed(FEED, T + 1_000_000 * (i + 1));
        }
        assert!(b.remaining(FEED, T + 20_000_000).unwrap() <= Duration::from_secs(900));
        b.answered(FEED);
        assert!(b.admits(FEED, false, T + 20_000_001));
        b.failed(FEED, T + 20_000_002);
        assert!(b.admits(FEED, false, T + 20_000_003), "the count starts again");
    }

    #[test]
    fn a_site_that_names_its_pause_gets_it_even_from_a_refresh() {
        let b = Breaker::default();
        b.asked_to_wait(FEED, Duration::from_secs(30), T);
        assert!(!b.admits(FEED, true, T + 29_000));
        assert!(b.admits(FEED, false, T + 30_000));
        b.asked_to_wait(OTHER, Duration::from_secs(864_000), T);
        assert!(b.admits(OTHER, false, T + 3_600_000), "a week is not believed");
        assert_eq!(retry_after("120", T), Some(Duration::from_secs(120)));
        assert_eq!(retry_after("Wed, 23 Dec 2026 04:26:50 GMT", T), Some(Duration::from_secs(10)));
        assert_eq!(retry_after("Wed, 23 Dec 2020 04:26:50 GMT", T), None);
        assert_eq!(retry_after("mâine", T), None);
    }
}
