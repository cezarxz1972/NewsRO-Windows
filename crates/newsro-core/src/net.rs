//! One shared HTTP client (rustls, gzip/brotli, HTTP/2) with strict timeouts and size caps so the
//! CPU and radio go back to idle quickly.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, PRAGMA, REFERER};

use crate::breaker::{retry_after, Breaker};
use crate::dates::now_ms;
use crate::gate::{SiteGate, PACED_BURST};
use crate::sitemap_cache::Validators;

/// How the app introduces itself: as the Edge that draws its window. `version` is the one installed
/// on this computer ("145.0.3800.58").
pub fn user_agent(version: Option<&str>) -> String {
    const WHEN_UNKNOWN: u32 = 145;
    let major = version.and_then(|v| v.split('.').next()?.parse().ok()).unwrap_or(WHEN_UNKNOWN);
    format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36 Edg/{major}.0.0.0")
}

/// Largest page body read into memory (homepages are ~1 MB; sitemaps a few MB).
pub const MAX_TEXT: usize = 12 * 1024 * 1024;

/// A yearly sitemap is a few megabytes: longer than a page may take.
const LARGE_FILE: Duration = Duration::from_secs(30);

/// Told until when a page has to wait for its turn.
pub type OnWait = Arc<dyn Fn(i64) + Send + Sync>;

/// Waits shorter than this are part of the usual pace.
pub const NOTICEABLE_WAIT: Duration = Duration::from_secs(5);

tokio::task_local! {
    static ON_WAIT: OnWait;
}

/// Runs `work`; `tell` hears when one of its pages must wait more than a moment, so that whoever
/// waits can be told why nothing moves.
pub async fn telling_waits<T>(tell: OnWait, work: impl std::future::Future<Output = T>) -> T {
    ON_WAIT.scope(tell, work).await
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("HTTP {0}")]
    Status(u16),
    #[error("răspuns prea mare")]
    TooLarge,
    /// The site shows a check meant for a person: NewsRO stops asking for a while.
    #[error("site-ul cere o verificare în browser")]
    BrowserCheck,
    /// The site asked for a pause that is not over.
    #[error("site-ul cere o pauză între cereri")]
    Paused,
    #[error(transparent)]
    Request(#[from] reqwest::Error),
}

impl NetError {
    /// A connection that dropped or a server briefly out of breath: asking once more is worth it.
    pub fn is_passing(&self) -> bool {
        match self {
            NetError::Status(code) => matches!(code, 500 | 502..=504 | 520..=524),
            NetError::Request(e) => !e.is_timeout() && !e.is_builder() && !e.is_redirect(),
            _ => false,
        }
    }
}

/// Pages kept so that a refresh can ask "anything new since?" and get a few bytes back (304).
/// Only for sites that really say when a page changed; packed, and few.
#[derive(Default)]
struct Copies {
    list: Mutex<VecDeque<PackedCopy>>,
}

/// Address, what the site said about its version, and the packed text.
type PackedCopy = (String, Validators, Arc<Vec<u8>>);

impl Copies {
    const MOST: usize = 24;
    const LARGEST: usize = 3 << 20;

    fn get(&self, url: &str) -> Option<(Validators, Arc<Vec<u8>>)> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.0 == url).map(|c| (c.1.clone(), c.2.clone()))
    }

    fn put(&self, url: &str, validators: Validators, text: &str) {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|c| c.0 != url);
        if (validators.etag.is_none() && validators.last_modified.is_none()) || text.len() > Copies::LARGEST {
            return;
        }
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        if let Ok(packed) = out.write_all(text.as_bytes()).and_then(|()| out.finish()) {
            list.push_back((url.to_string(), validators, Arc::new(packed)));
        }
        if list.len() > Copies::MOST {
            list.pop_front();
        }
    }
}

fn unpacked(packed: &[u8]) -> Option<String> {
    let mut text = String::new();
    flate2::read::GzDecoder::new(packed).read_to_string(&mut text).ok()?;
    Some(text)
}

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    timeout: Duration,
    gate: Arc<SiteGate>,
    breaker: Arc<Breaker>,
    copies: Arc<Copies>,
    is_hurried: bool,
}

