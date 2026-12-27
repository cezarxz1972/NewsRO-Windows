//! "Căutare online": what Google News knows about a subject, and, for "Caută în toți anii", GDELT,
//! which reads the text of the stories too. Every request follows something the person did: a search
//! typed, Enter, another outlet, a button. Nothing here runs on its own.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::Timelike;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::dates::{parse_feed_date, CalendarDay};
use crate::external;
use crate::model::{Article, Precision, Source};
use crate::net::{Http, MAX_TEXT};
use crate::plan::encode;
use crate::reader::{Fetch, Refusal};
use crate::rss::{parse_rss, RssItem};
use crate::text::{collapse_whitespace, fold, plain_text};
use crate::wayback;

/// How long Google News and GDELT may take.
pub const PATIENCE: Duration = Duration::from_secs(12);
pub const TEXTS_PATIENCE: Duration = Duration::from_secs(45);

/// Local matches read, also to recognise online results that are already here.
pub const LOCAL_LIMIT: usize = 500;
/// Answers are kept in memory this long, and this many of them.
const TIME_TO_LIVE_MS: i64 = 2 * 3_600_000;
const CACHE_LIMIT: usize = 30;
/// After a refusal, typing asks nothing for a minute.
const REFUSAL_PAUSE_MS: i64 = 60_000;

/// Most stories one answer of the feed holds.
const FEED_LIMIT: usize = 100;
const FIRST_YEAR: i32 = 2008;
/// Most questions one "Caută în toți anii" asks Google News, and the pause between two of them.
const MAX_REQUESTS: usize = 90;
const YEAR_PAUSE: Duration = Duration::from_secs(1);

/// GDELT: most stories one answer holds, most answers, and what it wants between two questions.
const TEXTS_PAGE: usize = 250;
const MAX_TEXTS_PAGES: usize = 4;
const TEXTS_PAUSE: Duration = Duration::from_secs(6);
const TEXTS_FIRST_DAY: &str = "20170101000000";

/// Asks one page as a browser would.
pub struct Direct {
    pub http: Http,
    pub patience: Duration,
}

impl Fetch for Direct {
    fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
        Box::pin(async move { self.http.get_within(url, &[], self.patience, MAX_TEXT).await.map_err(Refusal::from) })
    }
}

/// Why an online search gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No connection, or no answer in time.
    Network,
    /// Refused for now: too many requests, or a page meant for a person.
    Blocked,
    Server,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Failure::Network => "Nu m-am putut conecta la căutarea online. Verifică conexiunea la internet.",
            Failure::Blocked => "Google News nu acceptă acum căutări din aplicație. Încearcă peste câteva minute sau în browser.",
            Failure::Server => "Căutarea online nu a răspuns corect. Încearcă din nou sau deschide căutarea în browser.",
        }
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Failure {
        match refusal {
            Refusal::BrowserCheck | Refusal::Status(401 | 403 | 429 | 503) => Failure::Blocked,
            Refusal::Status(_) => Failure::Server,
            Refusal::NoAnswer => Failure::Network,
        }
    }
}

// ---------- Addresses ----------

/// What is searched for, and on which outlet's site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    query: String,
    /// "stirileprotv.ro"
    domain: Option<String>,
}

impl Request {
    /// None without a word. Outer and repeated spaces never make a different search.
    pub fn new(query: &str, source: Option<Source>) -> Option<Request> {
        let query = collapse_whitespace(query);
        (!query.is_empty()).then(|| Request { query, domain: source.map(|s| external::domain(s.home())) })
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    fn url(&self, path: &str, window: Option<&Window>) -> String {
        let mut terms = String::new();
        if let Some(domain) = &self.domain {
            terms = format!("site:{domain} ");
        }
        terms.push_str(&self.query);
        if let Some(w) = window {
            terms.push_str(&format!(" after:{} before:{}", w.from, w.to));
        }
        format!("https://news.google.com/{path}?q={}&hl=ro&gl=RO&ceid=RO:ro", encode(&terms))
    }

    /// The same search as a page, for the browser.
    pub fn browser_url(&self) -> String {
        self.url("search", None)
    }
}

/// The outlet's page behind a result, or None while the address is still one of Google's (the link
/// itself, its consent page).
pub fn is_publisher(url: &url::Url) -> bool {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    matches!(url.scheme(), "http" | "https") && labels.len() >= 2 && labels[labels.len() - 2] != "google"
}

// ---------- Results ----------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Story {
    pub id: String,
    pub title: String,
    /// "Stirile ProTV", as Google News names the outlet.
    pub source_name: String,
    /// "stirileprotv.ro"
    pub domain: String,
    /// The outlet in NewsRO, or its site as an external one.
    pub source: Source,
    pub published_at: Option<i64>,
    /// Exact, or only the day for most older stories.
    pub precision: Precision,
    pub summary: Option<String>,
    pub image_url: Option<String>,
    /// Google News' own link leads to the outlet's page only inside a browser.
    pub link: String,
}

