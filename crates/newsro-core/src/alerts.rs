//! Alert rules: which fresh articles deserve a Windows notification, and how they are grouped.

use std::collections::HashSet;

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::model::{Article, Precision, Source};
use crate::dates::now_ms;
use crate::store::{Result, Store};
use crate::sync::{Kind, ALERTS_ID};
use crate::sync_store::note_change;
use crate::text::fold;

pub(crate) const KEY: &str = "alertSettings";
/// Nothing older than this ever notifies.
const MAX_AGE_MS: i64 = 3 * 3_600_000;
/// More matches than this at once become one summary.
pub const MAX_INDIVIDUAL: usize = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertMode {
    /// Any keyword in any outlet, or any story of a watched outlet.
    #[default]
    KeywordOrSource,
    /// A keyword, only in the watched outlets (all when none is watched).
    KeywordInSources,
}

/// No notification between these hours (23–7 wraps midnight).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietHours {
    pub start: u32,
    pub end: u32,
}

impl QuietHours {
    pub fn contains(self, hour: u32) -> bool {
        if self.start <= self.end {
            (self.start..self.end).contains(&hour)
        } else {
            hour >= self.start || hour < self.end
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AlertSettings {
    pub is_enabled: bool,
    pub keywords: Vec<String>,
    /// Watched source ids.
    pub sources: Vec<String>,
    pub mode: AlertMode,
    pub quiet: Option<QuietHours>,
    /// Minutes between background checks (15 or 30); 0 = only while the app refreshes.
    pub background_minutes: u32,
    /// When alerts were switched on: nothing published earlier notifies.
    pub enabled_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlertItem {
    pub article: Article,
    /// "Cuvânt-cheie: buget" or "Sursă urmărită: Digi24".
    pub reason: String,
}

impl AlertSettings {
    /// NewsRO stays near the clock when its window closes.
    pub fn keeps_running(&self) -> bool {
        self.is_enabled && self.background_minutes > 0
    }

    pub fn has_rules(&self) -> bool {
        self.keywords.iter().any(|k| !fold(k).is_empty()) || (self.mode == AlertMode::KeywordOrSource && !self.sources.is_empty())
    }

    /// Trims, drops repeats (ignoring case and diacritics) and stamps the moment of switching on.
    pub fn cleaned(mut self, previous: &AlertSettings, now: i64) -> AlertSettings {
        let mut seen = HashSet::new();
        self.keywords = self.keywords.iter().map(|k| k.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|k| !fold(k).is_empty() && seen.insert(fold(k))).collect();
        self.background_minutes = if self.background_minutes == 0 { 0 } else { self.background_minutes.clamp(15, 60) };
        self.enabled_at = match (self.is_enabled, previous.is_enabled) {
            (true, true) => previous.enabled_at,
            (true, false) => Some(now),
            _ => None,
        };
        self
    }

    fn reason(&self, a: &Article) -> Option<String> {
        if a.is_noise {
            return None;
        }
        // Whole-word prefix: "guvern" finds "Guvernul", "taxa" misses "sintaxa".
        let text = format!(" {} ", fold(&format!("{} {}", a.title, a.summary)));
        let keyword = self.keywords.iter().find(|k| {
            let k = fold(k);
            !k.is_empty() && text.contains(&format!(" {k}"))
        });
        let watched = self.sources.iter().any(|s| s == a.source.id());
        match (self.mode, keyword) {
            (AlertMode::KeywordInSources, _) if !watched && !self.sources.is_empty() => None,
            (_, Some(k)) => Some(format!("Cuvânt-cheie: {k}")),
            (AlertMode::KeywordOrSource, None) if watched => Some(format!("Sursă urmărită: {}", Source::display_name(a.source))),
            _ => None,
        }
    }

    /// Fresh matches, newest first. `hour` is the PC's local hour, for the quiet hours.
    pub fn candidates(&self, articles: &[Article], now: i64, hour: u32) -> Vec<AlertItem> {
        if !self.is_enabled || !self.has_rules() || self.quiet.is_some_and(|q| q.contains(hour)) {
            return Vec::new();
        }
        let since = (now - MAX_AGE_MS).max(self.enabled_at.unwrap_or(0));
        let mut seen = HashSet::new();
        let mut fresh: Vec<&Article> = articles
            .iter()
            .filter(|a| (since..=now + 600_000).contains(&a.published_at) && a.precision.is_none_or(|p| p > Precision::Day) && seen.insert(&a.id))
            .collect();
        fresh.sort_by_key(|a| std::cmp::Reverse(a.published_at));
        fresh.into_iter().filter_map(|a| self.reason(a).map(|reason| AlertItem { article: a.clone(), reason })).collect()
    }
}

impl Store {
    pub fn alert_settings(&self) -> AlertSettings {
        Self::read_alerts(&self.conn()).unwrap_or_default()
    }

    pub(crate) fn read_alerts(conn: &rusqlite::Connection) -> Result<AlertSettings> {
        Ok(Self::read_setting(conn, KEY)?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    pub fn set_alert_settings(&self, settings: &AlertSettings) -> Result<()> {
        {
            let conn = self.conn();
            if *settings == Self::read_alerts(&conn)? {
                return Ok(());
            }
            Self::write_setting(&conn, KEY, &serde_json::to_string(settings)?)?;
            note_change(&conn, Kind::Alerts, ALERTS_ID, now_ms())?;
        }
        self.changed_by_person();
        Ok(())
    }

    /// Keeps only the items never notified before and remembers them.
    pub fn claim_alerts(&self, items: Vec<AlertItem>, now: i64) -> Result<Vec<AlertItem>> {
        let conn = self.conn();
        conn.execute("DELETE FROM sent_alerts WHERE sent_at < ?1", params![now - 30 * 24 * 3_600_000])?;
        let mut insert = conn.prepare("INSERT OR IGNORE INTO sent_alerts (id, sent_at) VALUES (?1, ?2)")?;
        let mut fresh = Vec::new();
        for item in items {
            if insert.execute(params![item.article.id, now])? > 0 {
                fresh.push(item);
            }
        }
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{make_article, ArticleInput};

    const NOW: i64 = 1_800_000_000_000;

    fn article(title: &str, source: Source, minutes_ago: i64) -> Article {
        let url = format!("https://x.ro/{}", fold(title).replace(' ', "-"));
        make_article(ArticleInput { url: &url, title: title.into(), summary: String::new(), image_url: None, published_at: NOW - minutes_ago * 60_000, source, raw_category: None, author: None })
    }

    fn rules(keywords: &[&str], sources: &[&str], mode: AlertMode) -> AlertSettings {
        let raw = AlertSettings { is_enabled: true, keywords: keywords.iter().map(|k| k.to_string()).collect(), sources: sources.iter().map(|s| s.to_string()).collect(), mode, ..Default::default() };
        raw.cleaned(&AlertSettings::default(), NOW - 3_600_000)
    }

    #[test]
    fn keywords_ignore_diacritics_and_start_at_a_word() {
        let r = rules(&["alerta  meteo", "ALERTĂ METEO", "taxa"], &[], AlertMode::KeywordOrSource);
        assert_eq!(r.keywords, ["alerta meteo", "taxa"]);
        let list = [article("ALERTĂ METEO în Moldova", Source::Digi24, 5), article("Sintaxa limbii române", Source::Digi24, 6), article("Taxele cresc", Source::Digi24, 7)];
        let hits = r.candidates(&list, NOW, 12);
        assert_eq!(hits.len(), 1, "\"taxa\" is not a prefix of \"taxele\"");
        assert_eq!(hits[0].reason, "Cuvânt-cheie: alerta meteo");
    }

    #[test]
    fn modes_age_and_quiet_hours() {
        let list = [article("Guvernul la Digi", Source::Digi24, 5), article("Guvernul la Protv", Source::Protv, 6), article("Fotbal la Digi", Source::Digi24, 7), article("Guvernul de ieri", Source::Digi24, 90)];
        let count = |r: &AlertSettings, hour| r.candidates(&list, NOW, hour).len();
        assert_eq!(count(&rules(&["guvern"], &["digi24"], AlertMode::KeywordOrSource), 12), 3);
        assert_eq!(count(&rules(&["guvern"], &["digi24"], AlertMode::KeywordInSources), 12), 1);
        assert_eq!(count(&rules(&["guvern"], &[], AlertMode::KeywordInSources), 12), 2, "published before switching on: silent");
        let mut r = rules(&["guvern"], &[], AlertMode::KeywordOrSource);
        r.quiet = Some(QuietHours { start: 23, end: 7 });
        assert_eq!((count(&r, 23), count(&r, 3), count(&r, 7)), (0, 0, 2));
        r.is_enabled = false;
        assert_eq!(count(&r, 12), 0);
    }

    #[test]
    fn each_article_notifies_once() {
        let store = Store::in_memory().unwrap();
        let r = rules(&["guvern"], &[], AlertMode::KeywordOrSource);
        store.set_alert_settings(&r).unwrap();
        assert_eq!(store.alert_settings(), r);
        let hits = r.candidates(&[article("Guvernul decide", Source::Digi24, 1)], NOW, 12);
        assert_eq!(store.claim_alerts(hits.clone(), NOW).unwrap().len(), 1);
        assert!(store.claim_alerts(hits, NOW + 1).unwrap().is_empty());
    }
}
