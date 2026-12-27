//! Social posts and clips inside a story (YouTube, Facebook, X, Instagram, TikTok) as static cards:
//! nothing is ever loaded from those platforms.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Selector};
use url::Url;

use crate::model::{Block, EmbedPlatform};
use crate::text::{collapse_whitespace, plain_text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedCard {
    pub platform: EmbedPlatform,
    pub title: String,
    pub excerpt: String,
    pub url: String,
}

impl EmbedCard {
    fn new(platform: EmbedPlatform, title: impl Into<String>, url: impl Into<String>) -> EmbedCard {
        EmbedCard { platform, title: title.into(), excerpt: String::new(), url: url.into() }
    }

    pub fn block(&self) -> Block {
        Block::EmbedCard { platform: self.platform, title: self.title.clone(), excerpt: self.excerpt.clone(), url: self.url.clone() }
    }
}

fn text_of(element: ElementRef) -> String {
    collapse_whitespace(&element.text().collect::<String>())
}

/// The post an element shows; None for anything else (adverts, maps, "follow our page" boxes).
pub fn card(element: ElementRef, base: &str) -> Option<EmbedCard> {
    match element.value().name() {
        "blockquote" => quote_card(element),
        "iframe" => {
            let address = ["src", "data-src", "data-lazy-src", "data-cfsrc"].iter().filter_map(|a| element.value().attr(a)).find(|v| !v.is_empty() && !v.starts_with("about:"))?;
            let mut card = target(Url::parse(base).ok()?.join(address).ok()?.as_str())?;
            let label = collapse_whitespace(element.value().attr("title").unwrap_or_default());
            let lower = label.to_lowercase();
            if !label.is_empty() && !["youtube", "facebook", "video player", "embed", "iframe"].iter().any(|g| lower.contains(g)) {
                card.title = label;
            }
            Some(card)
        }
        _ => target(element.value().attr("data-href")?).map(|c| EmbedCard { excerpt: excerpt(element), ..c }),
    }
}

fn quote_card(quote: ElementRef) -> Option<EmbedCard> {
    static LINKS: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
    static SHARED_BY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:shared by|distribuit[ăa] de)\s+(.+?\))").unwrap());
    static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[—–-]\s*([^—]{1,80}?\(@\w+\))").unwrap());
    let class = quote.value().attr("class").unwrap_or_default().to_lowercase();
    let links: Vec<&str> = quote.select(&LINKS).filter_map(|a| a.value().attr("href")).collect();
    if class.contains("instagram-media") {
        let card = target(quote.value().attr("data-instgrm-permalink").filter(|p| !p.is_empty()).or(links.first().copied())?)?;
        let author = SHARED_BY.captures(&text_of(quote)).map(|c| c[1].to_string());
        return Some(EmbedCard { platform: EmbedPlatform::Instagram, title: author.unwrap_or(card.title), ..EmbedCard::new(EmbedPlatform::Instagram, "", card.url) });
    }
    if class.contains("tiktok-embed") {
        return target(quote.value().attr("cite")?).map(|c| EmbedCard { platform: EmbedPlatform::Tiktok, excerpt: excerpt(quote), ..c });
    }
    // X: the address of the post is the dated link that closes the quote.
    let is_post = |l: &&&str| l.contains("/status/");
    if !class.contains("twitter-") && !links.last().is_some_and(|l| l.contains("/status/")) {
        return None;
    }
    let card = target(links.iter().rev().find(is_post)?).filter(|c| c.platform == EmbedPlatform::X)?;
    let author = SIGNATURE.captures_iter(&text_of(quote)).last().map(|c| c[1].to_string());
    Some(EmbedCard { title: author.unwrap_or(card.title), excerpt: excerpt(quote), ..EmbedCard::new(EmbedPlatform::X, "", card.url) })
}

/// The first paragraph of a post, without the short link at its end.
fn excerpt(element: ElementRef) -> String {
    static PARAGRAPHS: LazyLock<Selector> = LazyLock::new(|| Selector::parse("p").unwrap());
    static SHORT_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:https?://)?(?:t\.co|pic\.twitter\.com)/\w+").unwrap());
    let first = element.select(&PARAGRAPHS).map(|p| plain_text(&SHORT_LINK.replace_all(&text_of(p), ""))).find(|t| t.chars().count() > 1).unwrap_or_default();
    // "— Name (@handle) March 10, 2024": the signature alone says nothing.
    if first.starts_with('—') { String::new() } else { first }
}

