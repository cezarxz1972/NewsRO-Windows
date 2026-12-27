//! The Wayback Machine's list of the addresses it saved from a site (its CDX server): finds stories
//! that the outlet's own lists no longer show.
//!
//! The list says when a page was *saved*, never when it was published: only the page itself knows.

use std::collections::HashSet;
use std::time::Duration;

use futures::future::BoxFuture;

use crate::dates::CalendarDay;
use crate::net::{Http, MAX_TEXT};
use crate::reader::{Fetch, Refusal};
use crate::text::canonical;
use crate::wayback;

/// The archive asks automated clients to say who they are.
pub const USER_AGENT: &str = "NewsRo/1.0 (Windows; personal news archive)";
/// Addresses per request, for a day and for a year.
const DAY_SIZE: usize = 3000;
pub const YEAR_SIZE: usize = 5000;
/// How long the list of a few days and a saved page may take, and that of a whole year.
pub const PATIENCE: Duration = Duration::from_secs(25);
pub const YEAR_PATIENCE: Duration = Duration::from_secs(90);

/// One saved page: its address as the outlet writes it today, the one that was saved, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub url: String,
    pub original: String,
    /// `YYYYMMDDhhmmss`, UTC.
    pub timestamp: String,
    pub saved_at: i64,
}

impl Capture {
    /// The page as it was, without the archive's own toolbar.
    pub fn copy_url(&self) -> String {
        wayback::raw_url(&self.timestamp, &self.original)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub captures: Vec<Capture>,
    /// Where the next request goes on; None at the end.
    pub resume_key: Option<String>,
}

/// `YYYYMMDDhhmmss`, UTC: the archive answers with the copy nearest to it.
pub fn timestamp(at: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at).unwrap_or_default().format("%Y%m%d%H%M%S").to_string()
}

const LIST: &str = "https://web.archive.org/cdx/search/cdx";
const WANTED: &str = "&fl=original,timestamp&collapse=urlkey&filter=statuscode:200&filter=mimetype:text/html";

/// Pages saved from a day on, for `days` days, on any host of the site. Few of them are from that
/// day.
pub fn day_url(domain: &str, day: CalendarDay, days: i64) -> String {
    let stamp = |d: CalendarDay| format!("{:04}{:02}{:02}", d.year, d.month, d.day);
    format!(
        "{LIST}?url={domain}&matchType=domain&from={}&to={}{WANTED}&filter=original:.*%5C.html.*&limit={DAY_SIZE}",
        stamp(day),
        stamp(day.adding((days - 1).max(0)))
    )
}

/// Pages the archive first saved in one year.
pub fn year_url(domain: &str, year: i32, resume_key: Option<&str>) -> String {
    let mut url = format!("{LIST}?url={domain}/&matchType=prefix&from={year}&to={year}{WANTED}&limit={YEAR_SIZE}&showResumeKey=true");
    if let Some(key) = resume_key {
        let plain = percent_encoding::percent_decode_str(key).decode_utf8_lossy();
        url.push_str("&resumeKey=");
        url.push_str(&crate::plan::encode(&plain));
    }
    url
}

/// Lines "address timestamp"; after an empty line, the key to go on with. None when the answer is
/// something else (an error page).
pub fn parse(data: &[u8], is_story: impl Fn(&str) -> bool) -> Option<Page> {
    let text = String::from_utf8_lossy(data);
    if text.trim_start().starts_with('<') {
        return None;
    }
    let mut page = Page::default();
    let mut seen = HashSet::new();
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    while let Some(line) = lines.next() {
        if line.is_empty() {
            page.resume_key = lines.next().map(|l| l.trim().to_string()).filter(|l| !l.is_empty());
            break;
        }
        let mut fields = line.split(' ').filter(|f| !f.is_empty());
        let (Some(original), Some(timestamp), None) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Some(saved_at) = wayback::parse_timestamp(timestamp).filter(|_| timestamp.len() == 14) else { continue };
        let Some(url) = clean(original).filter(|u| is_story(u)) else { continue };
        if seen.insert(canonical(&url)) {
            page.captures.push(Capture { url, original: original.to_string(), timestamp: timestamp.to_string(), saved_at });
        }
    }
    Some(page)
}