/// Headlines compared without diacritics, case, punctuation and a leading "VIDEO" or "FOTO".
fn title_key(title: &str) -> String {
    let folded = fold(title);
    let mut rest = folded.as_str();
    while let Some((first, more)) = rest.split_once(' ') {
        if first != "video" && first != "foto" {
            break;
        }
        rest = more;
    }
    rest.to_string()
}

fn site_key(title: &str, domain: &str) -> String {
    format!("{domain}|{}", title_key(title))
}

fn source_of(url: &str, domain: &str) -> Source {
    Source::of_url(url).or_else(|| Source::from_id(&format!("web:{domain}"))).unwrap_or(Source::Web("web:web.local"))
}

/// Stories already on screen: saved on this computer, or found a moment ago.
#[derive(Debug, Clone, Default)]
pub struct Known {
    titles: HashSet<String>,
    addresses: HashSet<String>,
}

impl Known {
    pub fn new(local: &[Article]) -> Known {
        Known {
            titles: local.iter().map(|a| site_key(&a.title, &external::domain(&a.url))).collect(),
            addresses: local.iter().map(|a| external::article_id(&a.url)).collect(),
        }
    }

    /// Only what is new, each headline of an outlet once; known from now on.
    pub fn sift(&mut self, stories: Vec<Story>) -> Vec<Story> {
        stories
            .into_iter()
            .filter(|s| {
                let title = site_key(&s.title, &s.domain);
                if self.titles.contains(&title) || !self.addresses.insert(external::article_id(&s.link)) {
                    return false;
                }
                self.titles.insert(title)
            })
            .collect()
    }
}

/// The search feed's stories, and whether Google cut the list at its limit. A consent or "unusual
/// traffic" page arrives as an ordinary answer, but is no feed.
fn read_feed(data: &[u8]) -> Result<(Vec<Story>, bool), Failure> {
    if !data[..data.len().min(2048)].windows(4).any(|w| w == b"<rss") {
        return Err(Failure::Blocked);
    }
    let items = parse_rss(&String::from_utf8_lossy(data)).map_err(|_| Failure::Server)?;
    let is_full = items.len() >= FEED_LIMIT;
    Ok((Known::default().sift(items.into_iter().filter_map(read_item).collect()), is_full))
}

fn read_item(item: RssItem) -> Option<Story> {
    if !item.link.starts_with("http") {
        return None;
    }
    let site = if item.source_url.is_empty() { &item.link } else { &item.source_url };
    let domain = external::domain(site);
    let name = plain_text(&item.source_name);
    let title = plain_text(&item.title);
    // "Titlu - Stirile ProTV": the outlet is shown on its own.
    let title = title.strip_suffix(&format!(" - {name}")).filter(|_| !name.is_empty()).unwrap_or(&title).to_string();
    if title.is_empty() {
        return None;
    }
    let published_at = parse_feed_date(&item.pub_date);
    Some(Story {
        summary: summary(&item.description, &title, &name),
        id: if item.guid.is_empty() { item.link.clone() } else { item.guid },
        source: source_of(site, &domain),
        source_name: if name.is_empty() { domain.clone() } else { name },
        published_at,
        precision: published_at.map_or(Precision::Unknown, precision),
        title,
        domain,
        image_url: item.image_url,
        link: item.link,
    })
}

/// Where Google News knows only the day it gives midnight in California (10:00 in Bucharest), which
/// must not be shown as an hour.
fn precision(at: i64) -> Precision {
    let there = chrono::DateTime::from_timestamp_millis(at).map(|t| t.with_timezone(&chrono_tz::America::Los_Angeles));
    if there.is_some_and(|t| t.num_seconds_from_midnight() == 0) { Precision::Day } else { Precision::Second }
}

