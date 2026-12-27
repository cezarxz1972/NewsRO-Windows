//! Byline normalization: "Scris de: Ion Popescu | 12.12.2026" → "Ion Popescu".

use std::sync::LazyLock;

use regex::Regex;

use crate::text::{collapse_whitespace, normalize, plain_text};

const PREFIXES: &[&str] = &[
    "articol scris de", "scris de", "articol de", "autor articol", "autor:", "autori:", "autorul:", "autor", "redactor online", "redactor:", "redactor",
    "editor online", "editor:", "editor", "de către", "de catre", "reporteri:", "reporter", "corespondentă", "corespondenta", "corespondent",
    "realizator:", "realizat de", "semnat de", "by", "de", "text și foto", "text si foto", "text:", "text de", "foto:", "sursa:",
];

const TRIM: &[char] = &[' ', ':', '-', '–', '—', '|', ',', '\t', '\n'];
const EDGE: &[char] = &[' ', ',', '.', ';', ':', '-', '–', '—', '\t', '\n'];
/// What stands where a name would on pages without one (Digi24 until 2020: "Data publicării: 26.05.2014 23:48").
const DATE_LABELS: &[&str] = &["data publicarii", "data actualizarii", "data articolului", "ultima actualizare", "publicat", "actualizat"];
/// What follows a name: "publicat la 12:00", "Data actualizării: …", or a date alone.
static TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)\s(?:publicat\b|actualizat\b|data (?:public|actualiz)[aă]rii).*$|[,\s]+\d{1,2}[./ ]\S+[./ ]\d{4}.*$").unwrap());

pub fn normalize_author(raw: &str) -> Option<String> {
    let mut name = plain_text(raw);
    if name.is_empty() {
        return None;
    }
    loop {
        let lower = name.to_lowercase();
        let mut changed = false;
        for prefix in PREFIXES {
            if !lower.starts_with(prefix) {
                continue;
            }
            // Byte offsets of a lowercased string may differ from the original; strip by chars.
            let count = prefix.chars().count();
            let rest: String = name.chars().skip(count).collect();
            let next = rest.chars().next();
            if !(prefix.ends_with(':') || next == Some(' ') || next == Some(':')) {
                continue;
            }
            name = rest.trim_matches(TRIM).to_string();
            changed = true;
            break;
        }
        if !changed {
            break;
        }
    }
    if let Some(cut) = name.find(['|', '•']) {
        name.truncate(cut);
    }
    if let Some(tail) = TAIL.find(&name) {
        name.truncate(tail.start());
    }
    let name = collapse_whitespace(name.trim_matches(EDGE));
    let len = name.chars().count();
    if !(2..=80).contains(&len) {
        return None;
    }
    let lower = name.to_lowercase();
    if PREFIXES.iter().any(|p| p.replace(':', "") == lower) {
        return None;
    }
    if lower.contains("http") || lower.contains("www.") || lower.contains('@') {
        return None;
    }
    if name.split(' ').count() > 8 {
        return None;
    }
    let folded = normalize(&name);
    let is_label = |label: &&str| folded.strip_prefix(*label).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric));
    if name.chars().filter(char::is_ascii_digit).count() >= 6 || DATE_LABELS.iter().any(is_label) {
        return None;
    }
    // An id of the page's statistics: "c0d5469e40".
    if !name.contains(' ') && name.chars().any(|c| c.is_ascii_digit()) && !is_desk(&name) {
        return None;
    }
    if name.chars().all(|c| c.is_ascii_digit() || c.is_ascii_punctuation() || c.is_whitespace()) {
        return None;
    }
    Some(name)
}

const DESK: &[&str] = &[
    "redactia", "redactie", "agerpres", "digi24", "digi 24", "hotnews", "observator", "kanal d", "kanald", "stirile protv", "protv", "pro tv", "antena",
    "desk", "editorial", "staff", "admin", "news ro",
];
/// HotNews (and some WordPress themes) sign a wire story with the section it ran in.
const SECTIONS: &[&str] = &[
    "stiri", "stirile", "politic", "politica", "esential", "international", "externe", "extern", "intern", "actualitate", "economie", "economic", "sport",
    "social", "cultura", "sanatate", "educatie", "justitie", "opinii", "life", "monden", "tech", "stiinta", "administratie locala", "video", "live", "ultima ora",
    "diaspora", "top news", "coronavirus", "razboi in ucraina", "alegeri parlamentare 2016", "alegeri europarlamentare 2019",
];

/// "Esențial", "Politic": where a story ran, not who wrote it.
pub fn is_section(name: &str) -> bool {
    SECTIONS.contains(&collapse_whitespace(&normalize(name)).trim())
}

/// True for a newsroom byline ("Redacția", "Digi24.ro", an added site's own name) rather than a
/// named journalist.
pub fn is_desk(name: &str) -> bool {
    let folded = collapse_whitespace(&normalize(name));
    DESK.iter().any(|w| folded.contains(w)) || SECTIONS.contains(&folded.trim()) || crate::custom::is_own_name(folded.trim())
}

