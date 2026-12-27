//! The last line of many Digi24 stories until 2020, the only place where those of its local desks
//! name anyone: "Reporter: Anca Deac / Operator: Constantin Gheorghiță / Editor web: Adrian Laboș"
//! (checked Dec 2026 on some 200 pages of 2012–2019: one in twelve had it).
//!
//! Interviews put "Reporter:" before each question ("Reporter: Unde ai lucrat?"), so the line counts
//! only when it holds nothing but such words and people's names.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{Html, Node, Selector};

use crate::author::{is_initials, normalize_author};
use crate::text::{collapse_whitespace, normalize};

const WRITERS: &[&str] = &["reporter", "reporteri", "redactor", "redactori", "corespondent", "corespondenta", "corespondenti", "autor", "autori", "realizator"];
const EDITORS: &[&str] = &["editor web", "editor online", "editor"];
/// "Ion Pop", "Ana-Maria Pop", "I.P.".
const PERSON: &str = r"(?:\p{Lu}[\p{L}’'-]+(?: \p{Lu}[\p{L}’'.-]*){1,3}|(?:\p{Lu}\. ?){2,3})";

/// Who did what ("reporter", "Anca Deac"), when the line says nothing else.
pub fn staff(line: &str) -> Option<Vec<(String, String)>> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        let roles = [
            "[Ee]ditor(?: (?:web|online|video|imagine))?", "[Rr]eporteri?", "[Rr]edactori?", "[Cc]orespondent(?:ă|a|ți|ţi|i)?", "[Aa]utori?", "[Rr]ealizator",
            "[Oo]peratori?", "[Cc]ameraman", "[Ii]magine", "[Mm]ontaj", "[Pp]roducător", "[Ff]oto", "[Vv]ideo",
        ];
        Regex::new(&format!(r"(?:^|[\s/|,;•–-])({})\s*:", roles.join("|"))).unwrap()
    });
    static PEOPLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^{PERSON}(?: ?(?:,|/|&|și|şi|si) ?{PERSON})*$")).unwrap());
    if !line.contains(':') || line.chars().count() > 240 {
        return None;
    }
    let labels: Vec<_> = LABEL.captures_iter(line).filter_map(|m| Some((m.get(0)?, m.get(1)?.as_str()))).collect();
    labels.first().filter(|(whole, _)| whole.start() == 0)?;
    let ends = labels.iter().skip(1).map(|(whole, _)| whole.start()).chain([line.len()]);
    labels
        .iter()
        .zip(ends)
        .map(|((whole, role), end)| {
            let names = line[whole.end()..end].trim_matches(|c: char| c.is_whitespace() || "/|,;•–-".contains(c));
            let names = names.strip_suffix('.').filter(|rest| rest.contains(' ')).unwrap_or(names);
            PEOPLE.is_match(names).then(|| (normalize(role), names.to_string()))
        })
        .collect()
}

/// The same for a paragraph, line by line. A short line of its own names the crew's van ("Car Digi
/// Sport Oradea").
pub fn staff_of(lines: &[impl AsRef<str>]) -> Option<Vec<(String, String)>> {
    let is_crew = |line: &str| !line.contains(':') && line.chars().count() <= 40;
    let lines = lines.iter().map(AsRef::as_ref).enumerate().filter(|(i, line)| *i == 0 || !is_crew(line));
    staff(&lines.map(|(_, line)| line).collect::<Vec<_>>().join(" / "))
}

/// The reporters such lines name; without one, whoever put the story on the site.
pub fn byline(doc: &Html) -> Option<String> {
    static PARAGRAPH: LazyLock<Selector> = LazyLock::new(|| Selector::parse("p").unwrap());
    let lines = |paragraph: scraper::ElementRef| {
        let mut lines = vec![String::new()];
        for node in paragraph.descendants() {
            match node.value() {
                Node::Text(text) => lines.last_mut().unwrap().push_str(text),
                Node::Element(e) if e.name() == "br" => lines.push(String::new()),
                _ => {}
            }
        }
        lines.iter().map(|l| collapse_whitespace(l)).collect::<Vec<_>>()
    };
    let found: Vec<(String, String)> = doc.select(&PARAGRAPH).filter_map(|p| staff_of(&lines(p))).flatten().collect();
    [WRITERS, EDITORS].iter().find_map(|roles| {
        let mut own: Vec<&str> = Vec::new();
        // "Editor : G.M." links to the full name, which the other layers read.
        for (_, names) in found.iter().filter(|(role, names)| roles.contains(&role.as_str()) && !is_initials(names)) {
            if !own.contains(&names.as_str()) {
                own.push(names);
            }
        }
        if own.is_empty() { None } else { normalize_author(&own.join(", ")) }
    })
}
