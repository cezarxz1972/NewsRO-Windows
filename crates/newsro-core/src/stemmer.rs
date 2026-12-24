//! Light, rule-based Romanian stemmer and the headline tokenizer built on it. Articles, plurals and
//! cases collapse to one stem ("guvern", "guvernul", "guvernului" → "guvern"), and so do the
//! participles and verbal nouns headlines alternate between ("aprobat", "aprobarea" → "aprob").

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::text::{normalize, STOPWORDS};

/// Acronyms are names: never shortened, whatever they end in.
pub const ACRONYMS: &[&str] = &[
    "bnr", "anaf", "ccr", "nato", "mae", "csm", "anm", "sua", "psd", "pnl", "usr", "aur", "udmr", "dna", "diicot", "sri", "sie",
    "mapn", "mai", "isu", "igsu", "dsu", "iccj", "cnair", "cfr", "tva", "pnrr", "fmi", "onu", "oms", "smurd", "cnas", "ins", "ansvsa",
    "cnsu", "cjue", "cedo", "bce", "bvb", "asf", "ase", "ubb", "umf", "ue", "raja", "pib", "fcsb", "ipj", "igpr", "ani", "spp",
    "sts", "aep", "bec", "cna", "anre", "anpc", "tarom", "metrorex", "csat",
];

/// Words whose forms the suffix rules cannot bring together, and currency spellings.
const IRREGULAR: &[(&str, &str)] = &[
    ("leu", "lei"), ("leul", "lei"), ("leului", "lei"), ("leii", "lei"), ("leilor", "lei"), ("ron", "lei"), ("lei", "lei"),
    ("eur", "euro"), ("euro", "euro"), ("euroi", "euro"), ("euroul", "euro"), ("usd", "dolar"), ("dolari", "dolar"), ("dolarul", "dolar"),
    ("romania", "romania"), ("romaniei", "romania"),
    ("copii", "copil"), ("copiii", "copil"), ("copiilor", "copil"), ("copil", "copil"), ("copilul", "copil"), ("copilului", "copil"),
    ("oameni", "om"), ("oamenii", "om"), ("oamenilor", "om"), ("omul", "om"), ("omului", "om"),
    ("mort", "mort"), ("morti", "mort"), ("mortii", "mort"), ("mortilor", "mort"), ("moarte", "mort"), ("moartea", "mort"), ("decedat", "mort"),
    ("decedati", "mort"), ("decese", "mort"), ("deces", "mort"), ("murit", "mort"), ("moare", "mort"), ("ucis", "ucis"), ("ucisi", "ucis"),
    ("ucisa", "ucis"), ("ucide", "ucis"), ("omorat", "ucis"), ("omorata", "ucis"), ("omorati", "ucis"),
    ("vot", "vot"), ("votat", "vot"), ("votata", "vot"), ("voteaza", "vot"), ("votul", "vot"), ("votului", "vot"), ("votare", "vot"),
    ("ales", "aleg"), ("alesi", "aleg"), ("alege", "aleg"), ("alegeri", "aleg"), ("alegerile", "aleg"), ("alegerilor", "aleg"),
    ("creste", "crest"), ("crestere", "crest"), ("cresterea", "crest"), ("crescut", "crest"), ("cresc", "crest"), ("cresteri", "crest"),
    ("scade", "scad"), ("scadere", "scad"), ("scaderea", "scad"), ("scazut", "scad"), ("scad", "scad"),
    ("ministri", "ministr"), ("ministru", "ministr"),
];

/// Nouns ending like a participle or a verbal noun; their last syllable stays.
const PROTECTED: &[&str] = &[
    "mandat", "soldat", "barbat", "candidat", "magistrat", "deputat", "avocat", "tratat", "certificat", "contractat", "privat",
    "militar", "dolar", "judiciar", "hectar", "familiar", "senat", "stat", "palat", "karat", "comisariat", "sindicat",
];

