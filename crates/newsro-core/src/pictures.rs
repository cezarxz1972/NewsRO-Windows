//! Which picture is downloaded, and when. No host may take every place, so one slow or silent
//! outlet never holds up the others' pictures, and a host that keeps refusing is left alone for a
//! while.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::net::NetError;

const DOWNLOADS: usize = 8;
const PER_HOST: usize = 4;
/// Refusals in a row before a host is left alone, and for how long (doubling).
const REFUSALS: u32 = 4;
const BASE_PAUSE: Duration = Duration::from_secs(2 * 60);
const MAX_PAUSE: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
struct Host {
    places: Option<Arc<Semaphore>>,
    refusals: u32,
    until: Option<Instant>,
}

pub struct Pictures {
    places: Arc<Semaphore>,
    hosts: Mutex<HashMap<String, Host>>,
    /// Pictures that do not exist or cannot be read: not asked again until a refresh.
    missing: Mutex<HashSet<String>>,
    /// Pictures being made right now, so the same one is never downloaded twice.
    running: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// Held while a picture downloads.
pub struct Place(#[allow(dead_code)] OwnedSemaphorePermit, #[allow(dead_code)] OwnedSemaphorePermit);

fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default()
}

/// The host refuses or does not answer, as opposed to one missing picture.
pub fn is_refusal(error: &NetError) -> bool {
    match error {
        NetError::Status(code) => matches!(code, 401 | 403 | 408 | 429 | 500..=599),
        NetError::TooLarge => false,
        _ => true,
    }
}

impl Default for Pictures {
    fn default() -> Self {
        Pictures {
            places: Arc::new(Semaphore::new(DOWNLOADS)),
            hosts: Mutex::default(),
            missing: Mutex::default(),
            running: Mutex::default(),
        }
    }
}

impl Pictures {
    fn hosts(&self) -> std::sync::MutexGuard<'_, HashMap<String, Host>> {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for a place to download from; None while the host is left alone.
    pub async fn place(&self, url: &str) -> Option<Place> {
        let name = host(url);
        if self.is_paused(&name) {
            return None;
        }
        let own = self.hosts().entry(name.clone()).or_default().places.get_or_insert_with(|| Arc::new(Semaphore::new(PER_HOST))).clone();
        // The host's own place first: waiting for it must not occupy one the others could use.
        let own = own.acquire_owned().await.ok()?;
        let place = self.places.clone().acquire_owned().await.ok()?;
        // It may have started refusing while this one waited.
        (!self.is_paused(&name)).then_some(Place(own, place))
    }

    fn is_paused(&self, name: &str) -> bool {
        self.hosts().get(name).and_then(|h| h.until).is_some_and(|until| Instant::now() < until)
    }

    fn missing(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.missing.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_missing(&self, url: &str) -> bool {
        self.missing().contains(url)
    }

    pub fn set_missing(&self, url: &str) {
        self.missing().insert(url.to_string());
    }

    pub fn answered(&self, url: &str) {
        if let Some(h) = self.hosts().get_mut(&host(url)) {
            h.refusals = 0;
            h.until = None;
        }
    }

    pub fn refused(&self, url: &str) {
        let mut hosts = self.hosts();
        let h = hosts.entry(host(url)).or_default();
        // Downloads that were already running belong to the refusal that started the pause.
        if h.until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        h.refusals += 1;
        if h.refusals >= REFUSALS {
            let pause = BASE_PAUSE * 2u32.pow((h.refusals - REFUSALS).min(4));
            h.until = Some(Instant::now() + pause.min(MAX_PAUSE));
        }
    }

    /// Asked for a refresh, or on another network: every host may answer again.
    pub fn forget_refusals(&self) {
        self.missing().clear();
        for h in self.hosts().values_mut() {
            h.refusals = 0;
            h.until = None;
        }
    }

    /// Callers with the same key take turns; the later ones find the picture cached.
    pub fn turn(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        running.retain(|_, turn| Arc::strong_count(turn) > 1);
        running.entry(key.to_string()).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOW: &str = "https://slow.ro/a.jpg";
    const FAST: &str = "https://fast.ro/a.jpg";

    async fn waits(p: &Pictures, url: &str) -> bool {
        tokio::time::timeout(Duration::from_millis(20), p.place(url)).await.is_err()
    }

    #[tokio::test]
    async fn one_slow_host_leaves_places_for_the_others() {
        let p = Pictures::default();
        let mut held = Vec::new();
        for _ in 0..PER_HOST {
            held.push(p.place(SLOW).await.unwrap());
        }
        assert!(waits(&p, SLOW).await, "the host has all its places");
        assert!(!waits(&p, FAST).await, "others go on");
    }

    #[tokio::test]
    async fn a_refusing_host_is_left_alone_until_a_refresh() {
        let p = Pictures::default();
        for _ in 0..REFUSALS - 1 {
            p.refused(SLOW);
        }
        assert!(p.place(SLOW).await.is_some());
        p.refused(SLOW);
        assert!(p.place(SLOW).await.is_none());
        assert!(p.place(FAST).await.is_some());
        p.forget_refusals();
        assert!(p.place(SLOW).await.is_some());
    }

    #[test]
    fn a_missing_picture_is_not_a_refusal() {
        assert!(!is_refusal(&NetError::Status(404)));
        assert!(is_refusal(&NetError::Status(403)) && is_refusal(&NetError::Status(503)) && is_refusal(&NetError::BrowserCheck));
    }
}
