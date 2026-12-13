//! Video URL safety, embed recognition, the Observator (Antena) stream resolver and the HLS
//! playlist rewriter used by the app's Referer-aware media proxy.

use std::sync::LazyLock;

use regex::Regex;
use url::Url;

/// Safe absolute HTTPS URL from a scraped value (JSON-escaped, HTML-escaped, protocol-relative or
/// relative), or None for script/data/file schemes and junk.
pub fn normalize_video_url(raw: &str, base: Option<&str>) -> Option<String> {
    let mut text = raw.trim().to_string();
    if text.is_empty() || text.len() >= 4096 {
        return None;
    }
    text = text.replace("\\/", "/").replace("\\u0026", "&").replace("\\x26", "&");
    for _ in 0..4 {
        let next = text
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&#039;", "'")
            .replace("&#39;", "'")
            .replace("&#x2F;", "/")
            .replace("&#x2f;", "/")
            .replace("&#47;", "/")
            .replace("&#038;", "&")
            .replace("&#38;", "&");
        if next == text {
            break;
        }
        text = next;
    }
    let text = text.trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace());
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if ["javascript:", "data:", "about:", "blob:", "file:", "mailto:"].iter().any(|s| lower.starts_with(s)) {
        return None;
    }
    let text = if text.starts_with("//") { format!("https:{text}") } else { text.to_string() };
    let text = text.replace(' ', "%20");
    let parsed = match base.and_then(|b| Url::parse(b).ok()) {
        Some(b) => b.join(&text).ok()?,
        None => Url::parse(&text).ok()?,
    };
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.host_str().is_some_and(|h| h.contains('.')) {
        return None;
    }
    let mut parsed = parsed;
    if parsed.scheme() == "http" {
        parsed.set_scheme("https").ok()?;
    }
    Some(parsed.to_string())
}

pub fn is_stream(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        let p = u.path().to_ascii_lowercase();
        p.ends_with(".mp4") || p.ends_with(".m3u8") || p.ends_with(".m4v")
    })
}

pub fn is_hls(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".m3u8"))
}

/// Hosts and paths that are video players (not ads, maps or social posts).
pub fn is_video_embed(url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return false };
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let path = u.path().to_ascii_lowercase();
    if host.ends_with("youtube.com") || host.ends_with("youtube-nocookie.com") {
        return path.starts_with("/embed/");
    }
    if host.ends_with("player.vimeo.com") || host.ends_with("dailymotion.com") {
        return true;
    }
    if host.ends_with("facebook.com") {
        return path.contains("/plugins/video");
    }
    if host.ends_with("stirileprotv.ro") {
        return path.contains("/video/play/");
    }
    if host.ends_with("observatornews.ro") {
        return path.contains("guid.php");
    }
    if host.ends_with("kanald.ro") {
        return path.contains("video-embed");
    }
    if host.ends_with("digi24.ro") || host.ends_with("iw.ro") {
        return path.contains("video");
    }
    false
}

// ---------- Observator ----------

/// Observator (Antena) videos, checked against live pages in December 2026: article pages carry
/// `.ivmWrapper[data-guid]` and a JSON-LD `embedUrl` of `observatornews.ro/guid.php?guid=…`. The
/// player `ivm.antenaplay.ro/js/embed.js?id=<guid>` writes a signed, short-lived HLS URL and
/// loads Google's IMA SDK; when that SDK is blocked the player swaps in the `oh-no.mp4`
/// "adblocker detected" clip. So the app resolves the signed stream itself (with Observator's
/// Referer/Origin) and plays it in a plain `<video>`: no ads, no IMA, no lock screen.
pub mod observator {
    use super::*;

    pub const REFERER: &str = "https://observatornews.ro/";
    pub const ORIGIN: &str = "https://observatornews.ro";

    pub fn is_observator(url: &str) -> bool {
        Url::parse(url).is_ok_and(|u| {
            let h = u.host_str().unwrap_or("").to_ascii_lowercase();
            h.ends_with("observatornews.ro") || h.ends_with("observator.tv") || h == "ivm.antenaplay.ro"
        })
    }

    pub fn is_valid_guid(v: &str) -> bool {
        (6..=32).contains(&v.len()) && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    }

    /// The Antena video id from `guid.php?guid=…`, `embed.js?id=…` or `embed_weegoo.js?id=…`.
    pub fn guid(url: &str) -> Option<String> {
        if !is_observator(url) {
            return None;
        }
        let u = Url::parse(url).ok()?;
        let key = if u.path().contains("guid.php") {
            "guid"
        } else if u.path().contains("/js/embed") {
            "id"
        } else {
            return None;
        };
        let value = u.query_pairs().find(|(k, _)| k == key)?.1.into_owned();
        is_valid_guid(&value).then_some(value)
    }

    pub fn embed_page_url(guid: &str) -> Option<String> {
        is_valid_guid(guid).then(|| format!("https://observatornews.ro/guid.php?guid={guid}&width=660&height=369"))
    }

