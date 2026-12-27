//! "Citate": `„…”`, `“…”`, `"…"` and `«…»` quotes of the open article, without air quotes (under 20
//! characters) or duplicates, with a speaker when the sentence names one clearly. No network.

use std::collections::HashSet;

use serde::Serialize;

use crate::author::normalize_author;
use crate::briefing::clean_headline;
use crate::citation::{date_text, escape_markdown};
use crate::model::{Article, Block};
use crate::text::{collapse_whitespace, normalize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quote {
    /// The quoted words, without the quotation marks.
    pub text: String,
    /// Best-effort speaker from the surrounding sentence ("a declarat Ilie Bolojan").
    pub speaker: Option<String>,
}

/// Shorter quoted text is an air quote or a name ("„Mama”", "„bugetul”").
const MINIMUM_LENGTH: usize = 20;

/// Verbs that attribute a quote ("…”, a declarat X" / "X a declarat: „…”"), longest first.
const VERBS: &[&str] = &[
    "a declarat pentru", "a mai precizat", "a mai declarat", "a mai adăugat", "a menționat", "a avertizat", "a subliniat", "a completat",
    "a comentat", "a precizat", "a explicat", "a declarat", "a transmis", "a insistat", "a răspuns", "a susținut", "a mai spus", "subliniază",
    "precizează", "a anunțat", "a punctat", "a afirmat", "a adăugat", "a arătat", "a scris", "declară", "explică", "a spus", "afirmă", "adaugă",
    "spune",
];

fn closers(open: char) -> &'static [char] {
    match open {
        '„' => &['”', '“', '"'],
        '“' => &['”'],
        '«' => &['»'],
        '"' => &['"'],
        _ => &[],
    }
}

pub fn extract(blocks: &[Block]) -> Vec<Quote> {
    let mut seen = HashSet::new();
    let mut quotes = Vec::new();
    for block in blocks {
        let found = match block {
            Block::Paragraph { text } | Block::ListItem { text } => from_text(text),
            Block::Quote { text } => {
                // A blockquote is a quote as a whole when it has no marks of its own.
                let inner = from_text(text);
                let whole = collapse_whitespace(text);
                let whole = whole.trim_matches(|c: char| "„”“\"«»".contains(c) || c.is_whitespace());
                let length = whole.chars().count();
                if inner.is_empty() && (MINIMUM_LENGTH..=1200).contains(&length) {
                    vec![Quote { text: whole.to_string(), speaker: None }]
                } else {
                    inner
                }
            }
            Block::Callout { lines, .. } => lines.iter().flat_map(|l| from_text(l)).collect(),
            _ => Vec::new(),
        };
        quotes.extend(found.into_iter().filter(|q| seen.insert(crate::revisions::key(&q.text))));
    }
    quotes
}

/// Quotes inside one paragraph, with speaker hints.
pub fn from_text(raw: &str) -> Vec<Quote> {
    let chars: Vec<char> = collapse_whitespace(raw).chars().collect();
    let mut quotes = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let open = chars[i];
        let accepted = closers(open);
        if accepted.is_empty() || (open == '"' && !opens(&chars, i)) {
            i += 1;
            continue;
        }
        // Find the matching closing mark, skipping nested «…» inside „…”.
        let mut nested: Option<char> = None;
        let mut end = None;
        for (cursor, &c) in chars.iter().enumerate().skip(i + 1) {
            if let Some(inner) = nested {
                if closers(inner).contains(&c) {
                    nested = None;
                }
            } else if accepted.contains(&c) && (c != '"' || !chars[cursor - 1].is_whitespace()) {
                end = Some(cursor);
                break;
            } else if c == '«' {
                nested = Some(c);
            }
        }
        let Some(end) = end else {
            i += 1;
            continue;
        };
        let inner: String = chars[i + 1..end].iter().collect();
        let inner = inner.trim();
        if inner.chars().count() >= MINIMUM_LENGTH && inner.contains(' ') {
            let before: String = chars[..i].iter().collect();
            let after: String = chars[end + 1..].iter().collect();
            quotes.push(Quote { text: inner.to_string(), speaker: speaker(&before, &after) });
        }
        i = end + 1;
    }
    quotes
}

/// A straight `"` opens only at a word start (after space / start / opening punctuation).
fn opens(chars: &[char], i: usize) -> bool {
    chars.get(i + 1).is_some_and(|c| !c.is_whitespace()) && (i == 0 || chars[i - 1].is_whitespace() || "([:—–-".contains(chars[i - 1]))
}

// ---------- Speaker hints ----------

