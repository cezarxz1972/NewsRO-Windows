//! The journalist named inside a story when its byline is only the desk.
//!
//! Wording seen on live Știrile ProTV pages (December 2026): "Rareș Năstase, corespondent Știrile
//! PROTV: …", "un reportaj de Cosmin Savu", "un reportaj semnat de Paula Herlo". Interviews print
//! "Corespondent ProTV: „…”" and "Reporter: Și ea când se întorcea?" before each question; those
//! name nobody. Nor does a story about somebody make them its author: "proiectul prezentat de Impact
//! Developer", "Andreea Esca, prezentatoarea Știrilor PRO TV, a povestit…", "colegul nostru Ion Pop"
//! in what a politician says. Who presents a bulletin is read only from the bulletin's own headline.

use std::sync::LazyLock;

use regex::Regex;

use crate::author::{is_desk, normalize_author};
use crate::text::normalize;

/// Two or three capitalised words ("Paula Herlo", "Ana-Maria Pop").
const NAME: &str = r"\p{Lu}\p{Ll}+(?:-\p{Lu}\p{Ll}+)?(?:[ ]\p{Lu}\p{Ll}+(?:-\p{Lu}\p{Ll}+)?){1,2}";
const OUTLET: &str = r"(?:\s+(?:al\s+)?(?:Știrile|Știrilor|Stirile|Stirilor))?(?:\s+[Pp][Rr][Oo]\s?TV)?";
/// After "Ion Pop, reporter": the outlet, or the end of the credit. "Ion Pop, reporter Antena 1, a
/// fost agresat" is about them.
const THEIR_OUTLET: &str = r"(?:\s+(?:al\s+)?(?:Știrile|Știrilor|Stirile|Stirilor|[Pp][Rr][Oo]\s?TV)\b|\s*(?:[:–—]|$))";

/// Words that make a capitalised pair an organisation, not a person.
const ORGANISATIONS: &[&str] = &[
    "press", "news", "agency", "times", "post", "media", "television", "journal", "stirile", "pro", "agerpres", "romania", "echipa",
    "institutul", "editura", "ministerul", "politia", "universitatea", "guvernul", "primaria", "asociatia", "fundatia", "agentia", "compania",
    "numarul", "developer", "group", "holding", "company", "consulting", "foundation", "domnule", "doamna", "domnul", "buna",
];

/// Each pattern, and whether the name must end the phrase (punctuation or the end of the line).
type Pattern = (Regex, bool);

fn compiled(patterns: &[(String, bool)]) -> Vec<Pattern> {
    patterns.iter().map(|(pattern, ends)| (Regex::new(pattern).unwrap(), *ends)).collect()
}

static REPORTERS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    compiled(&[
        (format!(r"(?m)({NAME}),\s+(?:corespondent(?:ul|a|ă)?|reporter(?:ul|ița)?){THEIR_OUTLET}"), false),
        (format!(r"\b(?:Corespondent|Corespondentă|Corespondenta|Reporter|Reporteri){OUTLET}\s*:\s*({NAME})"), true),
        (format!(r"\b(?:[Rr]eportaj|[Mm]aterial)(?:ul)?(?:\s+(?:realizat|semnat|făcut|video))*\s+de\s+({NAME})\b"), false),
        (format!(r"(?m)^\s*[Dd]e\s+({NAME})\s*$"), false),
        // The last line of a Digi24 story before 2020: "Redactor: Ion Pop", "Editor web: Ion Pop".
        (format!(r"(?m)\b(?:Redactor|Redactare|Editor|Editare)(?:\s+(?:web|online))?\s*:\s*({NAME})\s*\.?\s*$"), false),
    ])
});

/// A bulletin's headline: "Știrile PRO TV de la ora 19, prezentate de Andreea Esca".
static PRESENTERS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    compiled(&[
        (format!(r"\b(?:Prezentator|Prezentatoare|Prezentatori|Moderator){OUTLET}\s*:\s*({NAME})"), true),
        (format!(r"(?i:știril|stiril|jurnal|emisiun|ediți|buletin|rubric)[^.\n]{{0,80}}\bprezentat(?:ă|e)?\s+de\s+({NAME})\b"), false),
    ])
});

fn ends_phrase(rest: &str) -> bool {
    /// "Reporter: Paula Herlo, imagine: Ion Pop"; "Reporter: Ion Pop, ce părere aveți?" asks them.
    static NEXT_CREDIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^,\s*[^:.,?!\n]{2,30}:").unwrap());
    let rest = rest.trim_start_matches([' ', '\t']);
    match rest.chars().next() {
        None => true,
        Some(',') => NEXT_CREDIT.is_match(rest) || rest[1..].trim().is_empty(),
        Some(c) => "\n.;|()„”\"–—-".contains(c),
    }
}

/// The first journalist named in `text` (plain text, one paragraph per line).
pub fn journalist(text: &str) -> Option<String> {
    first_named(&REPORTERS, text)
}

/// The reporter or, failing that, the presenter named by a clip's own headline and description.
pub fn of_bulletin(text: &str) -> Option<String> {
    journalist(text).or_else(|| first_named(&PRESENTERS, text))
}

fn first_named(patterns: &[Pattern], text: &str) -> Option<String> {
    for (pattern, must_end) in patterns {
        for m in pattern.captures_iter(text) {
            let found = m.get(1).unwrap();
            if *must_end && !ends_phrase(&text[found.end()..]) {
                continue;
            }
            let folded = normalize(found.as_str());
            if folded.split_whitespace().any(|w| ORGANISATIONS.contains(&w)) {
                continue;
            }
            if let Some(name) = normalize_author(found.as_str()).filter(|n| !is_desk(n)) {
                return Some(name);
            }
        }
    }
    None
}
