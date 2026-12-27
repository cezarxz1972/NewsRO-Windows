//! Turns whatever was typed as a journalist's name into what outlets need: one identity whatever
//! the diacritics and the order of the names, and the author-page addresses worth trying.

use std::sync::LazyLock;

use regex::Regex;

use crate::author::{is_desk, is_initials, normalize_author, split_byline};
use crate::model::Article;
use crate::text::{collapse_whitespace, normalize};

/// Folded words of the name, initials left out ("Ștefan C. Țăranu" → ["stefan", "taranu"]).
pub fn words(name: &str) -> Vec<String> {
    normalize(name).split_whitespace().filter(|w| w.chars().count() > 1).map(str::to_string).collect()
}

/// Author-page slugs to try, most likely first: as typed, then surname first ("Popescu Ion" →
/// "ion-popescu"). A single word is no address; the outlet's own author list may still name the
/// person (see [`known_slugs`]).
pub fn slugs(name: &str) -> Vec<String> {
    let words = words(name);
    if words.len() < 2 {
        return Vec::new();
    }
    let last = words.len() - 1;
    // Surname typed first: one name moves to the end, or the last one to the front.
    let orders = [words.clone(), [&words[1..], &words[..1]].concat(), [&words[last..], &words[..last]].concat()];
    let mut out: Vec<String> = Vec::new();
    for slug in orders.iter().map(|o| o.join("-")) {
        if !out.contains(&slug) {
            out.push(slug);
        }
    }
    out
}

/// Slugs of an outlet's own author list that belong to the name: all its words, in any order.
pub fn known_slugs(known: &[String], name: &str) -> Vec<String> {
    let wanted = words(name);
    if wanted.is_empty() {
        return Vec::new();
    }
    let fits = |slug: &&String| {
        let slug = slug.to_lowercase();
        let parts: Vec<&str> = slug.split('-').collect();
        wanted.iter().all(|w| parts.contains(&w.as_str()))
    };
    known.iter().filter(fits).take(3).cloned().collect()
}

/// The byline names this person (one name of several is enough), whatever the order and the
/// diacritics. A lone surname matches everyone who bears it.
pub fn matches(byline: Option<&str>, name: &str) -> bool {
    let wanted = words(name);
    let Some(byline) = byline.filter(|_| !wanted.is_empty()) else { return false };
    split_byline(byline).iter().any(|person| {
        let person = normalize(person);
        let parts: Vec<&str> = person.split_whitespace().collect();
        wanted.iter().all(|w| parts.iter().any(|p| p == w || (w.len() >= 3 && p.starts_with(w.as_str()))))
    })
}

/// The journalist's name as their author page prints it (`<h1>Sabrina Saghin</h1>`), so every
/// story of a verified page carries the outlet's own spelling. None when no heading names them.
pub fn heading(html: &str, name: &str) -> Option<String> {
    static H1: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<h1\b[^>]*>(.*?)</h1>").unwrap());
    H1.captures_iter(html).take(4).filter_map(|m| normalize_author(&m[1])).find(|h| !is_desk(h) && matches(Some(h), name))
}

pub(crate) fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect()).unwrap_or_default()
}

/// The name as typed, capitalised when it was typed in lowercase.
pub fn typed_name(name: &str) -> String {
    let typed = collapse_whitespace(name);
    if typed != typed.to_lowercase() {
        return typed;
    }
    typed.split(' ').map(|w| w.split('-').map(capitalized).collect::<Vec<_>>().join("-")).collect::<Vec<_>>().join(" ")
}

/// Stamps the stories of a verified author page. A byline already naming the journalist stays.
pub fn attribute(articles: &mut [Article], name: &str) {
    for a in articles.iter_mut().filter(|a| !matches(a.author.as_deref(), name)) {
        let other = a.author.take().filter(|o| !is_desk(o) && !is_initials(o));
        a.author = Some(other.map_or_else(|| name.to_string(), |o| format!("{name}, {o}")));
    }
}

/// "maria-isopescu" / "iulia-iancu-id133" → "Maria Isopescu" / "Iulia Iancu".
pub fn name_from_slug(slug: &str) -> Option<String> {
    static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-id\d+$|-\d+$").unwrap());
    let stem = TAIL.replace(slug, "");
    let words: Vec<&str> = stem.split('-').filter(|w| !w.is_empty() && !w.bytes().all(|b| b.is_ascii_digit())).collect();
    (2..=5).contains(&words.len()).then(|| words.iter().map(|w| capitalized(w)).collect::<Vec<_>>().join(" "))
}

/// `https://observatornews.ro/autori/iulia-iancu-id133.html` of the journalist, from one of their
/// stories (the number in the address is printed nowhere else).
pub fn observator_author_page(html: &str, name: &str) -> Option<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/autori/([a-z0-9\-]+-id\d+)\.html").unwrap());
    LINK.captures_iter(html)
        .take(8)
        .find(|m| name_from_slug(&m[1]).is_some_and(|person| matches(Some(&person), name)))
        .map(|m| format!("https://observatornews.ro/autori/{}.html", &m[1]))
}

// ---------- What a listing says about its own paging ----------

/// This is how the end of an archive is known: counting the cards on a page guesses wrong whenever
/// a card is of a kind the parser skips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListingPager {
    /// Highest page number linked ("1 2 3 … 105 ›").
    pub last: Option<u32>,
    /// The page's canonical address, when it has one.
    pub canonical: Option<String>,
}

/// `<link rel="canonical" href="…">`: the address a page gives itself.
pub fn canonical_link(html: &str) -> Option<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<link\b[^>]*>").unwrap());
    static HREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"href="([^"]+)""#).unwrap());
    LINK.find_iter(html).take(60).find(|m| m.as_str().contains("canonical")).and_then(|m| HREF.captures(m.as_str())).map(|m| m[1].to_string())
}

impl ListingPager {
    /// `parameter` is the page parameter of the outlet's listing ("page" or "p"); `path` the last
    /// part of the listing's own path: links to other listings do not count.
    pub fn read(html: &str, parameter: &str, path: &str) -> ListingPager {
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?&;](p|page)=(\d{1,5})").unwrap());
        // Observator links only the pages nearby and says the total in its title.
        static TOTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"agina \d+ din (\d{1,5})").unwrap());
        let decoded = |s: &str| percent_encoding::percent_decode_str(&s.to_lowercase()).decode_utf8_lossy().into_owned();
        let wanted = decoded(path);
        let mut last: Option<u32> = None;
        for m in NUMBER.captures_iter(html).filter(|m| &m[1] == parameter) {
            let end = m.get(0).unwrap().start();
            let mut start = end.saturating_sub(300);
            while !html.is_char_boundary(start) {
                start += 1;
            }
            let Some(quote) = html[start..end].rfind(['"', '\'']) else { continue };
            if wanted.is_empty() || decoded(&html[start + quote..end]).contains(&wanted) {
                last = last.max(m[2].parse().ok());
            }
        }
        last = last.max(TOTAL.captures(html).and_then(|m| m[1].parse().ok()));
        ListingPager { last, canonical: canonical_link(html) }
    }
}