    /// The player script, requested without ads.
    pub fn player_script_url(guid: &str) -> Option<String> {
        is_valid_guid(guid).then(|| {
            format!("https://ivm.antenaplay.ro/js/embed.js?id={guid}&width=660&height=369&next=0&playlist=0&wide=true&div_id=__ivm&ads=0&site=Observator.tv")
        })
    }

    static CANDIDATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:https?:)?//[A-Za-z0-9.\-]+/[^\s"'<>\\()\[\]]+"#).unwrap());

    fn is_stream_candidate(url: &str) -> bool {
        let Ok(u) = Url::parse(url) else { return false };
        let path = u.path().to_ascii_lowercase();
        if !(path.ends_with(".m3u8") || path.ends_with(".mp4")) {
            return false;
        }
        let full = url.to_ascii_lowercase();
        !["oh-no", "/temp/", "adblock", "/ads/", "vast", "preroll"].iter().any(|b| full.contains(b))
    }

    /// The direct HLS (preferred) or MP4 stream the player script writes; never the anti-adblock clip.
    pub fn stream_url(script: &str) -> Option<String> {
        let text = script.replace("\\/", "/").replace("\\u0026", "&").replace("\\x26", "&").replace("&amp;", "&");
        let (mut hls, mut mp4) = (None, None);
        for m in CANDIDATE.find_iter(&text) {
            let mut candidate = m.as_str().to_string();
            if candidate.starts_with("//") {
                candidate = format!("https:{candidate}");
            }
            if !is_stream_candidate(&candidate) {
                continue;
            }
            if is_hls(&candidate) {
                hls.get_or_insert(candidate);
            } else {
                mp4.get_or_insert(candidate);
            }
        }
        hls.or(mp4).and_then(|u| normalize_video_url(&u, None))
    }

    /// Minimal host page for the iframe fallback: only Antena's ad-free player script.
    pub fn host_page_html(guid: &str) -> Option<String> {
        let script = player_script_url(guid)?;
        Some(format!(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><base href=\"{REFERER}\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<style>html,body{{margin:0;height:100%;background:#000;overflow:hidden}}#__ivm,#__ivm>*{{width:100%!important;height:100%!important}}</style>\
</head><body><div id=\"__ivm\"></div><script src=\"{script}\"></script></body></html>"
        ))
    }
}

// ---------- HLS proxy rewriting ----------