/// Inflectional endings, longest first, with the shortest stem each may leave.
const ENDINGS: &[(&str, usize)] = &[
    ("urilor", 4), ("iunilor", 4), ("iunile", 4), ("iunea", 4), ("iunii", 4), ("iului", 3), ("iilor", 3),
    ("urile", 4), ("iune", 4), ("iuni", 4), ("ului", 3), ("elui", 4), ("elor", 3), ("ilor", 3), ("iile", 3), ("uri", 4),
    ("iul", 3), ("iei", 3), ("ele", 3), ("ile", 3), ("ul", 3), ("ii", 3), ("ea", 3), ("ia", 3),
    ("ie", 3), ("ei", 3), ("iu", 3), ("a", 3), ("e", 3), ("i", 3), ("u", 3),
];

/// Verbal endings removed after the inflection ("aprob-at", "aprob-ar(e)", "lans-eaz(ă)").
const VERBAL: &[(&str, usize)] = &[("eaz", 4), ("at", 4), ("ar", 5), ("ion", 5)];

static KEEP: LazyLock<HashSet<u64>> = LazyLock::new(|| ACRONYMS.iter().map(|w| hash(w.as_bytes())).collect());
static PROTECTED_HASHES: LazyLock<HashSet<u64>> = LazyLock::new(|| PROTECTED.iter().map(|w| hash(w.as_bytes())).collect());
static IRREGULAR_BYTES: LazyLock<HashMap<u64, &'static [u8]>> =
    LazyLock::new(|| IRREGULAR.iter().map(|(w, s)| (hash(w.as_bytes()), s.as_bytes())).collect());

/// FNV-1a, stable across launches.
pub fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |v, b| (v ^ u64::from(*b)).wrapping_mul(0x100_0000_01B3))
}

