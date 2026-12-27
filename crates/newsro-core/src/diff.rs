//! What a newsroom changed in a published text: paragraphs are aligned first, then the ones that
//! were rewritten are compared word by word. Spacing, quotes, punctuation, case and diacritics
//! never count as a change.

use serde::Serialize;

use crate::revisions::key;
use crate::text::{collapse_whitespace, counted};

/// Longer edit scripts fall back to "all removed, all added", so the cost stays bounded (16 MB at
/// the very most, for a moment).
const MAX_DISTANCE: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Unchanged,
    Removed,
    Added,
    /// A paragraph present in both versions, with some words changed.
    Modified,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Segment {
    pub kind: Kind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Paragraph {
    pub kind: Kind,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub added_paragraphs: usize,
    pub removed_paragraphs: usize,
    pub modified_paragraphs: usize,
    pub changed_words: usize,
}

impl Stats {
    pub fn has_changes(&self) -> bool {
        self.added_paragraphs + self.removed_paragraphs + self.modified_paragraphs > 0
    }

    /// "+2 paragrafe · −1 paragraf · 14 cuvinte modificate".
    pub fn summary(&self) -> String {
        if !self.has_changes() {
            return "Fără modificări în text".into();
        }
        let mut parts = Vec::new();
        if self.added_paragraphs > 0 {
            parts.push(format!("+{}", counted(self.added_paragraphs, "paragraf", "paragrafe")));
        }
        if self.removed_paragraphs > 0 {
            parts.push(format!("−{}", counted(self.removed_paragraphs, "paragraf", "paragrafe")));
        }
        if self.modified_paragraphs > 0 {
            parts.push(counted(self.modified_paragraphs, "paragraf modificat", "paragrafe modificate"));
        }
        if self.changed_words > 0 {
            parts.push(counted(self.changed_words, "cuvânt modificat", "cuvinte modificate"));
        }
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diff {
    pub paragraphs: Vec<Paragraph>,
    pub stats: Stats,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Edit {
    Equal(usize),
    Delete(usize),
    Insert(usize),
}

/// Myers' shortest edit script. `Equal` and `Insert` carry the index in `b`, `Delete` the one in `a`.
fn script(a: &[String], b: &[String]) -> Option<Vec<Edit>> {
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (am, bm) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let mut out: Vec<Edit> = (0..prefix).map(Edit::Equal).collect();
    out.extend(middle(am, bm)?.into_iter().map(|e| match e {
        Edit::Equal(j) => Edit::Equal(j + prefix),
        Edit::Delete(i) => Edit::Delete(i + prefix),
        Edit::Insert(j) => Edit::Insert(j + prefix),
    }));
    out.extend((b.len() - suffix..b.len()).map(Edit::Equal));
    Some(out)
}

fn middle(a: &[String], b: &[String]) -> Option<Vec<Edit>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 {
        return Some((0..b.len()).map(Edit::Insert).collect());
    }
    if m == 0 {
        return Some((0..a.len()).map(Edit::Delete).collect());
    }
    let max = (a.len() + b.len()).min(MAX_DISTANCE) as isize;
    let at = |k: isize| (k + max + 1) as usize;
    let down = |v: &[isize], d: isize, k: isize| k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]);
    let mut v = vec![0isize; (2 * max + 3) as usize];
    let mut trace: Vec<Vec<i32>> = Vec::new();
    // Only the part of the frontier in use is kept for every step.
    let mut found = false;
    'outer: for d in 0..=max {
        trace.push(v[at(-d - 1)..=at(d + 1)].iter().map(|x| *x as i32).collect());
        for k in (-d..=d).step_by(2) {
            let mut x = if down(&v, d, k) { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                found = true;
                break 'outer;
            }
        }
    }
    if !found {
        return None;
    }
    let mut edits = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, frontier) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let get = |k: isize| frontier[(k + d + 1) as usize] as isize;
        let k = x - y;
        let from = if k == -d || (k != d && get(k - 1) < get(k + 1)) { k + 1 } else { k - 1 };
        let (px, py) = if d == 0 { (0, 0) } else { (get(from), get(from) - from) };
        while x > px && y > py {
            x -= 1;
            y -= 1;
            edits.push(Edit::Equal(y as usize));
        }
        if d > 0 {
            edits.push(if x == px { Edit::Insert(py as usize) } else { Edit::Delete(px as usize) });
        }
        (x, y) = (px, py);
    }
    edits.reverse();
    Some(edits)
}