/// Rewrites every URI in an HLS playlist (segments, variant playlists, `URI="…"` attributes of
/// keys, maps and media) to absolute URLs passed through `proxy`, so a Referer-checking CDN keeps
/// receiving the Referer for every request the player makes.
pub fn rewrite_playlist(body: &str, playlist_url: &str, proxy: impl Fn(&str) -> String) -> String {
    static URI_ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"URI="([^"]+)""#).unwrap());
    let base = Url::parse(playlist_url).ok();
    let absolute = |raw: &str| -> String {
        match &base {
            Some(b) => b.join(raw.trim()).map(|u| u.to_string()).unwrap_or_else(|_| raw.to_string()),
            None => raw.to_string(),
        }
    };
    let mut out = String::with_capacity(body.len() * 2);
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            let rewritten = URI_ATTR.replace_all(trimmed, |c: &regex::Captures| format!("URI=\"{}\"", proxy(&absolute(&c[1]))));
            out.push_str(&rewritten);
        } else {
            out.push_str(&proxy(&absolute(trimmed)));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::observator::*;
    use super::*;

    #[test]
    fn video_url_safety() {
        assert_eq!(normalize_video_url("https:\\/\\/v1.iw.ro\\/a.mp4", None).as_deref(), Some("https://v1.iw.ro/a.mp4"));
        assert_eq!(normalize_video_url("//cdn.knd.ro/v.mp4", None).as_deref(), Some("https://cdn.knd.ro/v.mp4"));
        assert_eq!(normalize_video_url("/v/a.mp4?x=1&amp;y=2", Some("https://stirileprotv.ro/a")).as_deref(), Some("https://stirileprotv.ro/v/a.mp4?x=1&y=2"));
        assert_eq!(normalize_video_url("http://a.ro/v.m3u8", None).as_deref(), Some("https://a.ro/v.m3u8"));
        for bad in ["javascript:alert(1)", "data:video/mp4;base64,AAA", "file:///c/a.mp4", "", "https://localhost/a.mp4", "blob:https://a.ro/x"] {
            assert_eq!(normalize_video_url(bad, None), None, "{bad}");
        }
        assert!(is_stream("https://a.ro/v.MP4") && is_stream("https://a.ro/i.m3u8?t=1") && !is_stream("https://a.ro/v.html"));
    }

    #[test]
    fn only_real_players_count_as_embeds() {
        for yes in ["https://www.youtube.com/embed/abc", "https://player.vimeo.com/video/1", "https://www.facebook.com/plugins/video.php?href=x", "https://stirileprotv.ro/video/play/a/EMBED/"] {
            assert!(is_video_embed(yes), "{yes}");
        }
        for no in ["https://www.youtube.com/watch?v=abc", "https://www.facebook.com/plugins/post.php?href=x", "https://www.google.com/maps/embed?pb=1", "https://ads.example.com/frame"] {
            assert!(!is_video_embed(no), "{no}");
        }
    }

    #[test]
    fn observator_guid_parsing() {
        assert_eq!(guid("https://observatornews.ro/guid.php?guid=8D4u44grZXZ&width=660&height=369").as_deref(), Some("8D4u44grZXZ"));
        assert_eq!(guid("https://ivm.antenaplay.ro/js/embed.js?id=Mk5IrJdtzgk&width=1").as_deref(), Some("Mk5IrJdtzgk"));
        assert_eq!(guid("https://ivm.antenaplay.ro/js/embed_weegoo.js?id=CQJMt9Gmxxu").as_deref(), Some("CQJMt9Gmxxu"));
        assert_eq!(guid("https://www.youtube.com/embed/abc?guid=8D4u44grZXZ"), None);
        assert_eq!(guid("https://observatornews.ro/guid.php?guid=%3Cscript%3E"), None);
        assert_eq!(guid("https://observatornews.ro/guid.php"), None);
    }

    #[test]
    fn observator_script_url_requests_no_ads() {
        let url = player_script_url("8D4u44grZXZ").unwrap();
        assert!(url.starts_with("https://ivm.antenaplay.ro/js/embed.js?id=8D4u44grZXZ") && url.contains("ads=0"));
        assert_eq!(player_script_url("a b"), None);
        assert_eq!(REFERER, "https://observatornews.ro/");
    }

    const STREAM: &str = "https://sod3.antenaplay.ro/observatornews/2026/12/13/b6f83f4454ac23df3dd8df2c56791fddeb550275209b7f4607ae55a04ca6118f_360p-wide.mp4/index.m3u8?version=1&session=3d149a&starttime=1797160000&endtime=1797170000&source=web&guid=8D4u44grZXZ&token=kukhKb";

    #[test]
    fn observator_signed_hls_in_every_encoding() {
        let plain = format!(
            "(function(){{ document.write('<a href=\"{STREAM}\">x</a>'); var s=document.createElement('script'); s.src='//imasdk.googleapis.com/js/sdkloader/ima3.js';\
             a.addEventListener('error', function(ev){{ player.src(\"https://videoassets.antenaplay.ro/temp/oh-no.mp4\"); }}, true); }})();"
        );
        assert_eq!(stream_url(&plain).as_deref(), Some(STREAM));
        let json = format!(r#"var cfg={{"src":"{}","type":"application/x-mpegURL"}};"#, STREAM.replace('/', "\\/").replace('&', "\\u0026"));
        assert_eq!(stream_url(&json).as_deref(), Some(STREAM));
        let html = format!("<source src=\"{}\">", STREAM.replace('&', "&amp;"));
        assert_eq!(stream_url(&html).as_deref(), Some(STREAM));
        let relative = format!("player.src({{src:'{}'}})", &STREAM["https:".len()..]);
        assert_eq!(stream_url(&relative).as_deref(), Some(STREAM));
    }

    #[test]
    fn never_the_adblock_clip() {
        assert_eq!(stream_url(r#"player.src("https://videoassets.antenaplay.ro/temp/oh-no.mp4");"#), None);
        let mp4 = r#"player.src("https://videoassets.antenaplay.ro/temp/oh-no.mp4"); var f="https://sod3.antenaplay.ro/observatornews/2026/12/13/abc_720p.mp4?token=x";"#;
        assert_eq!(stream_url(mp4).as_deref(), Some("https://sod3.antenaplay.ro/observatornews/2026/12/13/abc_720p.mp4?token=x"));
        assert_eq!(stream_url("no video here //vjs.zencdn.net/7.18.1/video.min.js"), None);
    }

    #[test]
    fn host_page_loads_only_the_ad_free_player() {
        let html = host_page_html("Mk5IrJdtzgk").unwrap();
        assert!(html.contains("https://ivm.antenaplay.ro/js/embed.js?id=Mk5IrJdtzgk") && html.contains("ads=0") && html.contains("<div id=\"__ivm\">"));
        assert_eq!(host_page_html("\"><script>"), None);
    }

    #[test]
    fn hls_playlists_are_rewritten_through_the_proxy() {
        let body = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXT-X-MAP:URI=\"/init.mp4\"\n#EXTINF:6.0,\nseg-1.ts?t=1\n\nhttps://cdn2.ro/seg-2.ts\n";
        let out = rewrite_playlist(body, "https://sod3.antenaplay.ro/a/b/index.m3u8?token=x", |u| format!("P[{u}]"));
        assert!(out.contains("URI=\"P[https://sod3.antenaplay.ro/a/b/key.bin]\""));
        assert!(out.contains("URI=\"P[https://sod3.antenaplay.ro/init.mp4]\""));
        assert!(out.contains("\nP[https://sod3.antenaplay.ro/a/b/seg-1.ts?t=1]\n"));
        assert!(out.contains("\nP[https://cdn2.ro/seg-2.ts]\n"));
        assert!(out.starts_with("#EXTM3U\n#EXT-X-KEY"));
    }
}
