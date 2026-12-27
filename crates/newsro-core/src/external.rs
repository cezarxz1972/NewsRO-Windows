//! "Deschide link în Reader": a link typed or pasted by the user, read like any article.

use url::Url;

use crate::model::{Article, Block, Category, ExtractedArticle, ExtractionMethod, Precision, Source};
use crate::text::canonical;

const PREFIX: &str = "web:";

/// Query parameters that only follow the click; dropped so an article keeps one identity.
const TRACKING: [&str; 21] = [
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "igshid", "mc_cid", "mc_eid", "_ga", "_gl", "ref_src", "ref_url", "cmpid",
    "ocid", "spm", "share", "s_cid", "at_medium", "at_campaign",
];

/// `web:nytimes.com`.
pub fn is_web_id(id: &str) -> bool {
    id.len() <= 120
        && id.strip_prefix(PREFIX).is_some_and(|d| {
            d.contains('.') && !d.starts_with('.') && !d.ends_with('.') && d.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        })
}

pub fn domain_of(id: &'static str) -> &'static str {
    id.strip_prefix(PREFIX).unwrap_or(id)
}

/// A clean web address from what the user typed, or None. Quotes and `<…>` around it, tracking
/// parameters and the fragment are dropped; `https://` is added to a bare `site.ro/path`. Other
/// schemes, a user name in the address and hosts without a dot are refused.
pub fn normalize(input: &str) -> Option<String> {
    let mut text = input.trim();
    for (open, close) in [('<', '>'), ('"', '"'), ('\'', '\''), ('„', '”'), ('(', ')')] {
        if let Some(inner) = text.strip_prefix(open).and_then(|t| t.strip_suffix(close)) {
            text = inner.trim();
        }
    }
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let full = if lower.starts_with("//") {
        format!("https:{text}")
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        text.to_string()
    } else {
        // "javascript:", "file:", "mailto:"… A colon after a dotted host is a port.
        let scheme = lower.split_once(':').map(|s| s.0).filter(|s| !s.is_empty() && !s.contains(['.', '/']));
        if scheme.is_some() || !lower.contains('.') {
            return None;
        }
        format!("https://{text}")
    };
    let mut url = Url::parse(&full).ok()?;
    let host = url.host_str()?.trim_matches('.').to_string();
    if !url.username().is_empty() || url.password().is_some() || !host.contains('.') || host.split('.').any(str::is_empty) {
        return None;
    }
    url.set_fragment(None);
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !k.starts_with("utm_") && !TRACKING.contains(&k.as_str())
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        url.set_query(None);
    } else if kept.len() < url.query_pairs().count() {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
    Some(url.to_string())
}

/// `nytimes.com` from `https://www.nytimes.com/…`.
pub fn domain(url: &str) -> String {
    let host = Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

/// The identity of a page: for the outlets NewsRO follows their canonical address; elsewhere the
/// query stays, because many sites tell their articles apart by `?id=`.
pub fn article_id(url: &str) -> String {
    let base = canonical(url);
    if Source::of_url(url).is_some() {
        return base;
    }
    match Url::parse(url).ok().and_then(|u| u.query().map(str::to_string)) {
        Some(query) => format!("{base}?{query}"),
        None => base,
    }
}

/// The page has a text worth reading, not just a title.
pub fn is_readable(content: &ExtractedArticle) -> bool {
    content.method != ExtractionMethod::FeedSummary && !content.blocks.is_empty()
}

/// The first real paragraph, cut to about 300 characters at a word.
fn summary(content: &ExtractedArticle) -> String {
    let lead = content.blocks.iter().find_map(|b| match b {
        Block::Paragraph { text } if text.chars().count() >= 40 => Some(text.as_str()),
        _ => None,
    });
    crate::text::truncate(lead.unwrap_or(""), 300)
}

/// The article behind a link. A page that prints no date is never shown as "acum".
pub fn article(url: &str, content: &ExtractedArticle, published: Option<(i64, Precision)>, now: i64) -> Article {
    let site = domain(url);
    let id = format!("{PREFIX}{site}");
    let source = Source::of_url(url).or_else(|| Source::from_id(&id)).unwrap_or(Source::Web("web:web.local"));
    let title = content.title.trim();
    Article {
        id: article_id(url),
        source,
        title: if title.is_empty() { site } else { title.to_string() },
        summary: summary(content),
        url: url.to_string(),
        image_url: content.lead_image.clone(),
        published_at: published.map_or(now, |p| p.0),
        category: Category::Divers,
        is_noise: false,
        author: content.author.clone(),
        video: content.video.is_some(),
        precision: Some(published.map_or(Precision::Unknown, |p| p.1)),
        previous_title: None,
        previous_summary: None,
        content_updated_at: None,
        outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_links_are_cleaned_or_refused() {
        let ok = |t: &str, want: &str| assert_eq!(normalize(t).as_deref(), Some(want), "{t}");
        ok(" <https://WWW.Site.ro/a?utm_source=x&id=7&fbclid=1#top> ", "https://www.site.ro/a?id=7");
        ok("site.ro/stire", "https://site.ro/stire");
        ok("site.ro:8080/x", "https://site.ro:8080/x");
        ok("//site.ro/x?gclid=1", "https://site.ro/x");
        ok("„http://site.ro”", "http://site.ro/");
        for bad in ["", "javascript:alert(1)", "file:///c:/x.txt", "mailto:a@b.ro", "salut", "http://localhost/x", "https://user:pw@site.ro/", "două cuvinte.ro", "https://a..ro/"] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }

    #[test]
    fn identity_keeps_the_query_only_for_other_sites() {
        assert_eq!(article_id("https://www.nytimes.com/a/?id=7"), format!("{}?id=7", canonical("https://nytimes.com/a")));
        assert_eq!(article_id("https://hotnews.ro/a-1?id=7"), canonical("https://hotnews.ro/a-1"));
        assert!(is_web_id("web:nytimes.com") && !is_web_id("web:") && !is_web_id("web:A.com") && !is_web_id("web:a"));
        let s = Source::from_id("web:nytimes.com").unwrap();
        assert_eq!((s.id(), s.display_name(), s.home(), s.rss()), ("web:nytimes.com", "nytimes.com", "https://nytimes.com", None));
    }
}