/// A page's place in a site's queue: given back when nobody waits for the page any more.
struct Turn<'a> {
    gate: &'a SiteGate,
    url: &'a str,
    release: fn(&SiteGate, &str),
    is_taken: bool,
}

impl Turn<'_> {
    fn taken(mut self) {
        self.is_taken = true;
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if !self.is_taken {
            (self.release)(self.gate, self.url);
        }
    }
}

/// What a page says about its own age. A `Last-Modified` equal to the moment of the answer is a
/// clock, not a change (Agerpres and Kanal D print it so): it can never bring a "nothing new".
fn validators_of(headers: &HeaderMap) -> Validators {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let time = |v: &Option<String>| v.as_deref().and_then(|v| chrono::DateTime::parse_from_rfc2822(v).ok()).map(|d| d.timestamp());
    let (modified, answered) = (header("last-modified"), header("date"));
    let is_clock = time(&modified).zip(time(&answered)).is_some_and(|(m, a)| (a - m).abs() < 60);
    Validators { etag: header("etag"), last_modified: modified.filter(|_| !is_clock) }
}

fn is_browser_check(headers: &HeaderMap) -> bool {
    headers.get("cf-mitigated").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("challenge"))
}

pub struct RawResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Http {
    pub fn new(timeout: Duration) -> Http {
        Http::as_browser(timeout, None)
    }

