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

// ---------- Digi24 ----------

/// Digi24 video pages, checked against a live page (December 2026):
///
/// * JSON-LD `VideoObject.contentUrl` is `v1.iw.ro/video/v/<base64>.mp4`, the **untranscoded
///   original upload** served through a gateway. It is not what Digi24's own player plays, and it
///   starts, then stalls after about a second.
/// * The player config is `<script type="text/template" id="video-player-cfg">` with
///   `{"new-info":{"meta":{"source": <original>, "versions": {"720p.mp4": <transcoded>}, "snapshots": [...]}}}`.
///   JW Player plays the `versions` rendition (`….mp4.720p.mp4`), a web-optimised MP4. Older pages
///   put the same `{"meta":…}` JSON in a `data-info` attribute.
/// * The embeddable player page is `data-embed-base-url-canonical`
///   (`https://www.digi24.ro/embed/video/<slug>-<id>`).
///
/// Stream order: HLS (if ever offered), then the transcoded renditions (720p first, then up to
/// 1080p, then smaller), and the original upload only as a last resort.
pub mod digi24 {
    use scraper::{Html, Selector};
    use serde_json::Value;

    use url::Url;

    use super::{is_stream, normalize_video_url};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PlayerConfig {
        /// The player's streams, best first.
        pub streams: Vec<String>,
        pub embed_url: Option<String>,
        pub poster_url: Option<String>,
    }