/// Google News mostly repeats the headline and the outlet, or lists related headlines, where the
/// summary would be: that says nothing new.
fn summary(html: &str, title: &str, source_name: &str) -> Option<String> {
    if html.contains("news.google.com/") {
        return None;
    }
    let text = plain_text(html);
    let key = title_key(&text);
    (!key.is_empty() && key != title_key(title) && key != title_key(&format!("{title} {source_name}"))).then_some(text)
}

// ---------- Stretches of time ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    Year,
    Quarter,
    Month,
}

/// A stretch of days for one question (`after:` and `before:`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Window {
    span: Span,
    year: i32,
    month: u32,
    /// First day, "2012-01-01", and the first day after it.
    from: String,
    to: String,
}

impl Window {
    fn new(span: Span, year: i32, month: u32) -> Window {
        let end = month
            + match span {
                Span::Year => 12,
                Span::Quarter => 3,
                Span::Month => 1,
            };
        let to = if end > 12 { format!("{:04}-01-01", year + 1) } else { format!("{year:04}-{end:02}-01") };
        Window { span, year, month, from: format!("{year:04}-{month:02}-01"), to }
    }

    /// The shorter stretches it is made of, newest first; none for a month.
    fn parts(&self) -> Vec<Window> {
        match self.span {
            Span::Year => [10, 7, 4, 1].map(|month| Window::new(Span::Quarter, self.year, month)).into(),
            Span::Quarter => [2, 1, 0].map(|later| Window::new(Span::Month, self.year, self.month + later)).into(),
            Span::Month => Vec::new(),
        }
    }
}

/// Every year first, newest first, then the parts of the ones that were cut.
struct Plan {
    queue: VecDeque<Window>,
    asked: usize,
}

impl Plan {
    fn new(now: i64) -> Plan {
        let year = CalendarDay::containing(now).year.max(FIRST_YEAR);
        Plan { queue: (FIRST_YEAR..=year).rev().map(|y| Window::new(Span::Year, y, 1)).collect(), asked: 0 }
    }

    fn total(&self) -> usize {
        (self.asked + self.queue.len()).min(MAX_REQUESTS)
    }

    fn next(&mut self) -> Option<Window> {
        if self.asked >= MAX_REQUESTS {
            return None;
        }
        let window = self.queue.pop_front()?;
        self.asked += 1;
        Some(window)
    }
}

/// How far the search in the text of the stories (GDELT) got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Texts {
    Searching,
    Found { count: usize },
    Unavailable,
}

/// How far "Caută în toți anii" got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllYears {
    pub is_running: bool,
    /// Stretches of time asked for, of all planned.
    pub done: usize,
    pub total: usize,
    pub texts: Texts,
    /// Google News stopped answering before the end.
    pub has_failed: bool,
}

/// Hears of every step, with the stories that are new.
pub type OnProgress<'a> = &'a (dyn Fn(AllYears, Vec<Story>) + Send + Sync);

// ---------- Searching ----------

struct Kept {
    request: Request,
    stories: Vec<Story>,
    at: i64,
}

#[derive(Default)]
struct Memory {
    /// The oldest answer first.
    answers: Vec<Kept>,
    refused_until: i64,
}

pub struct OnlineSearch {
    news: Arc<dyn Fetch>,
    texts: Arc<dyn Fetch>,
    year_pause: Duration,
    texts_pause: Duration,
    memory: Mutex<Memory>,
    /// When GDELT was last asked; held while it is, so that two questions never meet.
    last_question: tokio::sync::Mutex<Option<Instant>>,
}

