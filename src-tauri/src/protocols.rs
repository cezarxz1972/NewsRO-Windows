//! Custom protocols served by Rust:
//!
//! - `thumb`: `http://thumb.localhost/?u=<image url>&w=<240|640|960|1440>` → downsampled JPEG from the
//!   bounded memory/disk caches. WebView2 never receives a multi-megabyte original.
//! - `media`: `http://media.localhost/?u=<stream url>&r=<referer>` → Referer/Origin-aware video
//!   proxy. HLS playlists are rewritten so every segment and key also goes through the proxy;
//!   MP4 is served in bounded Range chunks.

use std::borrow::Cow;

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::AppState;
use newsro_core::service::LARGEST_PICTURE;
use newsro_core::video::{is_hls, rewrite_playlist};

fn query(request: &Request<Vec<u8>>) -> Vec<(String, String)> {
    let q = request.uri().query().unwrap_or("");
    url::form_urlencoded::parse(q.as_bytes()).into_owned().collect()
}

fn param(q: &[(String, String)], key: &str) -> Option<String> {
    q.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn empty(status: StatusCode) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Cow::Borrowed(&[][..]))
        .unwrap()
}

pub fn thumb<R: Runtime>(ctx: UriSchemeContext<'_, R>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = ctx.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        let q = query(&request);
        let Some(url) = param(&q, "u") else { return responder.respond(empty(StatusCode::BAD_REQUEST)) };
        let edge = match param(&q, "w").and_then(|w| w.parse::<u32>().ok()) {
            Some(w) if w <= 240 => 240,
            // A whole-width picture on a screen scaled to 150% or more.
            Some(w) if w > 960 => LARGEST_PICTURE,
            Some(w) if w > 640 => 960,
            _ => 640,
        };
        let engine = app.state::<AppState>().engine.clone();
        match engine.thumbnail(&url, edge).await {
            Some(bytes) => responder.respond(
                Response::builder()
                    .header(header::CONTENT_TYPE, "image/jpeg")
                    .header(header::CACHE_CONTROL, "max-age=86400")
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(Cow::Owned(bytes.as_ref().clone()))
                    .unwrap(),
            ),
            None => responder.respond(empty(StatusCode::NOT_FOUND)),
        }
    });
}

/// Hosts whose media may be proxied (the outlets' own CDNs); any host is allowed for paths that
/// are clearly media files (HLS segments often come from a generic CDN).
fn allowed(url: &url::Url) -> bool {
    const HOSTS: &[&str] = &[
        "antenaplay.ro", "observatornews.ro", "protv.ro", "stirileprotv.ro", "iw.ro", "digi24.ro", "rcs-rds.ro", "knd.ro", "kanald.ro",
        "agerpres.ro", "hotnews.ro",
    ];
    if url.scheme() != "https" {
        return false;
    }
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}"))) {
        return true;
    }
    let path = url.path().to_ascii_lowercase();
    [".m3u8", ".ts", ".m4s", ".mp4", ".m4v", ".aac", ".key", ".vtt"].iter().any(|e| path.ends_with(e))
}

pub fn proxy_url(target: &str, referer: &str) -> String {
    let enc = |s: &str| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string();
    let base = if cfg!(windows) { "http://media.localhost/" } else { "media://localhost/" };
    format!("{base}?u={}&r={}", enc(target), enc(referer))
}

/// Largest Range chunk fetched per request, and the cap for servers that ignore Range.
const CHUNK: u64 = 4 * 1024 * 1024;
const WHOLE_CAP: usize = 48 * 1024 * 1024;