    pub fn is_digi24(url: &str) -> bool {
        Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).is_some_and(|h| {
            h == "digi24.ro" || h.ends_with(".digi24.ro") || h == "iw.ro" || h.ends_with(".iw.ro")
        })
    }

    fn parse_json(text: &str) -> Option<Value> {
        let trimmed = text.trim();
        if trimmed.len() >= 200_000 {
            return None;
        }
        // Raw JSON first; then with HTML entities decoded (attributes escaped twice by some CMSs).
        [trimmed.to_string(), html_escape::decode_html_entities(trimmed).into_owned()]
            .into_iter()
            .filter(|c| c.starts_with('{') || c.starts_with('['))
            .find_map(|c| serde_json::from_str(&c).ok())
    }

    /// Objects that look like Digi24's player `meta` (a `source` and/or `versions`).
    fn find_meta(v: &Value, depth: usize, out: &mut Vec<Value>) {
        if depth >= 6 {
            return;
        }
        match v {
            Value::Array(a) => a.iter().for_each(|x| find_meta(x, depth + 1, out)),
            Value::Object(o) => {
                if o.get("versions").is_some_and(Value::is_object) || o.get("source").is_some_and(Value::is_string) || o.get("sources").is_some_and(Value::is_array) {
                    out.push(v.clone());
                } else {
                    o.values().for_each(|x| find_meta(x, depth + 1, out));
                }
            }
            _ => {}
        }
    }

    /// Lower is better: HLS, 720p, 1080p, 480p, 360p, … then unknown labels.
    pub fn rank_version(label: &str) -> i32 {
        let lower = label.to_ascii_lowercase();
        if lower.contains("m3u8") || lower.contains("hls") {
            return 0;
        }
        let height = lower.find('p').and_then(|p| {
            let digits: String = lower[..p].chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
            (digits.len() >= 3).then(|| digits.parse::<i32>().ok()).flatten()
        });
        match height {
            None => 500,
            Some(720) => 10,
            Some(h) if h > 720 && h <= 1080 => 20,
            Some(h) if h > 480 && h < 720 => 30,
            Some(h) if h <= 480 => 40 + (480 - h) / 10,
            Some(_) => 100, // above 1080p: heavier than a reader needs
        }
    }

    fn ranked_streams(meta: &Value, base: &str) -> Vec<String> {
        let mut ranked: Vec<(i32, String)> = Vec::new();
        let mut add = |raw: Option<&Value>, rank: i32| {
            if let Some(u) = raw.and_then(Value::as_str).and_then(|r| normalize_video_url(r, Some(base))).filter(|u| is_stream(u)) {
                ranked.push((rank, u));
            }
        };
        for key in ["hls", "m3u8", "hlsSource"] {
            add(meta.get(key), 0);
        }
        if let Some(versions) = meta.get("versions").and_then(Value::as_object) {
            for (label, value) in versions {
                add(Some(value), rank_version(label));
            }
        }
        if let Some(sources) = meta.get("sources").and_then(Value::as_array) {
            for s in sources {
                let label = s.get("label").or_else(|| s.get("res")).and_then(Value::as_str).unwrap_or("");
                add(s.get("file").or_else(|| s.get("src")), rank_version(label));
            }
        }
        // The original upload: plays, but it is not web-optimised (see module docs).
        add(meta.get("source"), 900);
        add(meta.get("file"), 900);
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut seen = std::collections::HashSet::new();
        ranked.into_iter().map(|r| r.1).filter(|u| seen.insert(u.clone())).collect()
    }

    /// `data-embed-base-url-canonical` on the article body.
    pub fn embed_url(doc: &Html, base: &str) -> Option<String> {
        let sel = Selector::parse("[data-embed-base-url-canonical]").ok()?;
        let raw = doc.select(&sel).next()?.value().attr("data-embed-base-url-canonical")?;
        normalize_video_url(raw, Some(base)).filter(|u| is_digi24(u))
    }

    pub fn player_config(doc: &Html, base: &str) -> Option<PlayerConfig> {
        let mut metas = Vec::new();
        if let Ok(sel) = Selector::parse(r#"script#video-player-cfg, script[id^="video-player-cfg"]"#) {
            for s in doc.select(&sel) {
                if let Some(json) = parse_json(&s.text().collect::<String>()) {
                    find_meta(&json, 0, &mut metas);
                }
            }
        }
        if let Ok(sel) = Selector::parse("[data-info]") {
            for n in doc.select(&sel) {
                if let Some(json) = n.value().attr("data-info").and_then(parse_json) {
                    find_meta(&json, 0, &mut metas);
                }
            }
        }
        let meta = metas.first()?;
        let streams = ranked_streams(meta, base);
        if streams.is_empty() {
            return None;
        }
        let poster = meta.get("snapshots").and_then(Value::as_array).and_then(|a| a.iter().find_map(Value::as_str)).and_then(|s| normalize_video_url(s, Some(base)));
        Some(PlayerConfig { streams, embed_url: embed_url(doc, base), poster_url: poster })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const PAGE: &str = r#"<html><body data-embed-base-url-canonical="https://www.digi24.ro/embed/video/titlu-123">
        <script type="application/ld+json">{"@type":"VideoObject","contentUrl":"https://v1.iw.ro/video/v/AAAA.mp4","name":"T"}</script>
        <script type="text/template" id="video-player-cfg">{"new-info":{"meta":{
          "source":"https://v1.iw.ro/video/v/AAAA.mp4",
          "versions":{"360p.mp4":"https://v1.iw.ro/video/v/AAAA.mp4.360p.mp4","720p.mp4":"https://v1.iw.ro/video/v/AAAA.mp4.720p.mp4","1080p.mp4":"https://v1.iw.ro/video/v/AAAA.mp4.1080p.mp4"},
          "snapshots":["https://v1.iw.ro/snap/1.jpg"]}}}</script></body></html>"#;

        #[test]
        fn plays_the_transcoded_rendition_not_the_stalling_original() {
            let doc = Html::parse_document(PAGE);
            let cfg = player_config(&doc, "https://www.digi24.ro/stiri/x-123").unwrap();
            assert_eq!(cfg.streams[0], "https://v1.iw.ro/video/v/AAAA.mp4.720p.mp4");
            assert_eq!(cfg.streams[1], "https://v1.iw.ro/video/v/AAAA.mp4.1080p.mp4");
            assert_eq!(cfg.streams.last().unwrap(), "https://v1.iw.ro/video/v/AAAA.mp4", "original only as last resort");
            assert_eq!(cfg.embed_url.as_deref(), Some("https://www.digi24.ro/embed/video/titlu-123"));
            assert_eq!(cfg.poster_url.as_deref(), Some("https://v1.iw.ro/snap/1.jpg"));
        }

        #[test]
        fn older_pages_use_data_info_even_double_escaped() {
            let html = r#"<div data-info="{&quot;meta&quot;:{&quot;hls&quot;:&quot;https://x.iw.ro/a/index.m3u8&quot;,&quot;versions&quot;:{&quot;720p.mp4&quot;:&quot;https://x.iw.ro/a.720p.mp4&quot;}}}"></div>"#;
            let cfg = player_config(&Html::parse_document(html), "https://www.digi24.ro/stiri/x-1").unwrap();
            assert_eq!(cfg.streams[0], "https://x.iw.ro/a/index.m3u8", "HLS first");
            assert_eq!(cfg.streams.len(), 2);
            assert!(player_config(&Html::parse_document("<p>fără video</p>"), "https://www.digi24.ro/").is_none());
        }

        #[test]
        fn version_ranking() {
            assert!(rank_version("720p.mp4") < rank_version("1080p.mp4"));
            assert!(rank_version("1080p.mp4") < rank_version("480p.mp4"));
            assert!(rank_version("480p.mp4") < rank_version("360p.mp4"));
            assert!(rank_version("360p.mp4") < rank_version("2160p.mp4") || rank_version("2160p.mp4") == 100);
            assert_eq!(rank_version("hls"), 0);
            assert!(is_digi24("https://v1.iw.ro/x") && !is_digi24("https://evil.ro/"));
        }
    }
}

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