/// Letters and digits only, or the text itself when it has none.
fn text_key(text: &str) -> String {
    let k = key(text);
    if k.is_empty() { text.to_string() } else { k }
}

/// Words and the spaces between them, in order.
fn tokens(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for c in text.chars() {
        let space = c.is_whitespace();
        match out.last_mut() {
            Some((t, s)) if *s == space => t.push(c),
            _ => out.push((c.to_string(), space)),
        }
    }
    out.into_iter().map(|(t, space)| if space { (t, " ".into()) } else { let k = text_key(&t); (t, k) }).collect()
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Word by word; the unchanged words have the new version's spelling.
pub fn words(old: &str, new: &str) -> Vec<Segment> {
    let (a, b) = (tokens(old), tokens(new));
    let keys = |t: &[(String, String)]| t.iter().map(|t| t.1.clone()).collect::<Vec<_>>();
    let Some(script) = script(&keys(&a), &keys(&b)) else {
        return vec![Segment { kind: Kind::Removed, text: old.into() }, Segment { kind: Kind::Added, text: new.into() }];
    };
    let mut out: Vec<Segment> = Vec::new();
    for edit in script {
        let (kind, text) = match edit {
            Edit::Equal(j) => (Kind::Unchanged, &b[j].0),
            Edit::Delete(i) => (Kind::Removed, &a[i].0),
            Edit::Insert(j) => (Kind::Added, &b[j].0),
        };
        match out.last_mut() {
            Some(s) if s.kind == kind => s.text.push_str(text),
            _ => out.push(Segment { kind, text: text.clone() }),
        }
    }
    out
}

fn paragraphs(text: &str) -> Vec<String> {
    text.lines().map(collapse_whitespace).filter(|p| !p.is_empty()).collect()
}

/// Two versions of a text, one paragraph per line.
pub fn texts(old: &str, new: &str) -> Diff {
    let (a, b) = (paragraphs(old), paragraphs(new));
    let keys = |list: &[String]| list.iter().map(|p| text_key(p)).collect::<Vec<_>>();
    let script = script(&keys(&a), &keys(&b)).unwrap_or_else(|| (0..a.len()).map(Edit::Delete).chain((0..b.len()).map(Edit::Insert)).collect());
    let mut diff = Diff { paragraphs: Vec::new(), stats: Stats::default() };
    let (mut removed, mut added): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    for edit in script {
        match edit {
            Edit::Delete(i) => removed.push(&a[i]),
            Edit::Insert(j) => added.push(&b[j]),
            Edit::Equal(j) => {
                flush(&mut diff, &mut removed, &mut added);
                diff.paragraphs.push(Paragraph { kind: Kind::Unchanged, segments: vec![Segment { kind: Kind::Unchanged, text: b[j].clone() }] });
            }
        }
    }
    flush(&mut diff, &mut removed, &mut added);
    diff
}

/// Removed and added paragraphs at the same place are the two versions of one paragraph, as long
/// as they share a word.
fn flush(diff: &mut Diff, removed: &mut Vec<&str>, added: &mut Vec<&str>) {
    let pairs = removed.len().min(added.len());
    let whole = |diff: &mut Diff, kind: Kind, text: &str| {
        diff.paragraphs.push(Paragraph { kind, segments: vec![Segment { kind, text: text.into() }] });
        diff.stats.changed_words += word_count(text);
        if kind == Kind::Added { diff.stats.added_paragraphs += 1 } else { diff.stats.removed_paragraphs += 1 }
    };
    for (old, new) in removed.iter().zip(added.iter()) {
        let segments = words(old, new);
        if segments.iter().any(|s| s.kind == Kind::Unchanged && word_count(&s.text) > 0) {
            diff.stats.modified_paragraphs += 1;
            diff.stats.changed_words += segments.iter().filter(|s| s.kind != Kind::Unchanged).map(|s| word_count(&s.text)).sum::<usize>();
            diff.paragraphs.push(Paragraph { kind: Kind::Modified, segments });
        } else {
            whole(diff, Kind::Removed, old);
            whole(diff, Kind::Added, new);
        }
    }
    for old in &removed[pairs..] {
        whole(diff, Kind::Removed, old);
    }
    for new in &added[pairs..] {
        whole(diff, Kind::Added, new);
    }
    removed.clear();
    added.clear();
}

/// A real edit by the newsroom, not a counter, an ad label or a changed "citește și" link.
pub fn is_meaningful(old: &str, new: &str) -> bool {
    let (a, b) = (key(old), key(new));
    if a.is_empty() || b.is_empty() || a == b {
        return false;
    }
    let s = texts(old, new).stats;
    s.has_changes() && (s.changed_words >= 3 || (s.added_paragraphs + s.removed_paragraphs > 0 && s.changed_words >= 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rebuilt(segments: &[Segment], without: Kind) -> String {
        segments.iter().filter(|s| s.kind != without).map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn one_changed_word_is_one_removed_and_one_added() {
        let s = words("Explozie cu 3 răniți la Brașov", "Explozie cu 7 răniți, la Brașov");
        let kinds: Vec<(Kind, &str)> = s.iter().map(|s| (s.kind, s.text.as_str())).collect();
        assert_eq!(kinds, [(Kind::Unchanged, "Explozie cu "), (Kind::Removed, "3"), (Kind::Added, "7"), (Kind::Unchanged, " răniți, la Brașov")]);
    }

    #[test]
    fn paragraphs_are_aligned_and_counted() {
        let old = "Primul paragraf rămâne.\nPremierul a spus că demisionează mâine.\nAcest text dispare cu totul.";
        let new = "Primul   paragraf rămâne!\nPremierul a spus că demisionează astăzi.\nUltimul.\nÎncă ceva nou aici.";
        let d = texts(old, new);
        assert_eq!(d.paragraphs.iter().map(|p| p.kind).collect::<Vec<_>>(), [Kind::Unchanged, Kind::Modified, Kind::Removed, Kind::Added, Kind::Added]);
        assert_eq!(d.stats, Stats { added_paragraphs: 2, removed_paragraphs: 1, modified_paragraphs: 1, changed_words: 2 + 5 + 1 + 4 });
        assert_eq!(d.stats.summary(), "+2 paragrafe · −1 paragraf · 1 paragraf modificat · 12 cuvinte modificate");
        assert_eq!(texts(old, old).stats.summary(), "Fără modificări în text");
    }

    #[test]
    fn the_script_always_rebuilds_both_versions() {
        // A small deterministic generator: many random pairs of short word lists.
        let mut seed = 7u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % n
        };
        for _ in 0..500 {
            let mut text = || (0..next(12)).map(|_| ["a", "b", "c", "d"][next(4) as usize]).collect::<Vec<_>>().join(" ");
            let (old, new) = (text(), text());
            let s = words(&old, &new);
            assert_eq!(rebuilt(&s, Kind::Added), old, "{old} → {new}");
            assert_eq!(rebuilt(&s, Kind::Removed), new, "{old} → {new}");
        }
    }

    #[test]
    fn noise_is_not_an_edit() {
        assert!(!is_meaningful("Un text  scurt.", "Un text scurt"));
        assert!(!is_meaningful("Citit de 100 ori, un text lung", "Citit de 101 ori, un text lung"));
        assert!(!is_meaningful("", "ceva nou aici acum"));
        assert!(is_meaningful("Un text scurt.", "Un text scurt.\nCu încă o frază."));
    }
}