/// Stem of one word, in any case and with or without diacritics.
pub fn stem(word: &str) -> String {
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    let is_acronym = (2..=4).contains(&letters.len()) && letters.iter().all(|c| c.is_uppercase());
    let mut bytes: Vec<u8> = normalize(word).into_bytes().into_iter().filter(|b| *b != b' ').collect();
    stem_bytes(&mut bytes, is_acronym);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Hash of a word's stem, as the tokenizer gives it.
pub fn stem_hash(word: &str) -> u64 {
    let mut bytes = normalize(word).into_bytes();
    stem_bytes(&mut bytes, false);
    hash(&bytes)
}

/// Stems normalized bytes in place.
fn stem_bytes(word: &mut Vec<u8>, is_acronym: bool) {
    if word.len() < 3 {
        return;
    }
    let key = hash(word);
    if let Some(form) = IRREGULAR_BYTES.get(&key) {
        *word = form.to_vec();
        return;
    }
    // Three letters are too few to cut, and an alphanumeric name ("a7", "dn1") has no ending.
    if is_acronym || word.len() < 4 || KEEP.contains(&key) || word.iter().any(|b| !b.is_ascii_lowercase()) {
        return;
    }
    for (suffix, minimum) in ENDINGS {
        if word.len() < minimum + suffix.len() || !word.ends_with(suffix.as_bytes()) {
            continue;
        }
        // "temperaturi", "structuri": -uri belongs to the root there.
        if suffix.len() >= 3 && suffix.starts_with("ur") && is_tura_root(&word[..word.len() - suffix.len()]) {
            continue;
        }
        word.truncate(word.len() - suffix.len());
        break;
    }
    fold_alternations(word);
    if PROTECTED_HASHES.contains(&hash(word)) {
        return;
    }
    if let Some((suffix, _)) = VERBAL.iter().find(|(s, min)| word.len() >= min + s.len() && word.ends_with(s.as_bytes())) {
        word.truncate(word.len() - suffix.len());
    }
}

/// …at, …ct, …lt
fn is_tura_root(root: &[u8]) -> bool {
    matches!(root, [.., b'a' | b'c' | b'l', b't'])
}

/// Root vowels that change with the plural: "scoală / școli", "ninsoare / ninsori", "ucrainean /
/// ucraineni".
fn fold_alternations(word: &mut Vec<u8>) {
    if word.len() < 4 {
        return;
    }
    if word.len() >= 6 && word.ends_with(b"ean") {
        word.remove(word.len() - 2);
        return;
    }
    if let Some(i) = (1..=word.len() - 2).rev().find(|&i| word[i] == b'a' && word[i - 1] == b'o') {
        word.remove(i);
    }
}

// ---------- Headline tokenizer ----------

pub struct Token {
    /// Hash of the stem (or of the number's value).
    pub id: u64,
    /// Written as a name: capital inside a sentence, or an acronym.
    pub is_name: bool,
    /// Capitalized only because it starts a sentence (may still be a name).
    pub is_ambiguous_name: bool,
    pub number: Option<f64>,
    /// Index among the words read, so neighbours can be told apart from words with something between.
    pub position: usize,
}

static SKIPPED: LazyLock<HashSet<u64>> = LazyLock::new(|| {
    const MORE: &[&str] = &[
        "loc", "mod", "timp", "parte", "caz", "fel", "potrivit", "avut", "urma", "cadrul", "privind", "conform", "inclusiv", "chiar", "asemenea",
         "aici", "imagini", "momentul", "reactia", "detalii", "marturii", "marturie", "primele", "primul", "prima", "noi", "nou", "noul", "noile",
         "dintre", "sunt", "fiind", "aflat", "aflati", "vine", "vin", "ajuns", "ajunge", "spun", "sustine", "transmis", "transmite",
         "ianuarie", "februarie", "martie", "aprilie", "mai", "iunie", "iulie", "august", "septembrie", "octombrie", "noiembrie",
         "marti", "sambata", "duminica", "dintr", "ii", "iti", "imi", "s", "a", "o", "cu", "in", "la", "si", "ca", "le", "l", "i", "n", "m",
    ];
    STOPWORDS.iter().chain(MORE).map(|w| hash(w.as_bytes())).collect()
});

#[derive(Default)]
struct Word {
    bytes: Vec<u8>,
    letters: usize,
    capitals: usize,
    digits: usize,
    starts_with_capital: bool,
}

/// Calls `body` for every meaningful word and number of `text`, at most `limit` words read.
pub fn scan(text: &str, limit: usize, mut body: impl FnMut(Token)) {
    let bytes = text.as_bytes();
    let mut word = Word::default();
    let (mut starts_sentence, mut next_starts_sentence) = (true, true);
    let mut seen = 0;
    let mut i = 0;
    let mut flush = |word: &mut Word, starts_sentence: &mut bool, seen: &mut usize| {
        if word.bytes.is_empty() {
            return;
        }
        let Word { mut bytes, letters, capitals, digits, starts_with_capital } = std::mem::take(word);
        *seen += 1;
        let at_start = std::mem::replace(starts_sentence, false);
        if letters == 0 {
            if let Some(value) = number(&bytes) {
                body(Token { id: hash(&bytes) ^ 0x4E55_4D42, is_name: false, is_ambiguous_name: false, number: Some(value), position: *seen });
            }
            return;
        }
        let is_acronym = (2..=4).contains(&letters) && capitals == letters && bytes.len() <= 6;
        if !is_acronym && ((bytes.len() < 3 && digits == 0) || SKIPPED.contains(&hash(&bytes))) {
            return;
        }
        let is_shouted = capitals == letters && letters > 4;
        let is_name = is_acronym || (starts_with_capital && !is_shouted && !at_start);
        stem_bytes(&mut bytes, is_acronym);
        body(Token { id: hash(&bytes), is_name, is_ambiguous_name: starts_with_capital && !is_shouted && !is_name, number: None, position: *seen });
    };
    while i < bytes.len() && seen < limit {
        let byte = bytes[i];
        let mut width = 1;
        let mut folded = None;
        match byte {
            b'a'..=b'z' | b'0'..=b'9' => folded = Some((byte, false)),
            b'A'..=b'Z' => folded = Some((byte | 0x20, true)),
            // "500.000", "4,5": a separator inside a number.
            b'.' | b',' if word.letters == 0 && word.digits > 0 && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                let group = bytes[i + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
                if byte == b',' || group != 3 {
                    word.bytes.push(b'.');
                }
                i += 1;
                continue;
            }
            0xC3..=0xC8 => {
                width = 2;
                folded = bytes.get(i + 1).and_then(|t| fold_letter(byte, *t));
            }
            // Combining accent of a decomposed letter.
            0xCC | 0xCD => {
                i += 2;
                continue;
            }
            0xC2 | 0xCE..=0xDF => width = 2,
            0xE0..=0xEF => width = 3,
            0xF0..=0xFF => width = 4,
            _ => {}
        }
        if let Some((letter, is_capital)) = folded {
            if word.bytes.is_empty() {
                word.starts_with_capital = is_capital;
                starts_sentence = std::mem::replace(&mut next_starts_sentence, false);
            }
            word.bytes.push(letter);
            if letter < b'a' {
                word.digits += 1;
            } else {
                word.letters += 1;
                word.capitals += usize::from(is_capital);
            }
        } else {
            flush(&mut word, &mut starts_sentence, &mut seen);
            // . ! ? : | „ ” – and quotes open a new sentence for capitalization purposes.
            if matches!(byte, b'.' | b'!' | b'?' | b':' | b'|' | b'"') || width == 3 {
                next_starts_sentence = true;
            }
        }
        i += width;
    }
    if seen < limit {
        flush(&mut word, &mut starts_sentence, &mut seen);
    }
}

fn number(word: &[u8]) -> Option<f64> {
    std::str::from_utf8(word).ok()?.parse().ok()
}

/// Two-byte Latin letters folded to ASCII, and whether they are capitals.
fn fold_letter(lead: u8, trail: u8) -> Option<(u8, bool)> {
    let c = std::str::from_utf8(&[lead, trail]).ok()?.chars().next()?;
    if !c.is_alphabetic() {
        return None;
    }
    let folded = normalize(c.encode_utf8(&mut [0; 4])).into_bytes();
    let letter = match folded.first().copied() {
        Some(b) if b.is_ascii_lowercase() => b,
        _ => match c {
            'ø' | 'Ø' => b'o',
            'ł' | 'Ł' => b'l',
            'đ' | 'Đ' => b'd',
            'ı' => b'i',
            _ => return None,
        },
    };
    Some((letter, c.is_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brings_the_forms_of_a_word_together() {
        for forms in [
            &["guvern", "guvernul", "guvernului"][..],
            &["spitalele", "spitalelor", "spital"],
            &["aprobat", "aprobarea", "aprobă"],
            &["școală", "școli", "școlile"],
            &["ucrainean", "ucraineni"],
            &["copii", "copilul", "copiilor"],
        ] {
            let stems: HashSet<String> = forms.iter().map(|w| stem(w)).collect();
            assert_eq!(stems.len(), 1, "{forms:?} → {stems:?}");
        }
        assert_eq!(stem("BNR"), "bnr");
        assert_eq!(stem("mandatul"), "mandat");
    }

    #[test]
    fn tells_names_numbers_and_sentence_starts_apart() {
        let mut out = Vec::new();
        scan("Guvernul Bolojan alocă 1.500 de lei. Ploiești, 4,5 grade", 40, |t| out.push((t.is_name, t.is_ambiguous_name, t.number)));
        assert_eq!(
            out,
            [(false, true, None), (true, false, None), (false, false, None), (false, false, Some(1500.0)), (false, false, None), (false, true, None), (false, false, Some(4.5)), (false, false, None)]
        );
    }
}
