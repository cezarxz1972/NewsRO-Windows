//! "Stare surse & endpoint-uri": how each outlet answered the last time the app asked it anyway.
//! Kept in memory only; nothing here ever starts a request.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use serde::Serialize;

use crate::model::Source;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Channel {
    Feed,
    Latest,
    Archive,
}

impl Channel {
    pub fn label(self) -> &'static str {
        match self {
            Channel::Feed => "Flux",
            Channel::Latest => "Ultimele",
            Channel::Archive => "Arhivă",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    Healthy,
    /// A backup route brought the news.
    Degraded,
    Down,
}

/// Which way the news came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub endpoint: &'static str,
    pub is_primary: bool,
}

impl Route {
    pub fn primary(endpoint: &'static str) -> Route {
        Route { endpoint, is_primary: true }
    }

    pub fn fallback(endpoint: &'static str) -> Route {
        Route { endpoint, is_primary: false }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Check {
    at: i64,
    items: usize,
    route: Route,
    /// Why the main route failed.
    error: Option<String>,
}

impl Check {
    fn level(&self) -> Level {
        if self.items == 0 && self.error.is_some() {
            Level::Down
        } else if self.route.is_primary {
            Level::Healthy
        } else {
            Level::Degraded
        }
    }

    fn strategy(&self) -> String {
        format!("{} · {}", if self.route.is_primary { "Primar" } else { "Fallback" }, self.route.endpoint)
    }
}

/// One row of the table in Settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub source: Source,
    /// None: not asked yet in this session.
    pub level: Option<Level>,
    pub items: Option<usize>,
    pub strategy: Option<String>,
    pub checked_at: Option<i64>,
    /// One sentence per channel.
    pub details: Vec<String>,
}

#[derive(Default)]
pub struct Tracker {
    checks: Mutex<HashMap<Source, BTreeMap<Channel, Check>>>,
    /// The last failure of each address, until it answers again.
    failures: Mutex<HashMap<String, String>>,
}

impl Tracker {
    pub fn note_answer(&self, url: &str, error: Option<String>) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        match error {
            Some(reason) => {
                if failures.len() >= 200 {
                    failures.clear();
                }
                failures.insert(url.to_string(), reason);
            }
            None => {
                failures.remove(url);
            }
        }
    }

    pub fn failure(&self, url: &str) -> Option<String> {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).get(url).cloned()
    }

    pub fn record(&self, source: Source, channel: Channel, items: usize, route: Route, error: Option<String>, now: i64) {
        let check = Check { at: now, items, route, error };
        self.checks.lock().unwrap_or_else(|e| e.into_inner()).entry(source).or_default().insert(channel, check);
    }

    /// One row per outlet, in sidebar order.
    pub fn reports(&self) -> Vec<Report> {
        let checks = self.checks.lock().unwrap_or_else(|e| e.into_inner());
        Source::active()
            .into_iter()
            .map(|source| {
                let empty = BTreeMap::new();
                let known = checks.get(&source).unwrap_or(&empty);
                let shown = known.values().next();
                // An empty archive search is not an outage.
                let live = known.iter().filter(|(c, _)| **c != Channel::Archive).map(|(_, k)| k.level()).max();
                Report {
                    source,
                    level: live.or(known.get(&Channel::Archive).map(Check::level)),
                    items: shown.map(|c| c.items),
                    strategy: shown.map(Check::strategy),
                    checked_at: known.values().map(|c| c.at).max(),
                    details: known
                        .iter()
                        .map(|(channel, c)| {
                            let news = crate::text::counted(c.items, "știre", "știri");
                            let error = c.error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default();
                            format!("{}: {}, {news}{error}", channel.label(), c.strategy())
                        })
                        .collect(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_live_channels() {
        let t = Tracker::default();
        assert!(t.reports().iter().all(|r| r.level.is_none() && r.items.is_none()));
        t.record(Source::Digi24, Channel::Archive, 0, Route::primary("Căutare"), Some("HTTP 500".into()), 1);
        t.record(Source::Digi24, Channel::Feed, 30, Route::primary("RSS"), None, 2);
        t.record(Source::Protv, Channel::Feed, 12, Route::fallback("Pagina principală"), Some("HTTP 503".into()), 2);
        t.record(Source::Protv, Channel::Latest, 0, Route::primary("RSS"), Some("HTTP 503".into()), 3);
        let all = t.reports();
        let row = |s: Source| all.iter().find(|r| r.source == s).unwrap();
        assert_eq!(row(Source::Digi24).level, Some(Level::Healthy));
        assert_eq!((row(Source::Digi24).items, row(Source::Digi24).checked_at), (Some(30), Some(2)));
        assert_eq!(row(Source::Protv).level, Some(Level::Down));
        assert_eq!(row(Source::Protv).details[0], "Flux: Fallback · Pagina principală, 12 știri (HTTP 503)");
        t.note_answer("u", Some("x".into()));
        assert_eq!(t.failure("u").as_deref(), Some("x"));
        t.note_answer("u", None);
        assert_eq!(t.failure("u"), None);
    }
}