/// The public page behind the address of a player, plugin or post.
pub fn target(address: &str) -> Option<EmbedCard> {
    static VIDEO_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w-]{11}$").unwrap());
    static HANDLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^@?[\w.]{2,}$").unwrap());
    static OWNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][\w.]{3,}$").unwrap());
    let url = Url::parse(address).ok()?;
    let full_host = url.host_str()?.to_lowercase();
    let host = ["www.", "m.", "mobile.", "web."].iter().find_map(|p| full_host.strip_prefix(p)).unwrap_or(&full_host);
    let path = url.path();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let value = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let after = |marker: &str| path.split_once(marker).and_then(|(_, rest)| rest.split('/').find(|p| !p.is_empty())).map(str::to_string);
    let handle = || parts.first().filter(|p| HANDLE.is_match(p)).map(|p| format!("@{}", p.trim_start_matches('@')));
    let is_number = |id: &String| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
    match host {
        "youtube.com" | "youtube-nocookie.com" | "youtu.be" => {
            let id = if host == "youtu.be" { parts.first().map(|p| p.to_string()) } else { after("/embed/").or_else(|| after("/shorts/")).or_else(|| value("v")) };
            let id = id.filter(|id| VIDEO_ID.is_match(id))?;
            Some(EmbedCard::new(EmbedPlatform::Youtube, "Clip pe YouTube", format!("https://www.youtube.com/watch?v={id}")))
        }
        "facebook.com" => {
            if path.contains("/plugins/") {
                let href = value("href").filter(|_| path.contains("post.php") || path.contains("video.php"))?;
                return if href.contains("/plugins/") { None } else { target(&href) };
            }
            if !["/videos/", "/reel/", "/posts/", "/photo", "permalink.php", "/watch", "/share/", "story.php"].iter().any(|m| path.contains(m)) {
                return None;
            }
            let kind = if ["/videos/", "/reel/", "/watch"].iter().any(|m| path.contains(m)) { "Clip pe Facebook" } else { "Postare pe Facebook" };
            let is_page = |owner: &&&str| OWNER.is_match(owner) && !["reel", "watch", "photo", "photo.php", "share", "permalink.php", "story.php"].contains(owner);
            let title = parts.first().filter(is_page).map_or(kind.to_string(), |owner| format!("{kind} · {owner}"));
            Some(EmbedCard::new(EmbedPlatform::Facebook, title, clean(&url, &["story_fbid", "id", "fbid", "v"])))
        }
        "twitter.com" | "x.com" if path.contains("/status/") => Some(EmbedCard::new(EmbedPlatform::X, handle().unwrap_or("Postare pe X".into()), clean(&url, &[]))),
        "platform.twitter.com" | "platform.x.com" => {
            let id = value("id").filter(is_number)?;
            Some(EmbedCard::new(EmbedPlatform::X, "Postare pe X", format!("https://x.com/i/status/{id}")))
        }
        "instagram.com" => {
            let at = parts.iter().position(|p| ["p", "reel", "tv"].contains(p))?;
            Some(EmbedCard::new(EmbedPlatform::Instagram, "Postare pe Instagram", format!("https://www.instagram.com/{}/{}/", parts[at], parts.get(at + 1)?)))
        }
        "tiktok.com" => {
            if let Some(id) = after("/embed/v2/").or_else(|| after("/player/v1/")).filter(is_number) {
                return Some(EmbedCard::new(EmbedPlatform::Tiktok, "Clip pe TikTok", format!("https://www.tiktok.com/@/video/{id}")));
            }
            (path.contains("/video/") || path.contains("/photo/")).then(|| EmbedCard::new(EmbedPlatform::Tiktok, handle().unwrap_or("Clip pe TikTok".into()), clean(&url, &[])))
        }
        _ => None,
    }
}

/// https, and only the parameters that say which post it is.
fn clean(url: &Url, keeping: &[&str]) -> String {
    let mut out = url.clone();
    let _ = out.set_scheme("https");
    out.set_fragment(None);
    let kept: Vec<(String, String)> = url.query_pairs().filter(|(k, _)| keeping.contains(&k.as_ref())).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    out.set_query(None);
    if !kept.is_empty() {
        out.query_pairs_mut().extend_pairs(kept);
    }
    out.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_and_plugins_lead_to_the_public_page() {
        let found = |a: &str| target(a).map(|c| (c.platform, c.title, c.url));
        assert_eq!(found("https://www.youtube.com/embed/8xSNiPx791A?rel=0"), Some((EmbedPlatform::Youtube, "Clip pe YouTube".into(), "https://www.youtube.com/watch?v=8xSNiPx791A".into())));
        assert_eq!(
            found("https://www.facebook.com/plugins/post.php?href=https%3A%2F%2Fwww.facebook.com%2FGuvernulRomaniei%2Fposts%2F123%3Futm%3D1&width=500"),
            Some((EmbedPlatform::Facebook, "Postare pe Facebook · GuvernulRomaniei".into(), "https://www.facebook.com/GuvernulRomaniei/posts/123".into()))
        );
        assert_eq!(found("https://x.com/nume/status/12?s=20"), Some((EmbedPlatform::X, "@nume".into(), "https://x.com/nume/status/12".into())));
        assert_eq!(found("https://www.instagram.com/reel/AbC/?igsh=1"), Some((EmbedPlatform::Instagram, "Postare pe Instagram".into(), "https://www.instagram.com/reel/AbC/".into())));
        assert_eq!(found("https://www.tiktok.com/embed/v2/7123"), Some((EmbedPlatform::Tiktok, "Clip pe TikTok".into(), "https://www.tiktok.com/@/video/7123".into())));
        for other in ["https://www.facebook.com/plugins/page.php?href=https%3A%2F%2Fwww.facebook.com%2Fdigi24", "https://www.google.com/maps/embed?pb=1", "https://www.youtube.com/embed/scurt"] {
            assert_eq!(found(other), None, "{other}");
        }
    }
}