impl OnlineSearch {
    pub fn new(news: Arc<dyn Fetch>, texts: Arc<dyn Fetch>) -> OnlineSearch {
        OnlineSearch { news, texts, year_pause: YEAR_PAUSE, texts_pause: TEXTS_PAUSE, memory: Mutex::default(), last_question: Default::default() }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `is_explicit`: Enter or "Reîncearcă", which may ask again right after a refusal.
    pub async fn search(&self, request: &Request, is_explicit: bool, now: i64) -> Result<Vec<Story>, Failure> {
        {
            let mut memory = self.memory();
            memory.answers.retain(|k| (0..TIME_TO_LIVE_MS).contains(&(now - k.at)));
            if let Some(kept) = memory.answers.iter().find(|k| k.request == *request) {
                return Ok(kept.stories.clone());
            }
            if !is_explicit && now < memory.refused_until {
                return Err(Failure::Blocked);
            }
        }
        let answer = self.ask(request, None).await;
        let mut memory = self.memory();
        match answer {
            Ok((stories, _)) => {
                memory.refused_until = 0;
                memory.answers.retain(|k| k.request != *request);
                let extra = (memory.answers.len() + 1).saturating_sub(CACHE_LIMIT);
                memory.answers.drain(..extra);
                memory.answers.push(Kept { request: request.clone(), stories: stories.clone(), at: now });
                Ok(stories)
            }
            Err(failure) => {
                if failure == Failure::Blocked {
                    memory.refused_until = now + REFUSAL_PAUSE_MS;
                }
                Err(failure)
            }
        }
    }

    async fn ask(&self, request: &Request, window: Option<&Window>) -> Result<(Vec<Story>, bool), Failure> {
        let data = self.news.page(&request.url("rss/search", window)).await?;
        read_feed(&data)
    }

    /// Google News gives at most 100 stories per question, so the same search is asked year by year,
    /// and a year that fills the list quarter by quarter, then month by month. GDELT is asked beside
    /// it. Dropping the future stops both; what was reported stays.
    pub async fn all_years(&self, request: &Request, known: Known, now: i64, on_progress: OnProgress<'_>) {
        let mut plan = Plan::new(now);
        let start = AllYears { is_running: true, done: 0, total: plan.total(), texts: Texts::Searching, has_failed: false };
        let state = Mutex::new((start, known));
        let tell = |stories: Vec<Story>, change: &(dyn Fn(&mut AllYears) + Sync)| {
            // The lock is held while telling, so that the steps are heard in order.
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            change(&mut state.0);
            let new = state.1.sift(stories);
            on_progress(state.0, new);
        };
        tell(Vec::new(), &|_| {});
        let texts = async {
            match self.search_texts(request, now).await {
                Ok(stories) => {
                    let count = stories.len();
                    tell(stories, &|s| s.texts = Texts::Found { count });
                }
                Err(_) => tell(Vec::new(), &|s| s.texts = Texts::Unavailable),
            }
        };
        let years = async {
            while let Some(window) = plan.next() {
                let Ok((stories, is_full)) = self.ask(request, Some(&window)).await else {
                    tell(Vec::new(), &|s| s.has_failed = true);
                    break;
                };
                if is_full {
                    plan.queue.extend(window.parts());
                }
                let (done, total) = (plan.asked, plan.total());
                tell(stories, &|s| (s.done, s.total) = (done, total));
                if done < total {
                    tokio::time::sleep(self.year_pause).await;
                }
            }
        };
        futures::join!(years, texts);
        tell(Vec::new(), &|s| s.is_running = false);
    }

    // ---------- GDELT ----------

    /// Searches the text of stories from 2017 on, newest first. The answers follow each other by
    /// date: the next one ends where the last one stopped.
    async fn search_texts(&self, request: &Request, now: i64) -> Result<Vec<Story>, Failure> {
        // GDELT refuses a question with very short words.
        let words: Vec<&str> = request.query.split(' ').filter(|w| w.chars().count() > 2).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        // Without an outlet: every site that writes in Romanian.
        let place = request.domain.as_ref().map_or("sourcelang:romanian".to_string(), |d| format!("domainis:{d}"));
        let question = encode(&format!("{} {place}", words.join(" ")));
        let mut stories = Vec::new();
        let mut seen = HashSet::new();
        let mut end = chrono::DateTime::from_timestamp_millis(now).unwrap_or_default().format("%Y%m%d%H%M%S").to_string();
        for page in 0..MAX_TEXTS_PAGES {
            let url = format!(
                "https://api.gdeltproject.org/api/v2/doc/doc?query={question}&mode=artlist&format=json&sort=datedesc&maxrecords={TEXTS_PAGE}&startdatetime={TEXTS_FIRST_DAY}&enddatetime={end}"
            );
            let answer = match self.ask_texts(&url).await {
                Err(Failure::Blocked) => self.ask_texts(&url).await,
                other => other,
            };
            let rows = match answer {
                Ok(rows) => rows,
                // What the earlier answers gave is kept.
                Err(_) if page > 0 => break,
                Err(failure) => return Err(failure),
            };
            let (count, oldest) = (rows.len(), rows.iter().filter(|r| !r.seendate.is_empty()).map(|r| digits(&r.seendate)).min());
            let before = stories.len();
            stories.extend(rows.into_iter().filter_map(read_row).filter(|s| seen.insert(s.link.clone())));
            match oldest {
                Some(oldest) if count >= TEXTS_PAGE && stories.len() > before => end = oldest,
                _ => break,
            }
        }
        Ok(stories)
    }

    async fn ask_texts(&self, url: &str) -> Result<Vec<Row>, Failure> {
        let mut last = self.last_question.lock().await;
        if let Some(at) = *last {
            tokio::time::sleep_until(at + self.texts_pause).await;
        }
        let answer = self.texts.page(url).await;
        *last = Some(Instant::now());
        read_rows(&answer?)
    }
}

#[derive(Deserialize)]
struct Row {
    url: String,
    #[serde(default)]
    title: String,
    /// "20230207T101500Z"
    #[serde(default)]
    seendate: String,
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// `{}` is "nothing found"; anything but JSON is a sentence that says why not.
fn read_rows(data: &[u8]) -> Result<Vec<Row>, Failure> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        articles: Vec<Row>,
    }
    if let Ok(answer) = serde_json::from_slice::<Answer>(data) {
        return Ok(answer.articles);
    }
    let text = String::from_utf8_lossy(&data[..data.len().min(400)]).to_lowercase();
    Err(if text.contains("limit requests") { Failure::Blocked } else { Failure::Server })
}