/// `folded.find(needle)` on the lower-cased text, as a byte range of the original.
fn position(text: &str, needle: &str, last: bool) -> Option<(usize, usize)> {
    // Lower-casing Romanian text keeps every letter's length, so byte positions agree.
    let folded = text.to_lowercase();
    if folded.len() != text.len() {
        return None;
    }
    let at = if last { folded.rfind(needle) } else { folded.find(needle) }?;
    Some((at, at + needle.len()))
}

/// "…”, a declarat ministrul Finanțelor, Alexandru Nazare." / "Ilie Bolojan a declarat: „…”" /
/// "Potrivit lui Ion Pop, „…”" / "Ion Pop: „…”".
fn speaker(before: &str, after: &str) -> Option<String> {
    let after: String = after.chars().take_while(|c| !".!?„“".contains(*c)).take(160).collect();
    // After the quote: ", a declarat X".
    for verb in VERBS {
        let Some((start, end)) = position(&after, verb, false) else { continue };
        if after[..start].trim_matches(|c| " ,–—-".contains(c)).chars().count() > 3 {
            continue;
        }
        let mut tail = &after[end..];
        // "a declarat pentru Digi24 Ion Pop" → skip the outlet.
        if verb.ends_with("pentru") {
            tail = tail.trim_start().split_once(' ').map_or("", |t| t.1);
        }
        if let Some(name) = name_in_clause(tail) {
            return Some(name);
        }
    }
    // Before the quote: last sentence only.
    let clause = before.rsplit(['.', '!', '?', '”']).next().unwrap_or("").trim();
    if let Some((_, end)) = position(clause, "potrivit lui ", true).or_else(|| position(clause, "conform lui ", true)) {
        if let Some(name) = capitalized_run(&clause[end..], Pick::Leading) {
            return Some(name);
        }
    }
    // "Ion Pop a declarat: „…”" / "a declarat Ion Pop: „…”"
    for verb in VERBS {
        let spaced = format!(" {verb}");
        let at_start = || position(clause, verb, false).filter(|p| p.0 == 0);
        let Some((start, end)) = position(clause, &spaced, true).or_else(at_start) else { continue };
        if let Some(name) = capitalized_run(&clause[..start], Pick::Last).or_else(|| name_in_clause(&clause[end..])) {
            return Some(name);
        }
    }
    // "Ion Pop: „…”"
    let head = clause.strip_suffix(':')?;
    if head.split_whitespace().count() > 6 {
        return None;
    }
    capitalized_run(head, Pick::Last)
}

/// The speaker named in a clause after a verb: a comma part made only of capitalized words wins
/// ("ministrul Finanțelor, Alexandru Nazare" → "Alexandru Nazare"), else the first run of
/// capitalized words of the first part ("premierul Ilie Bolojan" → "Ilie Bolojan").
fn name_in_clause(clause: &str) -> Option<String> {
    let parts: Vec<&str> = clause.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    for part in parts.iter().take(3) {
        let words: Vec<&str> = part.split_whitespace().collect();
        if (2..=4).contains(&words.len()) && words.iter().all(|w| is_name_word(w)) {
            return Some(words.join(" "));
        }
    }
    capitalized_run(parts.first()?, Pick::First)
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    /// The run the text begins with.
    Leading,
    First,
    Last,
}

/// A run of 2–4 capitalized words (or one capitalized word of 4+ letters).
fn capitalized_run(text: &str, pick: Pick) -> Option<String> {
    let words: Vec<&str> = text.split([' ', ',', ':', ';', '(', ')']).filter(|w| !w.is_empty()).collect();
    if pick == Pick::Leading && !words.first().is_some_and(|w| is_name_word(w)) {
        return None;
    }
    let is_valid = |run: &&[&str]| match run {
        [one] => one.chars().count() >= 4 && !is_sentence_starter(one) && !is_common_noun(one),
        _ => (2..=4).contains(&run.len()),
    };
    let mut runs = words.split(|w| !is_name_word(w)).filter(|r| !r.is_empty());
    let mut run = match pick {
        Pick::Leading => runs.next().filter(is_valid),
        Pick::First => runs.find(is_valid),
        Pick::Last => runs.rfind(is_valid),
    }?;
    // "Premierul Ilie Bolojan" at a sentence start: the role is not part of the name.
    if run.len() >= 3 && (normalize(run[0]).ends_with("ul") || normalize(run[0]).ends_with("le")) {
        run = &run[1..];
    }
    Some(run.iter().map(|w| w.trim_matches(['.', ',', ';', ':'])).collect::<Vec<_>>().join(" "))
}

fn is_name_word(word: &str) -> bool {
    let core = word.trim_matches(|c| ".,;:!?\"'„”“«»()".contains(c));
    if core.chars().count() < 2 || !core.chars().next().is_some_and(char::is_uppercase) {
        return false;
    }
    // All-caps acronyms (PSD, ANAF) are organizations, not people, unless short initials.
    let letters: Vec<char> = core.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 3 && letters.iter().all(|c| c.is_uppercase()) {
        return false;
    }
    core.chars().all(|c| c.is_alphabetic() || "-.'".contains(c))
}