    /// `version`: see [`user_agent`].
    pub fn as_browser(timeout: Duration, version: Option<&str>) -> Http {
        // ring: small, pure-Rust-plus-asm crypto that builds on Windows without CMake or NASM.
        #[allow(deprecated)] // classic suites are fine for news sites
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("ro-RO,ro;q=0.9,en;q=0.5"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml,application/xml,application/rss+xml,application/json;q=0.9,*/*;q=0.8"),
        );
        let builder = reqwest::Client::builder()
            .user_agent(user_agent(version))
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(4))
            .timeout(timeout)
            .pool_idle_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(2)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                // stirileprotv.ro never leads off its own hosts, and no site leads to protv.md: the
                // request ends with its 3xx code.
                let is_own = |u: &reqwest::Url| u.host_str().is_some_and(crate::subsites::is_allowed_host);
                let is_foreign = |u: &reqwest::Url| u.host_str().is_some_and(crate::protv::is_foreign_host);
                let from = attempt.previous().last();
                if (from.is_some_and(is_own) && !is_own(attempt.url())) || (is_foreign(attempt.url()) && !from.is_some_and(is_foreign)) {
                    return attempt.stop();
                }
                if attempt.previous().len() > 6 { attempt.error("prea multe redirecționări") } else { attempt.follow() }
            }));
        // Portable build on a company laptop: the proxy is found the way Windows programs find it.
        #[cfg(windows)]
        let builder = match crate::pac::proxy() {
            Some(proxy) => builder.proxy(proxy),
            None => builder,
        };
        #[cfg(windows)]
        let builder = match crate::tls::config() {
            Some(config) => builder.tls_backend_preconfigured(config),
            None => builder,
        };
        let client = builder.build().expect("HTTP client");
        Http { client, timeout, gate: Arc::default(), breaker: Arc::default(), copies: Arc::default(), is_hurried: false }
    }

    /// For the story the person has just opened: it counts among the site's pages, but does not
    /// queue behind the ones read ahead.
    pub fn hurried(&self) -> Http {
        Http { is_hurried: true, ..self.clone() }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Which sites are paused because they asked for a browser check.
    pub fn gate(&self) -> &SiteGate {
        &self.gate
    }

    /// Which hosts are left alone because they keep failing or asked for a pause.
    pub fn breaker(&self) -> &Breaker {
        &self.breaker
    }

    /// Waits for the next free moment of a long reading of this site (see
    /// [`SiteGate::reserve_paced`]), for room in the site's allowance, leaving `spare` pages of it to
    /// others, and for the pause its robots.txt asks for.
    pub async fn wait_paced(&self, url: &str, spare: usize, burst: i64) {
        let wait = self.gate.reserve_paced(url, burst, now_ms());
        let turn = Turn { gate: &self.gate, url, release: SiteGate::release_paced, is_taken: false };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        loop {
            let rest = self.gate.pause(url, spare, now_ms());
            // Nothing is asked of a paused site: the request ends by itself, at once.
            if rest.is_zero() || self.gate.is_blocked(url) {
                break;
            }
            if rest > NOTICEABLE_WAIT {
                let _ = ON_WAIT.try_with(|tell| tell(now_ms() + rest.as_millis() as i64));
            }
            tokio::time::sleep(rest).await;
        }
        turn.taken();
        self.wait_turn(url).await;
    }

    /// The same for a page that only completes what is already shown: false when the site's
    /// allowance is not free within `patience`, and the page is better read another time.
    pub async fn wait_paced_briefly(&self, url: &str, spare: usize, patience: Duration) -> bool {
        if self.gate.pause(url, spare, now_ms()) > patience {
            return false;
        }
        self.wait_paced(url, spare, PACED_BURST).await;
        true
    }

    /// Waits for the pause a site's robots.txt asks for. Callers with a time budget wait here
    /// first, so a queue of polite requests never eats into the time a page has to answer.
    pub async fn wait_turn(&self, url: &str) {
        if !self.gate.is_blocked(url) {
            let wait = self.gate.reserve_slot(url, now_ms());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
    }

    /// Sends a request. When no connection can be made and the proxy may have changed since it was
    /// asked for (a laptop taken from the office home), once more.
    async fn go(request: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
        #[cfg(windows)]
        if let Some(first) = request.try_clone() {
            return match first.send().await {
                Err(e) if e.is_connect() && crate::pac::forget() => request.send().await,
                other => other,
            };
        }
        request.send().await
    }

    async fn read_capped(mut response: reqwest::Response, max: usize) -> Result<Vec<u8>, NetError> {
        if response.content_length().is_some_and(|l| l as usize > max) {
            return Err(NetError::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > max {
                return Err(NetError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// A page that is read again and again (a feed, a homepage): the site is asked only for what
    /// changed when it can tell, and the copy at hand answers when nothing did.
    pub async fn get_current(&self, url: &str, force: bool) -> Result<String, NetError> {
        let known = self.copies.get(url);
        let mut headers = Vec::new();
        if let Some((validators, _)) = &known {
            headers.extend(validators.etag.as_deref().map(|v| ("if-none-match", v)));
            headers.extend(validators.last_modified.as_deref().map(|v| ("if-modified-since", v)));
        }
        let response = match self.send(url, force, &headers, None).await {
            Err(NetError::Status(304)) => match known.and_then(|(_, packed)| unpacked(&packed)) {
                Some(text) => return Ok(text),
                None => self.send(url, true, &[], None).await?,
            },
            other => other?,
        };
        let validators = validators_of(response.headers());
        let text = String::from_utf8_lossy(&Self::read_capped(response, MAX_TEXT).await?).into_owned();
        self.copies.put(url, validators, &text);
        Ok(text)
    }

    /// GET a page. `force` bypasses every intermediary cache.
    pub async fn get_bytes(&self, url: &str, force: bool, extra: &[(&str, &str)], max: usize) -> Result<Vec<u8>, NetError> {
        Self::read_capped(self.send(url, force, extra, None).await?, max).await
    }

    /// The same with a limit of its own, for a server that takes its time.
    pub async fn get_within(&self, url: &str, extra: &[(&str, &str)], limit: Duration, max: usize) -> Result<Vec<u8>, NetError> {
        Self::read_capped(self.send(url, false, extra, Some(limit)).await?, max).await
    }

    /// The first `max` bytes of a file, whether or not the server honours the range asked for.
    pub async fn get_prefix(&self, url: &str, max: usize) -> Result<Vec<u8>, NetError> {
        let range = format!("bytes=0-{}", max.saturating_sub(1));
        let mut response = self.send(url, false, &[("range", &range), ("accept-encoding", "identity")], None).await?;
        let mut body = Vec::new();
        while body.len() < max {
            let Some(chunk) = response.chunk().await? else { break };
            body.extend_from_slice(&chunk);
        }
        body.truncate(max);
        Ok(body)
    }

    /// GET that asks only for something newer than the copy at hand; None when that copy is still
    /// good (304).
    pub async fn get_if_changed(&self, url: &str, known: &Validators, max: usize) -> Result<Option<(Vec<u8>, Validators)>, NetError> {
        let mut headers = Vec::new();
        if let Some(etag) = known.etag.as_deref() {
            headers.push(("if-none-match", etag));
        }
        if let Some(date) = known.last_modified.as_deref() {
            headers.push(("if-modified-since", date));
        }
        let response = match self.send(url, false, &headers, Some(LARGE_FILE)).await {
            Err(NetError::Status(304)) => return Ok(None),
            other => other?,
        };
        let validators = validators_of(response.headers());
        Ok(Some((Self::read_capped(response, max).await?, validators)))
    }

    /// The answer to one page request, once it is known to be a good one.
    async fn send(&self, url: &str, force: bool, extra: &[(&str, &str)], timeout: Option<Duration>) -> Result<reqwest::Response, NetError> {
        if !self.gate.admits(url, force, now_ms()) {
            return Err(NetError::BrowserCheck);
        }
        if !self.breaker.admits(url, true, now_ms()) {
            return Err(NetError::Paused);
        }
        self.gate.record_request(url, now_ms());
        let wait = self.gate.reserve_page(url, now_ms());
        if !wait.is_zero() && !self.is_hurried {
            let turn = Turn { gate: &self.gate, url, release: SiteGate::release_page, is_taken: false };
            tokio::time::sleep(wait).await;
            turn.taken();
        }
        let mut request = self.client.get(url);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        if force {
            request = request.header(CACHE_CONTROL, "no-cache").header(PRAGMA, "no-cache");
        }
        for (k, v) in extra {
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                request = request.header(name, value);
            }
        }
        let response = Self::go(request).await?;
        if is_browser_check(response.headers()) {
            self.gate.record_browser_check(url, response.status().as_u16() == 429, now_ms());
            return Err(NetError::BrowserCheck);
        }
        let status = response.status();
        if status.as_u16() < 400 {
            self.gate.record_answer(url);
        }
        if matches!(status.as_u16(), 429 | 503) {
            let asked = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| retry_after(v, now_ms()));
            if let Some(pause) = asked {
                self.breaker.asked_to_wait(url, pause, now_ms());
            }
        }
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        Ok(response)
    }

    /// GET a picture. Pictures never test whether a paused site works again: they wait for its
    /// pages, and a check on one of them says nothing about the pages.
    pub async fn get_image(&self, url: &str, referer: Option<&str>, max: usize) -> Result<Vec<u8>, NetError> {
        if self.gate.is_blocked(url) {
            return Err(NetError::BrowserCheck);
        }
        let mut request = self.client.get(url);
        if let Some(value) = referer.and_then(|r| HeaderValue::from_str(r).ok()) {
            request = request.header(REFERER, value);
        }
        let response = Self::go(request).await?;
        if is_browser_check(response.headers()) {
            return Err(NetError::BrowserCheck);
        }
        if !response.status().is_success() {
            return Err(NetError::Status(response.status().as_u16()));
        }
        Self::read_capped(response, max).await
    }

    pub async fn get_text(&self, url: &str, force: bool) -> Result<String, NetError> {
        let bytes = self.get_bytes(url, force, &[], MAX_TEXT).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Like `get_text` but never fails: None on any error or timeout.
    pub async fn try_text(&self, url: &str, force: bool) -> Option<String> {
        self.get_text(url, force).await.ok()
    }

    /// Pass-through GET for the media proxy: forwards headers (Range, Referer, Origin) and returns
    /// status, headers and body (bounded).
    pub async fn proxy(&self, url: &str, headers: &[(&str, String)], max: usize) -> Result<RawResponse, NetError> {
        let mut request = self.client.get(url).timeout(Duration::from_secs(20));
        for (k, v) in headers {
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                request = request.header(name, value);
            }
        }
        let response = Self::go(request).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = Self::read_capped(response, max).await?;
        Ok(RawResponse { status, headers, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers every connection with what `reply` makes of the request's text.
    async fn server(reply: impl Fn(&str, usize) -> String + Send + Sync + 'static) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let (seen, reply) = (count.clone(), Arc::new(reply));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (seen, reply) = (seen.clone(), reply.clone());
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 8192];
                    let n = socket.read(&mut buffer).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buffer[..n]).to_lowercase();
                    let answer = reply(&text, seen.fetch_add(1, Ordering::SeqCst));
                    let _ = socket.write_all(answer.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (address, count)
    }

    fn http() -> Http {
        Http::new(Duration::from_secs(5))
    }

    fn ok(headers: &str, body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len())
    }

    #[tokio::test]
    async fn an_unchanged_feed_is_not_downloaded_twice() {
        let (url, count) = server(|request, _| {
            if request.contains("if-none-match: \"v1\"") {
                "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".into()
            } else {
                ok("ETag: \"v1\"\r\n", "<rss>știri</rss>")
            }
        })
        .await;
        let http = http();
        for force in [false, false, true] {
            assert_eq!(http.get_current(&url, force).await.unwrap(), "<rss>știri</rss>");
        }
        assert_eq!(count.load(Ordering::SeqCst), 3);
        // The address of one page never answers for another.
        assert!(http.copies.get("http://altundeva/").is_none());
    }

    #[tokio::test]
    async fn a_clock_in_last_modified_is_no_proof_that_nothing_changed() {
        let clock = "Date: Sun, 27 Dec 2026 02:54:46 GMT\r\nLast-Modified: Sun, 27 Dec 2026 02:54:45 GMT\r\n";
        let (url, _) = server(move |request, i| {
            assert!(!request.contains("if-modified-since"));
            ok(clock, &format!("pagina {i}"))
        })
        .await;
        let http = http();
        assert_eq!(http.get_current(&url, false).await.unwrap(), "pagina 0");
        assert_eq!(http.get_current(&url, false).await.unwrap(), "pagina 1");
        let mut headers = HeaderMap::new();
        headers.insert("date", HeaderValue::from_static("Sun, 27 Dec 2026 02:54:46 GMT"));
        headers.insert("last-modified", HeaderValue::from_static("Sat, 26 Dec 2026 20:55:12 GMT"));
        assert!(validators_of(&headers).last_modified.is_some());
    }

    #[tokio::test]
    async fn a_site_that_asks_for_a_pause_is_not_asked_again_before_it_is_over() {
        let (url, count) = server(|_, _| "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()).await;
        let http = http();
        assert!(matches!(http.get_text(&url, false).await, Err(NetError::Status(429))));
        assert!(matches!(http.get_text(&url, true).await, Err(NetError::Paused)));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(NetError::Status(503).is_passing() && !NetError::Status(429).is_passing() && !NetError::Status(404).is_passing());
    }

    #[test]
    fn the_app_introduces_itself_as_the_edge_that_is_installed() {
        assert!(user_agent(Some("151.0.4012.9")).ends_with("Chrome/151.0.0.0 Safari/537.36 Edg/151.0.0.0"));
        assert_eq!(user_agent(None), user_agent(Some("")));
    }

    #[tokio::test]
    async fn the_story_just_opened_goes_ahead_of_pages_read_for_later() {
        let (address, count) = server(|_, _| "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nda".to_string()).await;
        let http = http();
        // Twenty pages wanted at once: the last of them waits three seconds.
        let queue: Vec<_> = (0..20)
            .map(|n| {
                let (http, url) = (http.clone(), format!("{address}/{n}"));
                tokio::spawn(async move { http.get_text(&url, false).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = std::time::Instant::now();
        assert_eq!(http.hurried().get_text(&format!("{address}/opened"), false).await.unwrap(), "da");
        assert!(started.elapsed() < Duration::from_millis(1_000), "{:?}", started.elapsed());
        assert!(count.load(Ordering::SeqCst) < 15);
        // The ones given up leave their turns: a page asked for now does not wait for them.
        for page in &queue {
            page.abort();
        }
        for page in queue {
            let _ = page.await;
        }
        let started = std::time::Instant::now();
        http.get_text(&format!("{address}/next"), false).await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(1_200), "{:?}", started.elapsed());
    }
}