fn read_row(row: Row) -> Option<Story> {
    let url = url::Url::parse(&row.url).ok().filter(is_publisher)?;
    let mut title = plain_text(&row.title);
    // "Cutremur in Vrancea , anunta INFP": punctuation arrives with spaces around it.
    for mark in [',', '.', ':', ';', '!', '?'] {
        title = title.replace(&format!(" {mark}"), &mark.to_string());
    }
    if title.is_empty() {
        return None;
    }
    let link = url.to_string();
    let domain = external::domain(&link);
    let source = source_of(&link, &domain);
    // When GDELT saw it, a little after it was published: only the day is sure.
    let published_at = wayback::parse_timestamp(&digits(&row.seendate));
    Some(Story {
        id: link.clone(),
        source_name: if matches!(source, Source::Web(_)) { domain.clone() } else { source.display_name().to_string() },
        source,
        published_at,
        precision: published_at.map_or(Precision::Unknown, |_| Precision::Day),
        title,
        domain,
        summary: None,
        image_url: None,
        link,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const NOW: i64 = 1_798_200_000_000; // 25 December 2026

    /// Answers with `body` and remembers what was asked.
    struct Site<F> {
        asked: Mutex<Vec<String>>,
        body: F,
    }

    impl<F: Fn(&str) -> Result<Vec<u8>, Refusal> + Send + Sync> Fetch for Site<F> {
        fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
            self.asked.lock().unwrap().push(url.to_string());
            let answer = (self.body)(url);
            Box::pin(async move { answer })
        }
    }

    impl<F: Fn(&str) -> Result<Vec<u8>, Refusal> + Send + Sync + 'static> Site<F> {
        fn new(body: F) -> Arc<Site<F>> {
            Arc::new(Site { asked: Mutex::default(), body })
        }

        fn queries(&self) -> Vec<String> {
            let query = |u: &String| url::Url::parse(u).unwrap().query_pairs().find(|(k, _)| k == "q" || k == "query").unwrap().1.to_string();
            self.asked.lock().unwrap().iter().map(query).collect()
        }
    }

    fn online(news: Arc<dyn Fetch>, texts: Arc<dyn Fetch>) -> OnlineSearch {
        OnlineSearch { year_pause: Duration::ZERO, texts_pause: Duration::ZERO, ..OnlineSearch::new(news, texts) }
    }

    fn feed(items: &[(&str, &str, &str)]) -> Vec<u8> {
        let row = |(i, (title, site, name)): (usize, &(&str, &str, &str))| {
            let link = format!("https://news.google.com/rss/articles/CBMi{i}?oc=5");
            format!(
                "<item><title>{title} - {name}</title><link>{link}</link><guid isPermaLink=\"false\">CBMi{i}</guid><pubDate>Thu, 24 Dec 2026 08:07:53 GMT</pubDate>\
                 <description>&lt;a href=\"{link}\" target=\"_blank\"&gt;{title}&lt;/a&gt;&amp;nbsp;&amp;nbsp;&lt;font color=\"#6f6f6f\"&gt;{name}&lt;/font&gt;</description><source url=\"{site}\">{name}</source></item>"
            )
        };
        let rows: String = items.iter().enumerate().map(row).collect();
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><rss version=\"2.0\"><channel><title>x</title>{rows}</channel></rss>").into_bytes()
    }

    fn sample() -> Vec<u8> {
        feed(&[
            ("Bugetul, retrimis în Parlament", "https://stirileprotv.ro", "Stirile ProTV"),
            ("Bugetul, retrimis în Parlament", "https://www.g4media.ro", "G4Media.ro"),
            ("Video - Bugetul retrimis in parlament!", "https://stirileprotv.ro", "Stirile ProTV"),
        ])
    }

    fn request(query: &str, source: Option<Source>) -> Request {
        Request::new(query, source).unwrap()
    }

    #[test]
    fn addresses_name_the_outlet_and_escape_everything_special() {
        let url = |q: &str, s| request(q, s).url("rss/search", None);
        assert_eq!(url("Nicușor  Dan ", Some(Source::Protv)), "https://news.google.com/rss/search?q=site%3Astirileprotv.ro%20Nicu%C8%99or%20Dan&hl=ro&gl=RO&ceid=RO:ro");
        assert_eq!(url("a+b & c#d", None), "https://news.google.com/rss/search?q=a%2Bb%20%26%20c%23d&hl=ro&gl=RO&ceid=RO:ro");
        assert_eq!(request("buget", None).browser_url(), "https://news.google.com/search?q=buget&hl=ro&gl=RO&ceid=RO:ro");
        assert_eq!(Request::new("   ", Some(Source::Digi24)), None);
        let domains = Source::ALL.map(|s| request("x", Some(s)).domain.unwrap());
        assert_eq!(domains, ["digi24.ro", "stirileprotv.ro", "observatornews.ro", "agerpres.ro", "kanald.ro", "hotnews.ro"]);
    }

    #[test]
    fn only_an_address_outside_google_is_the_outlets_page() {
        let is = |u: &str| is_publisher(&url::Url::parse(u).unwrap());
        for google in ["https://news.google.com/rss/articles/CBMi1", "https://consent.google.com/m?continue=x", "https://www.google.ro/", "about:blank"] {
            assert!(!is(google), "{google}");
        }
        assert!(is("https://stirileprotv.ro/stiri/actualitate/buget.html"));
    }

    #[test]
    fn headlines_lose_the_outlets_name_and_are_listed_once() {
        let (stories, is_full) = read_feed(&sample()).unwrap();
        assert!(!is_full);
        assert_eq!(stories.iter().map(|s| (s.title.as_str(), s.domain.as_str())).collect::<Vec<_>>(), [("Bugetul, retrimis în Parlament", "stirileprotv.ro"), ("Bugetul, retrimis în Parlament", "g4media.ro")]);
        assert_eq!((stories[0].source, stories[1].source.id()), (Source::Protv, "web:g4media.ro"));
        assert_eq!(stories[1].source_name, "G4Media.ro");
        assert_eq!(stories[0].summary, None);
        assert_eq!((stories[0].published_at, stories[0].precision), (Some(1_798_099_673_000), Precision::Second));
    }

    #[test]
    fn midnight_in_california_is_a_day_without_an_hour() {
        for (text, want) in [("Sun, 18 Jul 2021 07:00:00 GMT", Precision::Day), ("Wed, 31 Dec 2025 08:00:00 GMT", Precision::Day), ("Sun, 18 Jul 2021 08:00:00 GMT", Precision::Second)] {
            let data = String::from_utf8(sample()).unwrap().replace("Thu, 24 Dec 2026 08:07:53 GMT", text);
            assert_eq!(read_feed(data.as_bytes()).unwrap().0[0].precision, want, "{text}");
        }
    }

    #[test]
    fn what_is_saved_already_is_left_out_by_headline_or_address() {
        let (stories, _) = read_feed(&sample()).unwrap();
        let saved = Article { url: "https://stirileprotv.ro/buget.html".into(), ..crate::model::sample("BUGETUL retrimis în parlament", Source::Protv, NOW) };
        let left = Known::new(&[saved]).sift(stories.clone());
        assert_eq!(left.iter().map(|s| s.domain.as_str()).collect::<Vec<_>>(), ["g4media.ro"]);
        let mut known = Known::default();
        assert_eq!((known.sift(stories.clone()).len(), known.sift(stories).len()), (2, 0));
    }

    #[tokio::test]
    async fn the_same_search_is_answered_from_memory_for_two_hours_per_outlet() {
        let site = Site::new(|_| Ok(sample()));
        let search = online(site.clone(), site.clone());
        search.search(&request("buget", None), false, NOW).await.unwrap();
        search.search(&request(" buget ", None), false, NOW + 7_199_000).await.unwrap();
        search.search(&request("buget", Some(Source::Digi24)), false, NOW).await.unwrap();
        assert_eq!(site.queries(), ["buget", "site:digi24.ro buget"]);
        search.search(&request("buget", None), false, NOW + 7_201_000).await.unwrap();
        assert_eq!(site.queries().len(), 3);
        for i in 0..40 {
            search.search(&request(&format!("cuvântul {i}"), None), false, NOW + 7_202_000).await.unwrap();
        }
        assert_eq!(search.memory().answers.len(), CACHE_LIMIT);
    }

    #[tokio::test]
    async fn after_a_refusal_only_the_person_asks_again() {
        let is_open = Arc::new(AtomicBool::new(false));
        let open = is_open.clone();
        let site = Site::new(move |_| if open.load(Ordering::SeqCst) { Ok(sample()) } else { Err(Refusal::Status(429)) });
        let search = online(site.clone(), site.clone());
        assert_eq!(search.search(&request("a b", None), false, NOW).await, Err(Failure::Blocked));
        assert_eq!(search.search(&request("a b c", None), false, NOW + 5_000).await, Err(Failure::Blocked));
        assert_eq!(site.queries().len(), 1);
        is_open.store(true, Ordering::SeqCst);
        assert_eq!(search.search(&request("a b", None), true, NOW + 6_000).await.unwrap().len(), 2);
        assert!(search.search(&request("a b c", None), false, NOW + 7_000).await.is_ok());
    }

    #[tokio::test]
    async fn a_page_instead_of_a_feed_is_a_refusal_and_no_connection_is_told_apart() {
        let failure = |answer: Result<&'static str, Refusal>| async move {
            let site = Site::new(move |_| match &answer {
                Ok(text) => Ok(text.as_bytes().to_vec()),
                Err(Refusal::Status(code)) => Err(Refusal::Status(*code)),
                Err(_) => Err(Refusal::NoAnswer),
            });
            online(site.clone(), site).search(&request("buget", None), false, NOW).await.unwrap_err()
        };
        assert_eq!(failure(Ok("<!doctype html><title>Consent</title>")).await, Failure::Blocked);
        assert_eq!(failure(Err(Refusal::NoAnswer)).await, Failure::Network);
        assert_eq!(failure(Err(Refusal::Status(500))).await, Failure::Server);
        assert_eq!(failure(Ok("<rss><channel><item><title>x")).await, Failure::Server);
    }

    #[test]
    fn years_first_then_the_parts_of_full_ones_never_past_the_limit() {
        let mut plan = Plan::new(NOW);
        assert_eq!(plan.total(), 19);
        let first = plan.next().unwrap();
        assert_eq!((first.from.as_str(), first.to.as_str()), ("2026-01-01", "2027-01-01"));
        let from = |list: Vec<Window>| list.into_iter().map(|w| w.from).collect::<Vec<_>>();
        assert_eq!(from(first.parts()), ["2026-10-01", "2026-07-01", "2026-04-01", "2026-01-01"]);
        assert_eq!(first.parts()[0].to, "2027-01-01");
        assert_eq!(from(first.parts()[0].parts()), ["2026-12-01", "2026-11-01", "2026-10-01"]);
        assert!(first.parts()[0].parts()[0].parts().is_empty());
        plan.queue.extend(first.parts());
        assert_eq!(plan.total(), 23);
        let mut asked = 1;
        while let Some(window) = plan.next() {
            asked += 1;
            plan.queue.extend(window.parts());
        }
        assert_eq!((asked, plan.total()), (MAX_REQUESTS, MAX_REQUESTS));
        assert!(request("buget", Some(Source::Digi24)).url("rss/search", Some(&first)).contains("buget%20after%3A2026-01-01%20before%3A2027-01-01"));
    }

    #[tokio::test]
    async fn stories_found_by_their_text_open_directly() {
        let json = r#"{"articles":[{"url":"https://stirileprotv.ro/stiri/a-b-c.html","title":"Cutremur in Vrancea , anunta INFP","seendate":"20230207T101500Z","domain":"stirileprotv.ro"}]}"#;
        let site = Site::new(move |_| Ok(json.as_bytes().to_vec()));
        let found = online(site.clone(), site.clone()).search_texts(&request("cutremur în Vrancea", Some(Source::Protv)), NOW).await.unwrap();
        assert_eq!((found[0].title.as_str(), found[0].source, found[0].precision), ("Cutremur in Vrancea, anunta INFP", Source::Protv, Precision::Day));
        assert_eq!(CalendarDay::containing(found[0].published_at.unwrap()), CalendarDay::new(2023, 2, 7).unwrap());
        assert_eq!(site.queries(), ["cutremur Vrancea domainis:stirileprotv.ro"], "words of two letters are refused");
        assert!(read_rows(b"{}").unwrap().is_empty());
        let refusing = Site::new(|_| Ok(b"Please limit requests to one every 5 seconds".to_vec()));
        assert_eq!(online(refusing.clone(), refusing.clone()).search_texts(&request("cutremur", None), NOW).await, Err(Failure::Blocked));
        assert_eq!(refusing.queries(), ["cutremur sourcelang:romanian"; 2], "one more try");
    }

    #[tokio::test]
    async fn the_text_search_goes_on_where_the_last_answer_stopped() {
        let site = Site::new(|url: &str| {
            let end = url.rsplit('=').next().unwrap().to_string();
            let rows: Vec<String> = (0..TEXTS_PAGE).map(|i| format!(r#"{{"url":"https://hotnews.ro/{end}-{i}","title":"T {i}","seendate":"{}T000000Z"}}"#, 20_260_101 - i / 200)).collect();
            Ok(format!(r#"{{"articles":[{}]}}"#, rows.join(",")).into_bytes())
        });
        let found = online(site.clone(), site.clone()).search_texts(&request("buget", None), NOW).await.unwrap();
        assert_eq!(found.len(), TEXTS_PAGE * 2, "an answer that ends where it began brings nothing new");
        assert!(site.asked.lock().unwrap()[1].ends_with("enddatetime=20260100000000"));
    }

    #[tokio::test]
    async fn all_years_are_added_once_and_the_end_is_told() {
        let news = Site::new(|url: &str| {
            let year = url.split("after%3A").nth(1).map_or("2026", |t| &t[..4]).to_string();
            let data = String::from_utf8(feed(&[(&format!("Bugetul pe {year}"), "https://stirileprotv.ro", "Stirile ProTV")])).unwrap();
            Ok(data.replace("Thu, 24 Dec 2026", &format!("24 Dec {year}")).replace("CBMi0", &format!("CBMi{year}")).into_bytes())
        });
        let search = online(news, Site::new(|_| Err(Refusal::NoAnswer)));
        let asked = request("buget", None);
        let mut known = Known::default();
        assert_eq!(known.sift(search.search(&asked, true, NOW).await.unwrap()).len(), 1);
        let heard = Mutex::new(Vec::new());
        search.all_years(&asked, known, NOW, &|step, new| heard.lock().unwrap().push((step, new))).await;
        let heard = heard.into_inner().unwrap();
        let last = heard.last().unwrap().0;
        assert_eq!(last, AllYears { is_running: false, done: 19, total: 19, texts: Texts::Unavailable, has_failed: false });
        let titles: Vec<&str> = heard.iter().flat_map(|(_, new)| new).map(|s| s.title.as_str()).collect();
        assert_eq!(titles, (2008..2026).rev().map(|y| format!("Bugetul pe {y}")).collect::<Vec<_>>(), "2026 was there already");
    }

    #[tokio::test]
    async fn when_google_stops_answering_what_was_found_stays() {
        let news = Site::new(|url: &str| if url.contains("after%3A2024") { Err(Refusal::Status(429)) } else { Ok(sample()) });
        let search = online(news.clone(), Site::new(|_| Ok(b"{}".to_vec())));
        let heard = Mutex::new(Vec::new());
        search.all_years(&request("buget", None), Known::default(), NOW, &|step, new| heard.lock().unwrap().push((step, new.len()))).await;
        let heard = heard.into_inner().unwrap();
        assert_eq!(heard.last().unwrap().0, AllYears { is_running: false, done: 2, total: 19, texts: Texts::Found { count: 0 }, has_failed: true });
        assert_eq!((heard.iter().map(|h| h.1).sum::<usize>(), news.queries().len()), (2, 3));
    }
}
