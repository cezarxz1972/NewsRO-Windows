//! Recognises the same photo behind different addresses, so the lead picture is never shown twice.
//!
//! Outlets serve one file through resizers (`?w=`, `?resize=`), with size suffixes (`-1024x576`,
//! `-scaled`, `-e1770406281220`) and through proxies that carry the original address inside their own
//! (Observator `?u=`, thumbor paths at Economedia and G4Media, Digi24's base64 gateway).

use std::sync::LazyLock;

use base64::Engine as _;
use percent_encoding::percent_decode_str;
use regex::Regex;
use url::Url;

pub fn same(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (Some(first), Some(second)) = (key(a), key(b)) else { return false };
    if first == second {
        return true;
    }
    // The same upload under another folder or host; generic names ("image", "1") prove nothing.
    let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_string();
    let (one, other) = (name(&first), name(&second));
    one == other && one.chars().count() >= 8 && one.contains(|c: char| c.is_numeric() || c == '-' || c == '_')
}

/// Lowercased path of the original file, without extension, size suffixes or query.
fn key(address: &str) -> Option<String> {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:[-_]\d{2,4}x\d{2,4}|-scaled|-e\d{10,}|-rotated)$").unwrap());
    let url = original(Url::parse(address).ok()?, 0);
    let mut path = percent_decode_str(url.path()).decode_utf8_lossy().to_lowercase();
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    if let Some(dot) = path.rfind('.').filter(|dot| path.len() - dot <= 6 && !path[*dot..].contains('/')) {
        path.truncate(dot);
    }
    while let Some(marker) = MARKER.find(&path).map(|m| m.start()) {
        path.truncate(marker);
    }
    Some(path)
}

/// The path of the original file, also behind a proxy, in lower case.
pub fn original_path(address: &str) -> Option<String> {
    Some(original(Url::parse(address).ok()?, 0).path().to_lowercase())
}

/// The original address carried inside a proxy's, or the address itself.
fn original(url: Url, depth: u8) -> Url {
    if depth >= 3 {
        return url;
    }
    match digi24_source(&url).or_else(|| query_target(&url)).or_else(|| path_target(&url)) {
        Some(inner) => original(inner, depth + 1),
        None => url,
    }
}

/// `s.iw.ro/gateway/g/<base64, cut by slashes>.thumb.jpg` → its `fileSource`.
fn digi24_source(url: &Url) -> Option<Url> {
    let (_, encoded) = url.path().split_once("/gateway/g/")?;
    let encoded: String = encoded
        .split('.')
        .next()?
        .replace("%3D", "")
        .chars()
        .filter_map(|c| match c {
            '/' | '=' => None,
            '-' => Some('+'),
            '_' => Some('/'),
            c => Some(c),
        })
        .collect();
    let query = base64::engine::general_purpose::STANDARD_NO_PAD.decode(encoded).ok()?;
    let source = url::form_urlencoded::parse(&query).find(|(name, _)| name == "fileSource")?.1.into_owned();
    Url::parse(&source).ok()
}

fn query_target(url: &Url) -> Option<Url> {
    url.query_pairs().filter(|(_, value)| value.starts_with("http")).find_map(|(_, value)| Url::parse(&value).ok())
}

fn path_target(url: &Url) -> Option<Url> {
    static INNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)https?(?:%3A|:)(?:%2F|/){1,2}").unwrap());
    let path = url.path();
    let inner = &path[INNER.find(path)?.start()..];
    Url::parse(&percent_decode_str(inner).decode_utf8_lossy()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_photo_behind_resizers_size_suffixes_and_proxies() {
        for (a, b) in [
            ("https://hotnews.ro/wp-content/uploads/2025/10/ID317416_INQUAM-e1770406281220.jpg", "https://hotnews.ro/wp-content/uploads/2025/10/ID317416_INQUAM-1024x576.jpg?resize=800"),
            (
                "https://www.economedia.ro/wp-content/uploads/2026/10/lavinia-scaled.jpg",
                "https://media.economedia.ro/xn4luS1r=/900x900/smart/filters:format(webp)/https%3A%2F%2Fwww.economedia.ro%2Fwp-content%2Fuploads%2F2026%2F10%2Flavinia-1024x1024.jpg",
            ),
            (
                "https://ivm.antenaplay.ro/thumbs/observatornews/2026/12/20/abc123.jpg",
                "https://img.observatornews.ro/?u=https%3A%2F%2Fivm.antenaplay.ro%2Fthumbs%2Fobservatornews%2F2026%2F12%2F20%2Fabc123.jpg&w=1200&h=630&c=1",
            ),
            ("https://cdn.knd.ro/media/521/20552842/1/andreea1.jpg", "https://cdn.knd.ro/media/521/20552842/1/andreea1.jpg?width=667&height=667"),
            ("https://stirileprotv.ro/img/2026/12/20/141505/radu-dragusin.jpg?fm=jpg&q=80&w=1280", "https://stirileprotv.ro/img/2026/12/20/141505/radu-dragusin.jpg?w=640"),
        ] {
            assert!(same(a, b), "{a}");
        }
    }

    /// The size is inside the base64 text, so the two addresses share nothing.
    fn gateway(file: &str, width: u32) -> String {
        let query = format!("fileSource=http%3A%2F%2Fstorage08transcoder.rcs-rds.ro%2Fstorage%2F2026%2F11%2F11%2F{file}.jpg&w={width}&h=630&hash=ab");
        let mut encoded = base64::engine::general_purpose::STANDARD.encode(query);
        encoded.insert(32, '/');
        format!("https://s.iw.ro/gateway/g/{encoded}.thumb.jpg")
    }

    #[test]
    fn digi24s_pictures_are_compared_by_the_file_they_carry() {
        assert!(same(&gateway("3063296_kushner", 1200), &gateway("3063296_kushner", 780)));
        assert!(!same(&gateway("3063296_kushner", 1200), &gateway("3073059_putin", 1200)));
        // As printed on digi24.ro/…-163800 (5 December 2013).
        let small = "https://s.iw.ro/gateway/g/ZmlsZVNvdXJjZT1odHRwJTNBJTJGJTJG/c3RvcmFnZTAzdHJhbnNjb2Rlci5yY3Mt/cmRzLnJvJTJGc3RvcmFnZSUyRjIwMTMl/MkYxMiUyRjA1JTJGMTc5MjIyXzE3OTIy/Ml9oYW5kYmFsLmpwZyZ3PTgwMCZoYXNo/PWJmMDg0ODJmYjYzMjYzNjM1MDdmN2NiMDVlZTY5ODY0.thumb.jpg";
        assert_eq!(key(small).as_deref(), Some("/storage/2013/12/05/179222_179222_handbal"));
    }

    #[test]
    fn different_photos_are_never_merged() {
        for (a, b) in [
            ("https://cdn.knd.ro/media/1/calendar-ortodox-80-2.jpg", "https://cdn.knd.ro/media/1/calendar-ortodox-3-2.jpg"),
            ("https://x.ro/2025/image.jpg", "https://x.ro/2026/image.jpg"),
            ("https://img.observatornews.ro/?u=https%3A%2F%2Fa.ro%2F1.jpg", "https://img.observatornews.ro/?u=https%3A%2F%2Fa.ro%2F2.jpg"),
        ] {
            assert!(!same(a, b), "{a}");
        }
    }
}
