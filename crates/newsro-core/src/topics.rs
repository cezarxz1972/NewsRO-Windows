//! Sănătate / Educație classification: high-precision Romanian keyword rules (diacritic-free,
//! matched at word starts so "medici" never matches "medicamentul…" by accident and "scoala"
//! matches "școlile"), ported from StiriRo's `TopicKeywords`.

use crate::model::Category;
use crate::text::normalize;

const HEALTH_STRONG: &[&str] = &[
    "ministerul sanatatii", "ministrul sanatatii", "ministerului sanatatii", "ministrului sanatatii", "cnas",
    "casa nationala de asigurari", "sanatat", "vaccin", "gripa", "gripei", "epidemi", "pandemi", "medicament", "rujeol", "covid",
    "cancer", "oncolog", "transplant", "insp ", "dsp ", "spitalul universitar", "spitale", "medicii de familie",
];
const HEALTH_WEAK: &[&str] = &[
    "spital", "medic", "pacient", "ambulant", "smurd", "operati", "diagnostic", "boala", "boli ", "bolnav", "chirurg", "virus",
    "tratament", "asistent", "urgente", "sanitar", "farmaci", "infect",
];
const EDUCATION_STRONG: &[&str] = &[
    "ministerul educatiei", "ministrul educatiei", "ministerului educatiei", "ministrului educatiei", "bacalaureat",
    "evaluarea nationala", "evaluare nationala", "evaluarii nationale", "titularizare", "invatamant", "educatie", "educatiei",
    "educational", "anul scolar", "an scolar", "burse scolare", "bursele scolare", "bursa scolara", "gradinit", "manuale scolare",
    "olimpiad", "inspectoratul scolar", "isj ", "ismb", "profesorii", "cadrele didactice", "cadre didactice", "studentii",
    "universitatile",
];
const EDUCATION_WEAK: &[&str] = &[
    "scoal", "scoli", "elev", "profesor", "universitat", "student", "admitere", "admiterea", "liceu", "examen", "catedr",
    "didactic", "rector", "facultat", "clasa a",
];

/// Strong hit = 2 points, weak = 1 (each listed word counted once).
fn score(text: &str, strong: &[&str], weak: &[&str]) -> i32 {
    let mut points = 0;
    for w in strong {
        if text.contains(&format!(" {w}")) {
            points += 2;
        }
    }
    for w in weak {
        if text.contains(&format!(" {w}")) {
            points += 1;
        }
    }
    points
}

fn spaced(text: &str) -> String {
    format!(" {} ", normalize(text).split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Sănătate, Educație, or None when the headline is about neither (or ambiguous).
pub fn topic(title: &str, summary: &str) -> Option<Category> {
    let (t, s) = (spaced(title), spaced(summary));
    // The headline counts double: a summary alone rarely decides.
    let mut health = score(&t, HEALTH_STRONG, HEALTH_WEAK) * 2 + score(&s, HEALTH_STRONG, HEALTH_WEAK);
    let mut education = score(&t, EDUCATION_STRONG, EDUCATION_WEAK) * 2 + score(&s, EDUCATION_STRONG, EDUCATION_WEAK);
    // "BAC" in capitals is the baccalaureate exam (lowercase "bac" is also a ferry).
    if title.split(|c: char| !c.is_alphabetic()).any(|w| w == "BAC") {
        education += 4;
    }
    // Military / police "operațiune" is not surgery.
    if t.contains(" operatiun") {
        health = (health - 2).max(0);
    }
    let threshold = 4;
    if health >= threshold && health > education {
        Some(Category::Sanatate)
    } else if education >= threshold && education > health {
        Some(Category::Educatie)
    } else {
        None
    }
}

/// Health / education sections and RSS categories (checked before every other rule).
/// `raw` and `path` are already folded / lowercased.
pub fn explicit_health_or_education(raw: &str, path: &str) -> Option<Category> {
    if !raw.is_empty() {
        if ["sanatat", "medical", "medicina", "health"].iter().any(|w| raw.contains(w)) {
            return Some(Category::Sanatate);
        }
        if ["educat", "invatamant", "scoala", "universit", "education"].iter().any(|w| raw.contains(w)) {
            return Some(Category::Educatie);
        }
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // Only section segments (not the article slug, which is the last one).
    for seg in segments.iter().take(segments.len().saturating_sub(1)) {
        if seg.starts_with("sanatate") || matches!(*seg, "medical" | "medicina" | "health") {
            return Some(Category::Sanatate);
        }
        if seg.starts_with("educatie") || matches!(*seg, "invatamant" | "scoala" | "universitate" | "edu" | "education") {
            return Some(Category::Educatie);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Source;
    use crate::parse::classify_with_topics;

    #[test]
    fn explicit_sections_and_rss_categories_win() {
        let c = |raw: Option<&str>, url: &str| classify_with_topics(Source::Hotnews, raw, url, "", "");
        assert_eq!(c(Some("Sănătate"), "https://hotnews.ro/x"), Category::Sanatate);
        assert_eq!(c(None, "https://www.digi24.ro/stiri/sanatate/vaccinul-x-123"), Category::Sanatate);
        assert_eq!(c(Some("Educație"), "https://hotnews.ro/x"), Category::Educatie);
        assert_eq!(c(None, "https://observatornews.ro/educatie/bac-2026-1.html"), Category::Educatie);
        assert_eq!(c(Some("Politică"), "https://hotnews.ro/x"), Category::Politica);
        // The article slug alone never counts as a section.
        assert_eq!(c(None, "https://hotnews.ro/sanatate"), Category::Actualitate);
    }

    #[test]
    fn keywords_need_one_strong_or_two_weak_signals() {
        assert_eq!(topic("Ministerul Sănătății lansează campania de vaccinare", ""), Some(Category::Sanatate));
        assert_eq!(topic("Rezultatele la Bacalaureat 2026, afișate azi", ""), Some(Category::Educatie));
        assert_eq!(topic("Elevii și profesorii protestează în fața ministerului", ""), Some(Category::Educatie));
        // An accident whose victim was taken to hospital stays general news.
        assert_eq!(topic("Un șofer a fost dus la spital după un accident pe A1", ""), None);
        assert_eq!(topic("Operațiune a poliției în Capitală", "medici legiști"), None);
        assert_eq!(topic("BAC: subiecte la matematică", ""), Some(Category::Educatie));
    }

    #[test]
    fn keywords_only_refine_general_buckets() {
        let c = |raw: Option<&str>, url: &str, title: &str| classify_with_topics(Source::Digi24, raw, url, title, "");
        assert_eq!(c(None, "https://www.digi24.ro/stiri/actualitate/x-1", "Vaccin nou împotriva gripei, aprobat de CNAS"), Category::Sanatate);
        assert_eq!(c(Some("Sport"), "https://www.digi24.ro/stiri/sport/x-1", "Vaccin pentru fotbaliști"), Category::Sport);
        assert_eq!(c(Some("Politică"), "https://x.ro/p", "Ministrul Sănătății demisionează"), Category::Politica);
        // Kanal D's unclassified items are "divers" unless the headline is clearly about a topic.
        assert_eq!(classify_with_topics(Source::Kanald, None, "https://www.kanald.ro/a-1", "Nunta vedetei", ""), Category::Divers);
    }
}
