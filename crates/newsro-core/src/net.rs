//! One shared HTTP client (rustls, gzip/brotli, HTTP/2) with strict timeouts and size caps so the
//! CPU and radio go back to idle quickly.

use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, PRAGMA, REFERER};

use crate::dates::now_ms;
use crate::gate::SiteGate;
use crate::sitemap_cache::Validators;

pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";

/// Largest page body read into memory (homepages are ~1 MB; sitemaps a few MB).
pub const MAX_TEXT: usize = 12 * 1024 * 1024;

/// A yearly sitemap is a few megabytes: longer than a page may take.
const LARGE_FILE: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("HTTP {0}")]
    Status(u16),
    #[error("răspuns prea mare")]
    TooLarge,
    /// The site shows a check meant for a person: NewsRO stops asking for a while.
    #[error("site-ul cere o verificare în browser")]
    BrowserCheck,
    #[error(transparent)]
    Request(#[from] reqwest::Error),
}

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    timeout: Duration,
    gate: Arc<SiteGate>,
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
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(4))
            .timeout(timeout)
            .pool_idle_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(2)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let is_foreign = |u: &reqwest::Url| u.host_str().is_some_and(crate::protv::is_foreign_host);
                // stirileprotv.ro never leads to protv.md: the request ends with its 3xx code.
                if is_foreign(attempt.url()) && !attempt.previous().last().is_some_and(is_foreign) {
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
        Http { client, timeout, gate: Arc::default() }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Which sites are paused because they asked for a browser check.
    pub fn gate(&self) -> &SiteGate {
        &self.gate
    }

    /// Waits for the next free moment of a long reading of this site (see
    /// [`SiteGate::reserve_paced`]), on top of the pause its robots.txt asks for.
    pub async fn wait_paced(&self, url: &str) {
        let wait = self.gate.reserve_paced(url, now_ms());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        self.wait_turn(url).await;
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

    /// GET a page. `force` bypasses every intermediary cache (no conditional headers are ever sent).
    pub async fn get_bytes(&self, url: &str, force: bool, extra: &[(&str, &str)], max: usize) -> Result<Vec<u8>, NetError> {
        Self::read_capped(self.send(url, force, extra, None).await?, max).await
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
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let validators = Validators { etag: header("etag"), last_modified: header("last-modified") };
        Ok(Some((Self::read_capped(response, max).await?, validators)))
    }

    /// The answer to one page request, once it is known to be a good one.
    async fn send(&self, url: &str, force: bool, extra: &[(&str, &str)], timeout: Option<Duration>) -> Result<reqwest::Response, NetError> {
        if !self.gate.admits(url, force, now_ms()) {
            return Err(NetError::BrowserCheck);
        }
        let mut request = self.client.get(url);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        if force {
            request = request.header(CACHE_CONTROL, "no-cache, no-store, max-age=0").header(PRAGMA, "no-cache");
        }
        for (k, v) in extra {
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                request = request.header(name, value);
            }
        }
        let response = Self::go(request).await?;
        if is_browser_check(response.headers()) {
            self.gate.record_browser_check(url, now_ms());
            return Err(NetError::BrowserCheck);
        }
        let status = response.status();
        if status.as_u16() < 400 {
            self.gate.record_answer(url);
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