/// "http://www.stirileprotv.ro:80/stiri/x.html?utm=1" as the outlet writes it today:
/// "https://stirileprotv.ro/stiri/x.html".
fn clean(address: &str) -> Option<String> {
    let mut url = url::Url::parse(address).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_port(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    if url.host_str() == Some("www.stirileprotv.ro") {
        url.set_host(Some("stirileprotv.ro")).ok()?;
    }
    Some(url.to_string())
}

/// Reads web.archive.org, slowly and by name.
pub struct ArchiveOrg {
    pub http: Http,
    pub patience: Duration,
}

impl Fetch for ArchiveOrg {
    fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
        Box::pin(async move { self.http.get_within(url, &[("user-agent", USER_AGENT)], self.patience, MAX_TEXT).await.map_err(Refusal::from) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protv;

    #[test]
    fn asks_for_a_day_and_the_days_after_it() {
        let day = CalendarDay::new(2012, 12, 30).unwrap();
        assert_eq!(
            day_url("stirileprotv.ro", day, 5),
            "https://web.archive.org/cdx/search/cdx?url=stirileprotv.ro&matchType=domain&from=20121230&to=20130103&fl=original,timestamp&collapse=urlkey\
             &filter=statuscode:200&filter=mimetype:text/html&filter=original:.*%5C.html.*&limit=3000"
        );
        let year = year_url("www.digi24.ro", 2013, Some("ro%2Cdigi24%29%2Fa+20130101000000"));
        assert!(year.contains("url=www.digi24.ro/&matchType=prefix&from=2013&to=2013&") && year.contains("&showResumeKey=true&resumeKey=ro%2Cdigi24%29%2Fa"), "{year}");
        assert!(!year.contains("%25"), "the key is not encoded twice: {year}");
    }

    #[test]
    fn reads_only_the_stories_of_the_site() {
        let list = "http://www.stirileprotv.ro:80/stiri/social/o-stire-veche.html?utm_source=x 20120514210000\n\
            https://stirileprotv.ro/stiri/social/o-stire-veche.html 20130514210000\n\
            http://protv.md/stiri/actualitate/o-stire-de-la-chisinau.html 20120514101500\n\
            http://adevarul.ro/stiri/articol-de-la-parteneri.html 20120514101500\n\
            http://stirileprotv.ro/cautare/?q=x 20120514101500\n\
            http://stirileprotv.ro/stiri/social/fara-data.html\n\
            http://stirileprotv.ro/stiri/social/data-gresita.html 20121399101500\n\n\
            ro,stirileprotv)/stiri 20120515000000\n";
        let page = parse(list.as_bytes(), protv::is_story).unwrap();
        assert_eq!(page.captures.len(), 1, "{:?}", page.captures);
        let first = &page.captures[0];
        assert_eq!(first.url, "https://stirileprotv.ro/stiri/social/o-stire-veche.html");
        assert_eq!(first.copy_url(), "https://web.archive.org/web/20120514210000id_/http://www.stirileprotv.ro:80/stiri/social/o-stire-veche.html?utm_source=x");
        assert_eq!(CalendarDay::containing(first.saved_at), CalendarDay::new(2012, 5, 15).unwrap(), "21:00 UTC is midnight in Bucharest");
        assert_eq!(page.resume_key.as_deref(), Some("ro,stirileprotv)/stiri 20120515000000"));
        assert_eq!(parse(b"<html>504 Gateway Time-out", protv::is_story), None);
        assert_eq!(parse(b"", protv::is_story), Some(Page::default()));
    }
}