/// Capitalized function words that start sentences, never a speaker on their own.
fn is_sentence_starter(word: &str) -> bool {
    [
        "Este", "Acesta", "Aceasta", "Potrivit", "Conform", "Totodată", "Astfel", "Însă", "Insa", "Apoi", "Atunci", "Acum", "Pentru", "Dacă", "Daca",
        "După", "Dupa", "Sunt",
    ]
    .contains(&word)
}

/// A capitalized noun with a definite article ("Documentul", "Ministerul", "Președintele") is an
/// institution or a thing, never a person's name on its own.
fn is_common_noun(word: &str) -> bool {
    let folded = normalize(word);
    ["ul", "ului", "le", "lor"].iter().any(|e| folded.ends_with(e))
}

// ---------- Copying ----------

fn credit(a: &Article, author: Option<&str>) -> String {
    match author.and_then(normalize_author) {
        Some(name) => format!("{}, {name}", a.source.display_name()),
        None => a.source.display_name().to_string(),
    }
}

/// `„…” — Sursă, Autor (DD.MM.YYYY HH:mm) | URL` (what is unknown is left out).
pub fn citation(quote: &str, a: &Article, author: Option<&str>) -> String {
    let date = date_text(a).map(|d| format!(" ({d})")).unwrap_or_default();
    format!("„{quote}” — {}{date} | {}", credit(a, author), a.url)
}

/// Every quote as a Markdown document: heading, blockquotes with speakers, source line.
pub fn markdown(quotes: &[Quote], a: &Article, author: Option<&str>, title: Option<&str>) -> String {
    let headline = collapse_whitespace(&clean_headline(title.unwrap_or(&a.title)));
    let origin: Vec<String> = std::iter::once(escape_markdown(&credit(a, author))).chain(date_text(a)).collect();
    let mut out = format!("## Citate — {}\n\n_{}_ · <{}>\n", escape_markdown(&headline), origin.join(" · "), a.url);
    for quote in quotes {
        out += &format!("\n> „{}”\n", escape_markdown(&quote.text));
        if let Some(speaker) = &quote.speaker {
            out += &format!(">\n> — {}\n", escape_markdown(speaker));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaker_of(text: &str) -> Option<String> {
        let quotes = from_text(text);
        assert_eq!(quotes.len(), 1, "{text}: {quotes:?}");
        quotes[0].speaker.clone()
    }

    #[test]
    fn finds_every_kind_of_quotes_and_skips_air_quotes() {
        let text = "„Primul citat este destul de lung”, apoi «al doilea citat, la fel de lung» și \"al treilea citat este aici\", dar nu „bugetul” sau „Mama mia”.";
        let found: Vec<String> = from_text(text).into_iter().map(|q| q.text).collect();
        assert_eq!(found, ["Primul citat este destul de lung", "al doilea citat, la fel de lung", "al treilea citat este aici"]);
        let nested = from_text("„Am auzit «ceva» interesant despre „buget” aici”");
        assert_eq!(nested.len(), 1);
    }

    #[test]
    fn names_the_speaker() {
        for (text, name) in [
            ("„Vom aloca bani pentru spitale”, a declarat ministrul Finanțelor, Alexandru Nazare.", "Alexandru Nazare"),
            ("„Vom aloca bani pentru spitale”, a declarat premierul Ilie Bolojan la Guvern.", "Ilie Bolojan"),
            ("Premierul Ilie Bolojan a declarat: „Vom aloca bani pentru spitale”.", "Ilie Bolojan"),
            ("Potrivit lui Ion Pop, „vom aloca bani pentru spitale”.", "Ion Pop"),
            ("Ion Pop: „Vom aloca bani pentru spitale”", "Ion Pop"),
        ] {
            assert_eq!(speaker_of(text).as_deref(), Some(name), "{text}");
        }
        assert_eq!(speaker_of("Documentul spune: „Vom aloca bani pentru spitale”."), None);
        assert_eq!(speaker_of("„Vom aloca bani pentru spitale”, se arată în raport."), None);
    }

    #[test]
    fn a_blockquote_is_a_quote_and_repeats_are_dropped() {
        let text = "O frază citată în întregime, fără ghilimele";
        let blocks = [
            Block::Quote { text: text.into() },
            Block::Paragraph { text: format!("„{text}”, a spus el.") },
            Block::Heading { text: "„Un titlu care citează pe cineva important”".into() },
        ];
        assert_eq!(extract(&blocks), [Quote { text: text.into(), speaker: None }]);
    }
}
