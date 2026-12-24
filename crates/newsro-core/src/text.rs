//! Romanian text helpers: diacritic folding, tokens, entities, canonical URLs.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;
use url::Url;

/// Lowercases, folds Romanian diacritics (including the legacy cedilla forms ş/ţ and any other
/// accented letter) and turns everything that is not a letter or digit into a space.
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().flat_map(char::to_lowercase) {
        match ch {
            'a'..='z' | '0'..='9' => out.push(ch),
            'ă' | 'â' | 'à' | 'á' | 'ä' | 'ã' | 'å' => out.push('a'),
            'î' | 'í' | 'ï' | 'ì' => out.push('i'),
            'ș' | 'ş' | 'š' => out.push('s'),
            'ț' | 'ţ' => out.push('t'),
            c if c.is_alphanumeric() => {
                let mut pushed = false;
                for d in c.nfd() {
                    if d.is_ascii_alphanumeric() {
                        out.push(d.to_ascii_lowercase());
                        pushed = true;
                    }
                }
                if !pushed {
                    out.push(' ');
                }
            }
            _ => out.push(' '),
        }
    }
    out
}

/// `normalize` followed by whitespace collapsing and trimming.
pub fn fold(text: &str) -> String {
    collapse_whitespace(&normalize(text))
}

pub static STOPWORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "acea", "aceasta", "aceea", "acel", "acela", "acele", "acelasi", "acest", "acesta", "aceste", "acestea", "acestei",
        "acestui", "acolo", "acum", "adica", "afara", "ale", "alt", "alta", "alte", "altfel", "altii", "altul", "am", "anul",
        "apoi", "aproape", "are", "asa", "asta", "astazi", "astfel", "asupra", "atat", "atata", "atunci", "aveau", "avea",
        "avem", "aveti", "azi", "buna", "bine", "care", "caror", "carui", "cat", "cate", "cati", "catre", "ce", "cea", "cei",
        "cel", "cele", "celor", "cine", "cum", "cumva", "da", "daca", "dar", "dat", "data", "de", "deci", "deja", "deoarece",
        "desi", "despre", "din", "dintr", "dintre", "doar", "dupa", "ea", "ei", "el", "ele", "era", "este", "esti", "eu",
        "fara", "fata", "fi", "fie", "fiecare", "fiind", "foarte", "fost", "fosta", "fusese", "inainte", "inca", "incat",
        "insa", "intr", "intre", "isi", "iar", "ieri", "lor", "lui", "mai", "mare", "mari", "mult", "multe", "multi", "nici",
        "niste", "noi", "nostru", "noua", "nu", "numai", "oare", "ori", "orice", "pana", "pe", "pentru", "peste", "poate",
        "pot", "prea", "prin", "printr", "putea", "sale", "sau", "se", "spre", "sub", "sunt", "suntem", "sunteti", "tot",
        "toata", "toate", "toti", "totusi", "tu", "un", "una", "unde", "unei", "unele", "uneori", "unii", "unor", "unui",
        "unul", "va", "vor", "voi", "zi", "zile", "ziua", "the", "and", "for", "cand", "vreo", "doi", "trei", "patru",
        "cinci", "video", "foto", "live", "update", "breaking", "stiri", "stire", "exclusiv", "ultima", "ora", "ore",
        "spune", "spus", "anunta", "anuntat", "declarat", "dezvaluit", "afla", "iata", "facut", "face", "sambata",
        "duminica", "luni", "marti", "miercuri", "joi", "vineri", "decembrie", "ianuarie", "noaptea", "seara", "dimineata",
    ]
    .into_iter()
    .collect()
});

/// Normalized word tokens without stopwords, numbers and words shorter than three letters.
pub fn tokens(text: &str) -> Vec<String> {
    normalize(text)
        .split_whitespace()
        .filter(|t| t.chars().count() >= 3 && !STOPWORDS.contains(t) && !t.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

/// Prefix stemming: Romanian inflects through suffixes, so six letters identify a word well
/// enough for headline clustering ("exploziile", "exploziilor" → "exploz").
pub fn stem(token: &str) -> String {
    token.chars().take(6).collect()
}

pub fn stems(text: &str) -> HashSet<String> {
    tokens(text).iter().map(|t| stem(t)).collect()
}

pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "1 articol", "14 articole", "20 de articole".
pub fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        0 => format!("0 {many}"),
        n if n % 100 == 0 || n % 100 >= 20 => format!("{n} de {many}"),
        n => format!("{n} {many}"),
    }
}

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());

