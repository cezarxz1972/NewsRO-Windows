//! `ArticleTextFinder`: find-in-article (`Ctrl+F` in the Reader). Substring search over every
//! readable text block of the open article — headline, lead, subheadings, paragraphs, quotes,
//! list items and captions — with matches mapped back onto the original Romanian text exactly.
//!
//! Default matching is case- and diacritic-insensitive (ă/â→a, î→i, ș/ş→s, ț/ţ→t, plus any other
//! accent), so `sedinta` finds `Ședința` and `ședința` finds `sedinta`. `exact` compares characters
//! as typed. Every folded unit remembers the character it came from, so a highlight never drifts,
//! even across decomposed diacritics (`s` + U+0326) or characters that fold to several letters
//! (`ß` → `ss`). One or two letters are searched like any other text.

use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

use crate::model::{Block, ExtractedArticle};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", content = "index", rename_all = "camelCase")]
pub enum SegmentId {
    Title,
    Lead,
    /// Index into `ExtractedArticle::blocks`.
    Block(usize),
    /// A cell of a table, a line of a box or a side of a post: the block and the place in its
    /// [`Block::text_parts`].
    Part(usize, usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: SegmentId,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub segment: SegmentId,
    /// Range in the segment's original text, in UTF-16 code units (what JavaScript uses).
    pub start: usize,
    pub len: usize,
}

/// Readable segments of an article in reading order: headline, lead (when shown), then each text
/// block; an image block contributes its caption.
pub fn segments(title: &str, lead: Option<&str>, blocks: &[Block]) -> Vec<Segment> {
    let mut out = vec![Segment { id: SegmentId::Title, text: title.to_string() }];
    if let Some(lead) = lead.filter(|l| !l.is_empty()) {
        out.push(Segment { id: SegmentId::Lead, text: lead.to_string() });
    }
    for (i, b) in blocks.iter().enumerate() {
        let has_parts = matches!(b, Block::Table { .. } | Block::Callout { .. } | Block::EmbedCard { .. });
        for (part, text) in b.text_parts().into_iter().enumerate().filter(|(_, t)| !t.is_empty()) {
            out.push(Segment { id: if has_parts { SegmentId::Part(i, part) } else { SegmentId::Block(i) }, text: text.to_string() });
        }
    }
    out
}

pub fn article_segments(article: &ExtractedArticle, lead: Option<&str>) -> Vec<Segment> {
    segments(&article.title, lead, &article.blocks)
}

fn is_combining(c: char) -> bool {
    ('\u{300}'..='\u{36F}').contains(&c)
}

/// Lowercased, diacritic-free form of one character (usually one letter; empty for a lone mark).
fn fold_char(c: char) -> String {
    match c {
        'ă' | 'â' | 'Ă' | 'Â' => return "a".into(),
        'î' | 'Î' => return "i".into(),
        'ș' | 'ş' | 'Ș' | 'Ş' => return "s".into(),
        'ț' | 'ţ' | 'Ț' | 'Ţ' => return "t".into(),
        'ß' => return "ss".into(),
        _ => {}
    }
    if c.is_ascii() {
        return c.to_ascii_lowercase().to_string();
    }
    if is_combining(c) {
        return String::new();
    }
    let lower: String = c.to_lowercase().collect();
    let stripped: String = lower.nfd().filter(|d| !is_combining(*d)).collect();
    if stripped.is_empty() {
        lower
    } else {
        stripped
    }
}

/// Folded units of `text` and, for each unit, the index of the original character.
fn units(text: &[char], exact: bool) -> (Vec<char>, Vec<usize>) {
    let mut units = Vec::with_capacity(text.len());
    let mut owners = Vec::with_capacity(text.len());
    for (i, &c) in text.iter().enumerate() {
        if exact {
            units.push(c);
            owners.push(i);
        } else {
            for u in fold_char(c).chars() {
                units.push(u);
                owners.push(i);
            }
        }
    }
    (units, owners)
}

fn find_in(needle: &[char], seg: &Segment, exact: bool) -> Vec<Match> {
    let chars: Vec<char> = seg.text.chars().collect();
    let (hay, owners) = units(&chars, exact);
    if hay.len() < needle.len() {
        return Vec::new();
    }
    let utf16_before: Vec<usize> = {
        let mut acc = 0;
        let mut v = Vec::with_capacity(chars.len() + 1);
        for c in &chars {
            v.push(acc);
            acc += c.len_utf16();
        }
        v.push(acc);
        v
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()] == *needle {
            let first = owners[i];
            let last = owners[i + needle.len() - 1];
            // A match must start and end on whole characters (not inside "ß" → "ss").
            let starts = i == 0 || owners[i - 1] != first;
            let ends = i + needle.len() == owners.len() || owners[i + needle.len()] != last;
            if starts && ends {
                let mut end = last + 1;
                // A trailing combining mark belongs to the highlighted letter.
                while end < chars.len() && is_combining(chars[end]) {
                    end += 1;
                }
                out.push(Match { segment: seg.id.clone(), start: utf16_before[first], len: utf16_before[end] - utf16_before[first] });
                i += needle.len();
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Every non-overlapping occurrence of `query`, in reading order. A query that is empty or only
/// whitespace matches nothing.
pub fn find(query: &str, segments: &[Segment], exact: bool) -> Vec<Match> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let q: Vec<char> = query.chars().collect();
    let (needle, _) = units(&q, exact);
    if needle.is_empty() {
        return Vec::new();
    }
    segments.iter().flat_map(|s| find_in(&needle, s, exact)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(text: &str) -> Vec<Segment> {
        vec![Segment { id: SegmentId::Block(0), text: text.into() }]
    }

    fn found(text: &str, m: &Match) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&units[m.start..m.start + m.len]).unwrap()
    }

    #[test]
    fn diacritic_insensitive_by_default_and_exact_on_demand() {
        let text = "Ședința a început. SEDINTA CCR, ședinţa de azi, sedinta.";
        let m = find("sedinta", &seg(text), false);
        assert_eq!(m.len(), 4);
        assert_eq!(found(text, &m[0]), "Ședința");
        assert_eq!(found(text, &m[2]), "ședinţa", "legacy cedilla");
        assert_eq!(find("Ședința", &seg(text), true).len(), 1);
        assert_eq!(find("ședința", &seg(text), true).len(), 0, "exact: case and comma-below ț matter");
        assert_eq!(find("sedinta", &seg(text), true).len(), 1, "exact: only the plain-ASCII lowercase spelling");
    }

    #[test]
    fn one_and_two_letter_queries_and_whitespace() {
        let text = "Înțeles în Iași";
        assert_eq!(find("i", &seg(text), false).len(), 4, "Î, î, I and the final i of Iași");
        let ss = find("ţ", &seg(text), false);
        assert_eq!(ss.len(), 1);
        assert_eq!(found(text, &ss[0]), "ț");
        assert!(find("   ", &seg(text), false).is_empty());
        assert!(find("", &seg(text), false).is_empty());
    }

    #[test]
    fn decomposed_diacritics_and_sharp_s_map_back_exactly() {
        // "ș" written as s + COMBINING COMMA BELOW (U+0326) and a leading emoji (2 UTF-16 units).
        let text = "😀 Sedin\u{21B}a, s\u{0326}tire, Straße";
        let m = find("stire", &seg(text), false);
        assert_eq!(m.len(), 1);
        assert_eq!(found(text, &m[0]), "s\u{0326}tire");
        let ss = find("strasse", &seg(text), false);
        assert_eq!(ss.len(), 1);
        assert_eq!(found(text, &ss[0]), "Straße");
        assert!(find("stras", &seg(text), false).is_empty(), "never splits ß in the middle");
        assert_eq!(find("sedinta", &seg(text), false).len(), 1);
    }

    #[test]
    fn segments_cover_headline_lead_subheadings_quotes_and_captions_in_order() {
        let blocks = vec![
            Block::Paragraph { text: "Premierul a spus guvern.".into() },
            Block::Heading { text: "Guvernul pleacă".into() },
            Block::Image { url: "u".into(), caption: Some("Foto: guvern".into()) },
            Block::Image { url: "u2".into(), caption: None },
            Block::Quote { text: "„Guvern” e cuvântul.".into() },
        ];
        let segs = segments("Guvern nou", Some("Rezumat guvern"), &blocks);
        assert_eq!(segs.len(), 6);
        let m = find("guvern", &segs, false);
        let order: Vec<SegmentId> = m.iter().map(|m| m.segment.clone()).collect();
        assert_eq!(
            order,
            [SegmentId::Title, SegmentId::Lead, SegmentId::Block(0), SegmentId::Block(1), SegmentId::Block(2), SegmentId::Block(4)],
            "reading order, counter 1/6 … 6/6"
        );
        // Non-overlapping occurrences.
        assert_eq!(find("aa", &seg("aaaa"), false).len(), 2);
    }
}