pub fn media<R: Runtime>(ctx: UriSchemeContext<'_, R>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = ctx.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        if request.method() == tauri::http::Method::OPTIONS {
            return responder.respond(
                Response::builder()
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range")
                    .body(Cow::Borrowed(&[][..]))
                    .unwrap(),
            );
        }
        let q = query(&request);
        let Some(target) = param(&q, "u").and_then(|u| url::Url::parse(&u).ok()).filter(allowed) else {
            return responder.respond(empty(StatusCode::FORBIDDEN));
        };
        let referer = param(&q, "r").filter(|r| r.starts_with("https://")).unwrap_or_default();
        let origin = url::Url::parse(&referer).ok().map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        let mut headers: Vec<(&str, String)> = Vec::new();
        if !referer.is_empty() {
            headers.push(("Referer", referer.clone()));
            headers.push(("Origin", origin));
        }
        let hls = is_hls(target.as_str());
        if !hls {
            // Bounded chunk: "bytes=N-" (what <video> asks for) becomes "bytes=N-(N+4MB-1)".
            let range = request.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).unwrap_or("bytes=0-");
            headers.push(("Range", bounded_range(range)));
        }
        let engine = app.state::<AppState>().engine.clone();
        let max = if hls { 4 << 20 } else { WHOLE_CAP };
        let upstream = match engine.http().proxy(target.as_str(), &headers, max).await {
            Ok(r) => r,
            Err(_) => return responder.respond(empty(StatusCode::BAD_GATEWAY)),
        };
        let content_type = upstream.headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
        let looks_like_playlist = hls || content_type.contains("mpegurl") || upstream.body.starts_with(b"#EXTM3U");
        let mut builder = Response::builder()
            .status(upstream.status)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, "Content-Range, Content-Length, Accept-Ranges");
        if looks_like_playlist && upstream.status < 300 {
            let body = String::from_utf8_lossy(&upstream.body);
            let rewritten = rewrite_playlist(&body, target.as_str(), |u| proxy_url(u, &referer));
            return responder.respond(
                builder
                    .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
                    .header(header::CACHE_CONTROL, "no-store")
                    .body(Cow::Owned(rewritten.into_bytes()))
                    .unwrap(),
            );
        }
        builder = builder.header(header::CONTENT_TYPE, content_type).header(header::ACCEPT_RANGES, "bytes");
        if let Some(range) = upstream.headers.get("content-range").and_then(|v| v.to_str().ok()) {
            builder = builder.header(header::CONTENT_RANGE, range);
        }
        responder.respond(builder.body(Cow::Owned(upstream.body)).unwrap_or_else(|_| empty(StatusCode::BAD_GATEWAY)));
    });
}

/// "bytes=N-" or "bytes=N-M" → at most a 4 MB window starting at N; "bytes=-N" → the last N bytes,
/// 4 MB at most.
pub fn bounded_range(range: &str) -> String {
    let spec = range.trim().strip_prefix("bytes=").unwrap_or("0-");
    // One window at a time: players ask for a single range, and only the first one is served.
    let spec = spec.split(',').next().unwrap_or("0-");
    let (start, end) = spec.split_once('-').unwrap_or(("0", ""));
    if let (true, Ok(last)) = (start.trim().is_empty(), end.trim().parse::<u64>()) {
        return format!("bytes=-{}", last.clamp(1, CHUNK));
    }
    let start: u64 = start.trim().parse().unwrap_or(0);
    let limit = start.saturating_add(CHUNK - 1);
    let end = end.trim().parse::<u64>().ok().map(|e| e.min(limit)).unwrap_or(limit);
    format!("bytes={start}-{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_bounded_to_four_megabytes() {
        assert_eq!(bounded_range("bytes=0-"), "bytes=0-4194303");
        assert_eq!(bounded_range("bytes=100-200"), "bytes=100-200");
        assert_eq!(bounded_range("bytes=10-99999999"), "bytes=10-4194313");
        assert_eq!(bounded_range("garbage"), "bytes=0-4194303");
        assert_eq!(bounded_range("bytes=-500"), "bytes=-500");
        assert_eq!(bounded_range("bytes=-99999999"), "bytes=-4194304");
        assert_eq!(bounded_range("bytes=0-99,200-299"), "bytes=0-99");
        assert_eq!(bounded_range(&format!("bytes={}-", u64::MAX)), format!("bytes={0}-{0}", u64::MAX));
    }

    #[test]
    fn only_outlet_cdns_or_media_files_are_proxied() {
        let ok = |u: &str| allowed(&url::Url::parse(u).unwrap());
        assert!(ok("https://sod3.antenaplay.ro/a/index.m3u8"));
        assert!(ok("https://cdn.example.net/seg-1.ts"));
        assert!(!ok("https://evil.example.com/steal"));
        assert!(!ok("http://sod3.antenaplay.ro/a.m3u8"));
        assert!(proxy_url("https://a.ro/x.m3u8?t=1&b=2", "https://observatornews.ro/").contains("localhost/?u=https%3A%2F%2Fa%2Ero"));
    }
}
