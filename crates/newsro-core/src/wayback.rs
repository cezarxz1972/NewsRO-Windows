//! Wayback Machine lookups for pages that disappeared. Only ever called from a button in the Reader.

use chrono::{NaiveDateTime, TimeZone, Utc};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::dates::to_local;

/// The archive asks automated clients to say who they are.
pub const USER_AGENT: &str = "NewsRo/1.0 (Windows; Wayback lookup on demand)";
pub const TIMEOUT_SECS: u64 = 6;

const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
const MONTHS: [&str; 12] = ["Ian", "Feb", "Mar", "Apr", "Mai", "Iun", "Iul", "Aug", "Sep", "Oct", "Noi", "Dec"];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// The page as the archive shows it.
    pub url: String,
    pub timestamp: String,
    /// "19 Sep 2013".
    pub day: String,
}

#[derive(Deserialize)]
struct Answer {
    archived_snapshots: Option<Snapshots>,
}

#[derive(Deserialize)]
struct Snapshots {
    closest: Option<Closest>,
}

#[derive(Deserialize)]
struct Closest {
    available: Option<bool>,
    url: Option<String>,
    timestamp: Option<String>,
    status: Option<String>,
}

pub fn lookup_url(url: &str) -> String {
    format!("https://archive.org/wayback/available?url={}", utf8_percent_encode(url, ESCAPED))
}

/// The page exactly as it was, without the archive's own toolbar and rewritten links.
pub fn raw_url(timestamp: &str, url: &str) -> String {
    format!("https://web.archive.org/web/{timestamp}id_/{url}")
}

pub fn is_timestamp(text: &str) -> bool {
    text.len() == 14 && text.bytes().all(|b| b.is_ascii_digit()) && parse_timestamp(text).is_some()
}

pub(crate) fn parse_timestamp(text: &str) -> Option<i64> {
    let time = NaiveDateTime::parse_from_str(text, "%Y%m%d%H%M%S").ok()?;
    Some(Utc.from_utc_datetime(&time).timestamp_millis())
}

/// The capture behind `https://web.archive.org/web/<timestamp>id_/<address>`, the way a story keeps
/// the copy it was read from: its timestamp and the address that was saved.
pub fn from_copy_url(copy: &str) -> Option<(String, String)> {
    let (timestamp, original) = copy.strip_prefix("https://web.archive.org/web/")?.split_once('/')?;
    let timestamp = timestamp.strip_suffix("id_").unwrap_or(timestamp);
    (is_timestamp(timestamp) && original.starts_with("http")).then(|| (timestamp.to_string(), original.to_string()))
}

impl Snapshot {
    /// The copy a story was read from, for the note above its text.
    pub fn of_copy(copy: &str) -> Option<Snapshot> {
        let (timestamp, original) = from_copy_url(copy)?;
        let day = saved_day(&timestamp)?;
        Some(Snapshot { url: format!("https://web.archive.org/web/{timestamp}/{original}"), timestamp, day })
    }
}

/// "19 Sep 2013"
fn saved_day(timestamp: &str) -> Option<String> {
    let t = to_local(parse_timestamp(timestamp)?);
    let month = t.format("%m").to_string().parse::<usize>().ok()?;
    Some(format!("{} {} {}", t.format("%d"), MONTHS[month - 1], t.format("%Y")))
}

/// The closest capture; `Ok(None)` when the page was never archived, or only as an error page.
pub fn parse(json: &str) -> Result<Option<Snapshot>, String> {
    let answer: Answer = serde_json::from_str(json).map_err(|_| "Răspunsul Wayback Machine nu a putut fi citit.".to_string())?;
    let found = answer.archived_snapshots.and_then(|s| s.closest).filter(|c| c.available == Some(true)).and_then(|c| {
        let timestamp = c.timestamp.filter(|t| is_timestamp(t))?;
        let status = c.status.and_then(|s| s.parse::<u16>().ok());
        if status.is_some_and(|s| !(200..400).contains(&s)) {
            return None;
        }
        // The answer has http:// links; the archive serves everything over HTTPS.
        let url = c.url?.replacen("http://", "https://", 1);
        Url::parse(&url).ok().filter(|u| u.host_str() == Some("web.archive.org"))?;
        Some(Snapshot { url, day: saved_day(&timestamp)?, timestamp })
    });
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_answers() {
        assert_eq!(lookup_url("https://a.ro/x?b=1&c=ă"), "https://archive.org/wayback/available?url=https%3A%2F%2Fa.ro%2Fx%3Fb%3D1%26c%3D%C4%83");
        assert_eq!(raw_url("20130919044612", "http://a.ro/x"), "https://web.archive.org/web/20130919044612id_/http://a.ro/x");
        let json = |status: &str| {
            format!(r#"{{"url":"a.ro","archived_snapshots":{{"closest":{{"status":"{status}","available":true,"url":"http://web.archive.org/web/20130919044612/http://a.ro/","timestamp":"20130919044612"}}}}}}"#)
        };
        let found = parse(&json("200")).unwrap().unwrap();
        assert_eq!((found.day.as_str(), found.url.as_str()), ("19 Sep 2013", "https://web.archive.org/web/20130919044612/http://a.ro/"));
        assert_eq!(parse(&json("404")).unwrap(), None);
        assert_eq!(parse(r#"{"archived_snapshots":{}}"#).unwrap(), None);
        assert!(parse("<html>").is_err());
        assert!(!is_timestamp("20131340000000") && !is_timestamp("2013"));
        let copy = raw_url("20130919044612", "http://www.a.ro:80/x?b=1");
        assert_eq!(from_copy_url(&copy), Some(("20130919044612".into(), "http://www.a.ro:80/x?b=1".into())));
        assert_eq!(Snapshot::of_copy(&copy).map(|s| (s.url, s.day)), Some(("https://web.archive.org/web/20130919044612/http://www.a.ro:80/x?b=1".into(), "19 Sep 2013".into())));
        assert_eq!(from_copy_url("https://a.ro/web/20130919044612/http://a.ro/"), None);
        assert_eq!(from_copy_url("https://web.archive.org/web/2013/http://a.ro/"), None);
    }
}
