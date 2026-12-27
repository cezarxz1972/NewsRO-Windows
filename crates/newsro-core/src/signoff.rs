//! The journalist named inside a story when its byline is only the desk.
//!
//! Wording seen on live Știrile ProTV pages (December 2026): "Rareș Năstase, corespondent Știrile
//! PROTV: …", "un reportaj de Cosmin Savu", "un reportaj semnat de Paula Herlo". Interviews print
//! "Corespondent ProTV: „…”" and "Reporter: Și ea când se întorcea?" before each question; those
//! name nobody.

use std::sync::LazyLock;

use regex::Regex;

use crate::author::{is_desk, normalize_author};
use crate::text::normalize;

/// Two or three capitalised words ("Paula Herlo", "Ana-Maria Pop").
const NAME: &str = r"\p{Lu}\p{Ll}+(?:-\p{Lu}\p{Ll}+)?(?:[ ]\p{Lu}\p{Ll}+(?:-\p{Lu}\p{Ll}+)?){1,2}";
const OUTLET: &str = r"(?:\s+(?:al\s+)?(?:Știrile|Știrilor|Stirile))?(?:\s+[Pp][Rr][Oo]\s?TV)?";

/// Words that make a capitalised pair an organisation, not a person.
const ORGANISATIONS: &[&str] = &[
    "press", "news", "agency", "times", "post", "media", "television", "journal", "stirile", "pro", "agerpres", "romania", "echipa",
    "institutul", "ministerul", "politia", "universitatea", "domnule", "doamna", "domnul", "buna",
];

/// Each pattern, and whether the name must end the phrase (punctuation or the end of the line).
static PATTERNS: LazyLock<Vec<(Regex, bool)>> = LazyLock::new(|| {
    [
        (format!(r"({NAME}),\s+(?:corespondent|corespondentă|corespondenta|reporter){OUTLET}\b"), false),
        (format!(r"(?:Corespondent|Corespondentă|Corespondenta|Reporter|Reporteri){OUTLET}\s*:\s*({NAME})"), true),
        (format!(r"(?:[Rr]eportaj|[Mm]aterial)(?:ul)?(?:\s+(?:realizat|semnat|făcut|video))*\s+de\s+({NAME})\b"), false),
        (format!(r"(?m)^\s*[Dd]e\s+({NAME})\s*$"), false),
        (format!(r"({NAME}),\s+(?:prezentator|prezentatoare|prezentatorul|prezentatoarea|moderator|moderatoarea){OUTLET}\b"), false),
        (format!(r"(?:Prezentator|Prezentatoare|Prezentatori|Moderator){OUTLET}\s*:\s*({NAME})"), true),
        (format!(r"(?:[Pp]rezentator(?:ul)?|[Pp]rezentatoare|[Pp]rezentatoarea|[Cc]olegul nostru|[Cc]olega noastră),?\s+({NAME})\b"), false),
        (format!(r"[Pp]rezentat(?:ă)?\s+de\s+({NAME})\b"), false),
    ]
    .into_iter()
    .map(|(pattern, ends)| (Regex::new(&pattern).unwrap(), ends))
    .collect()
});

fn ends_phrase(rest: &str) -> bool {
    match rest.trim_start_matches([' ', '\t']).chars().next() {
        None => true,
        Some(c) => "\n.,;|()„”\"–—-".contains(c),
    }
}

/// The first journalist named in `text` (plain text, one paragraph per line).
pub fn journalist(text: &str) -> Option<String> {
    for (pattern, must_end) in PATTERNS.iter() {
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