/// Strips tags, decodes entities (twice, for double-escaped feeds) and collapses whitespace.
pub fn plain_text(html: &str) -> String {
    let mut text = if html.contains('<') { TAG.replace_all(html, " ").into_owned() } else { html.to_string() };
    if text.contains('&') {
        text = decode_entities(&text);
        if text.contains('&') && text.contains(';') {
            text = decode_entities(&text);
        }
    }
    collapse_whitespace(&text.replace('\u{a0}', " "))
}

pub fn decode_entities(text: &str) -> String {
    html_escape::decode_html_entities(text).into_owned()
}

/// `https://host/path` without www, query, fragment or trailing slash.
pub fn canonical(url: &str) -> String {
    let Ok(parsed) = Url::parse(url.trim()) else { return url.to_string() };
    let Some(host) = parsed.host_str() else { return url.to_string() };
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let mut path = parsed.path().to_string();
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path == "/" {
        path.clear();
    }
    format!("https://{host}{path}")
}

static EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.[a-z0-9]{1,5}$").unwrap());

/// Last path component without extension, lowercased.
pub fn slug(url: &str) -> String {
    let Ok(parsed) = Url::parse(url) else { return String::new() };
    let last = parsed.path().split('/').rfind(|p| !p.is_empty()).unwrap_or("");
    let decoded = percent_encoding::percent_decode_str(last).decode_utf8_lossy();
    EXT.replace(&decoded, "").to_lowercase()
}

/// Absolute URL from a possibly relative href (HTML-escaped `&amp;` tolerated).
pub fn resolve_url(raw: &str, base: &str) -> Option<String> {
    let raw = raw.trim().replace("&amp;", "&");
    if raw.is_empty() {
        return None;
    }
    let base = Url::parse(base).ok()?;
    let joined = base.join(&raw).ok()?;
    matches!(joined.scheme(), "http" | "https").then(|| joined.to_string())
}

static TRAILING_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-+\d{5,}$").unwrap());

/// Headline from a URL slug when a sitemap carries no title:
/// `…/ministerul-sanatatii-a-declarat-epidemie-29524` → "Ministerul sanatatii a declarat epidemie".
pub fn title_from_slug(url: &str) -> String {
    let Ok(parsed) = Url::parse(url) else { return url.to_string() };
    let last = parsed.path().split('/').rfind(|p| !p.is_empty()).unwrap_or("");
    let last = EXT.replace(last, "");
    let slug = TRAILING_ID.replace(&last, "");
    let words: Vec<&str> = slug.split(['-', '_']).filter(|w| !w.is_empty()).collect();
    let Some(first) = words.first() else { return url.to_string() };
    let mut chars = first.chars();
    let mut sentence: String = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    sentence.push_str(chars.as_str());
    for w in &words[1..] {
        sentence.push(' ');
        sentence.push_str(w);
    }
    sentence
}

/// Truncates to `max` characters on a char boundary, adding an ellipsis.
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max.saturating_sub(3)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_romanian_diacritics_including_legacy_cedillas() {
        assert_eq!(fold("Știri din Iași și Brașov"), "stiri din iasi si brasov");
        assert_eq!(fold("Ştiri ţară ÎNVĂŢĂMÂNT"), "stiri tara invatamant");
        assert_eq!(fold("Țepeș, Bălcescu; café!"), "tepes balcescu cafe");
        assert_eq!(normalize("a-b"), "a b");
    }

    #[test]
    fn tokens_drop_stopwords_numbers_and_short_words() {
        assert_eq!(tokens("Guvernul a adoptat bugetul pe 2027 astăzi"), vec!["guvernul", "adoptat", "bugetul"]);
        assert!(stems("Exploziile din Serbia").contains("exploz"));
    }

    #[test]
    fn canonical_urls_drop_www_query_fragment_and_trailing_slash() {
        assert_eq!(canonical("http://www.Digi24.ro/stiri/a-1/?utm_source=x#top"), "https://digi24.ro/stiri/a-1");
        assert_eq!(canonical("https://hotnews.ro/"), "https://hotnews.ro");
    }

    #[test]
    fn slugs_and_titles_from_urls() {
        assert_eq!(slug("https://observatornews.ro/extern/abc-def-675385.html"), "abc-def-675385");
        assert_eq!(
            title_from_slug("https://www.digi24.ro/stiri/ministerul-sanatatii-a-declarat-epidemie-29524"),
            "Ministerul sanatatii a declarat epidemie"
        );
        assert_eq!(title_from_slug("https://x.ro/bugetul-pe-2023"), "Bugetul pe 2023");
    }

    #[test]
    fn plain_text_strips_tags_and_decodes_entities() {
        assert_eq!(plain_text("<p>Rom&acirc;nia &amp; <b>lumea</b></p>"), "România & lumea");
        assert_eq!(plain_text("&amp;icirc;n"), "în");
    }
}