/// "M.I.", "A.C", "I. I.": initials only (link texts on Digi24 and Observator).
pub fn is_initials(name: &str) -> bool {
    let letters: Vec<char> = name.chars().filter(|c| c.is_alphabetic()).collect();
    !letters.is_empty() && letters.len() <= 4 && (name.contains('.') || letters.iter().all(|c| c.is_uppercase()))
}

/// Individual names of a byline: "Ion Popescu, Maria Ionescu", "Ion Pop și Ana Ene".
pub fn split_byline(byline: &str) -> Vec<String> {
    static AND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+(?:și|si|and|&)\s+").unwrap());
    let names: Vec<String> = AND.replace_all(byline, ",").split([',', ';', '/', '&']).filter_map(normalize_author).collect();
    if names.is_empty() { vec![byline.to_string()] } else { names }
}

/// First named journalist among the candidates, else the first desk byline. Initials come between.
pub fn best_author<'a, I>(candidates: I) -> Option<String>
where
    I: IntoIterator<Item = Option<&'a str>>,
{
    let names: Vec<String> = candidates.into_iter().flatten().filter_map(normalize_author).collect();
    let named = names.iter().find(|n| !is_desk(n) && !is_initials(n)).or_else(|| names.iter().find(|n| !is_desk(n)));
    named.cloned().or_else(|| names.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_printed_date_is_nobodys_name() {
        for label in ["Data publicării: 01.09.2020 16:52", "Data publicării", "Data actualizării: 27.05.2019 20:25", "Data actualizarii", "Publicat: 12.12.2026 10:00", "Ultima actualizare 5 mai 2014"] {
            assert_eq!(normalize_author(label), None, "{label}");
        }
        for signed in ["Ion Pop Data actualizării: 27.05.2019 20:25", "Ion Pop 12.12.2026", "Ion Pop, 5 decembrie 2023 14:20", "Ion Pop Publicat la 10:00"] {
            assert_eq!(normalize_author(signed).as_deref(), Some("Ion Pop"), "{signed}");
        }
        assert_eq!(normalize_author("Publicațiile Flacăra").as_deref(), Some("Publicațiile Flacăra"));
        assert_eq!(normalize_author("Redacția Digi24").as_deref(), Some("Redacția Digi24"));
    }

    #[test]
    fn strips_prefixes_dates_and_separators() {
        assert_eq!(normalize_author("Scris de: Ion Popescu | 12.12.2026").as_deref(), Some("Ion Popescu"));
        assert_eq!(normalize_author("de Maria Ionescu").as_deref(), Some("Maria Ionescu"));
        assert_eq!(normalize_author("Autor: Ana Pop • Publicat 10:00").as_deref(), Some("Ana Pop"));
        assert_eq!(normalize_author("<a href='/autor/x'>Iulia Pop</a>").as_deref(), Some("Iulia Pop"));
        assert_eq!(normalize_author("By John Smith").as_deref(), Some("John Smith"));
        assert_eq!(normalize_author("Redactor online: Andreea Preda").as_deref(), Some("Andreea Preda"));
        assert_eq!(normalize_author("Editor : Maria Isopescu").as_deref(), Some("Maria Isopescu"));
        assert_eq!(normalize_author("Corespondentă: Ana Ene").as_deref(), Some("Ana Ene"));
        assert_eq!(normalize_author("Reporter: Ion Pop | 12.12.2026").as_deref(), Some("Ion Pop"));
        assert_eq!(normalize_author("Andrei Ţărână publicat la 12:00").as_deref(), Some("Andrei Ţărână"));
    }

    #[test]
    fn rejects_urls_emails_numbers_and_bare_prefixes() {
        assert_eq!(normalize_author("https://www.facebook.com/digi24"), None);
        assert_eq!(normalize_author("redactie@digi24.ro"), None);
        assert_eq!(normalize_author("12.12.2026"), None);
        assert_eq!(normalize_author("Autor"), None);
        assert_eq!(normalize_author(""), None);
        assert_eq!(normalize_author("a b c d e f g h i j"), None);
        assert_eq!(normalize_author("717"), None);
        assert_eq!(normalize_author("c0d5469e40"), None);
        assert_eq!(normalize_author("Digi24").as_deref(), Some("Digi24"));
    }

    #[test]
    fn prefers_named_journalists_over_desks() {
        assert!(is_desk("Redacția Digi24"));
        assert!(is_desk("Ştirile ProTV"));
        assert!(is_desk("Esențial") && is_desk("Politic"));
        assert!(!is_desk("Iulia Pop") && !is_desk("Ana Politic"));
        assert_eq!(best_author([Some("Redacția"), None, Some("Iulia Pop")]).as_deref(), Some("Iulia Pop"));
        assert_eq!(best_author([Some("AGERPRES"), None]).as_deref(), Some("AGERPRES"));
        assert_eq!(best_author([None, Some("")]), None);
    }
}
