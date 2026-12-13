//! One shared HTTP client (rustls, gzip/brotli, HTTP/2) with strict timeouts and size caps so the
//! CPU and radio go back to idle quickly.

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, PRAGMA};

pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";

/// Largest page body read into memory (homepages are ~1 MB; sitemaps a few MB).
pub const MAX_TEXT: usize = 12 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("HTTP {0}")]
    Status(u16),
    #[error("răspuns prea mare")]
    TooLarge,
    #[error(transparent)]
    Request(#[from] reqwest::Error),
}

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    timeout: Duration,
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
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(4))
            .timeout(timeout)
            .pool_idle_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(2)
            .redirect(reqwest::redirect::Policy::limited(6))
            .build()
            .expect("HTTP client");
        Http { client, timeout }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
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

    /// GET bytes. `force` bypasses every intermediary cache (no conditional headers are ever sent).
    pub async fn get_bytes(&self, url: &str, force: bool, extra: &[(&str, &str)], max: usize) -> Result<Vec<u8>, NetError> {
        let mut request = self.client.get(url);
        if force {
            request = request.header(CACHE_CONTROL, "no-cache, no-store, max-age=0").header(PRAGMA, "no-cache");
        }
        for (k, v) in extra {
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                request = request.header(name, value);
            }
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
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
        let response = request.send().await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = Self::read_capped(response, max).await?;
        Ok(RawResponse { status, headers, body })
    }
}
