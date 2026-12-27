//! The 100 % local daily briefing: a deterministic `DailyBriefingBuilder` over ranked stories
//! (no network, no API), the "hard news" quick filters and headline cleanup.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::citation::escape_markdown;
use crate::dates::{to_local, CalendarDay};
use crate::model::{Article, Category, RankedStory, Source};
use crate::parse::is_noise;
use crate::subsites;
use crate::text::{collapse_whitespace, counted, fold, stems};

// ---------- Headline cleaning ----------

const PREFIX_TAGS: &[&str] = &[
    "breaking news", "breaking", "ultima ora", "ultima oră", "update", "live", "live text", "live video", "video", "foto", "foto video",
    "video foto", "exclusiv", "surpriza", "surpriză", "socant", "șocant", "incredibil", "alerta", "alertă", "oficial", "atentie",
    "atenție", "doc", "audio", "galerie foto",
];
const BRACKET_TAGS: &[&str] = &["video", "foto", "foto/video", "video/foto", "foto video", "update", "live", "audio", "galerie foto", "doc"];
const BARE_TAGS: &[&str] = &["VIDEO", "FOTO", "LIVE", "UPDATE", "BREAKING", "INTERVIU", "EXCLUSIV", "ULTIMA ORĂ", "ANALIZĂ", "OPINIE"];

/// Strips clickbait prefixes and media tags ("VIDEO | BREAKING NEWS: Guvernul…" → "Guvernul…").
pub fn clean_headline(text: &str) -> String {
    let mut result = collapse_whitespace(text);
    for tag in BRACKET_TAGS {
        for (open, close) in [("(", ")"), ("[", "]")] {
            let needle = format!("{open}{tag}{close}");
            loop {
                let lower = result.to_lowercase();
                let Some(pos) = lower.find(&needle) else { break };
                if !result.is_char_boundary(pos) || !result.is_char_boundary(pos + needle.len()) {
                    break;
                }
                result.replace_range(pos..pos + needle.len(), " ");
            }
        }
    }
    result = collapse_whitespace(&result);
    let mut changed = true;
    while changed {
        changed = false;
        for tag in PREFIX_TAGS {
            if result.chars().count() <= tag.chars().count() || fold(&result.chars().take(tag.chars().count()).collect::<String>()) != fold(tag) {
                continue;
            }
            let rest: String = result.chars().skip(tag.chars().count()).collect::<String>().trim_start_matches(' ').to_string();
            let Some(sep) = rest.chars().next() else { continue };
            if !":|/-–—!".contains(sep) {
                continue;
            }
            // A dash only separates when spaced ("VIDEO - titlu"); "Video-ul zilei" is a word.
            if "-–—".contains(sep) && !rest.chars().nth(1).is_some_and(char::is_whitespace) {
                continue;
            }
            let remainder = rest.chars().skip(1).collect::<String>().trim().to_string();
            if remainder.is_empty() {
                continue;
            }
            result = remainder;
            changed = true;
        }
        // Bare all-caps media tags with no separator ("VIDEO Ce s-a întâmplat…"), only once no
        // separated prefix tag ("BREAKING NEWS:") is left to strip.
        if !changed {
            for tag in BARE_TAGS {
                if let Some(rest) = result.strip_prefix(&format!("{tag} ")) {
                    result = rest.to_string();
                    changed = true;
                }
            }
        }
    }
    let mut chars = result.chars();
    match chars.next() {
        Some(first) if first.is_lowercase() => first.to_uppercase().collect::<String>() + chars.as_str(),
        _ => result,
    }
}

/// The first one or two sentences of `text`, at most `limit` characters (cut on a word).
pub fn brief_summary(text: &str, limit: usize) -> String {
    let cleaned = clean_headline(text);
    if cleaned.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = cleaned.chars().collect();
    let (mut sentences, mut current) = (Vec::<String>::new(), String::new());
    for (i, &c) in chars.iter().enumerate() {
        current.push(c);
        if !".!?…".contains(c) {
            continue;
        }
        // A sentence ends at . ! ? followed by the end, or by a space and an uppercase letter,
        // digit or quote: "1.700", "2.000 de euro" and "dr. ionescu" stay in one sentence.
        let is_end = if i + 1 >= chars.len() {
            true
        } else if chars[i + 1] == ' ' && i + 2 < chars.len() {
            let n = chars[i + 2];
            n.is_uppercase() || n.is_numeric() || "„\"«(".contains(n)
        } else {
            false
        };
        if is_end {
            sentences.push(current.trim().to_string());
            current.clear();
            if sentences.len() == 2 {
                break;
            }
        }
    }
    if sentences.is_empty() {
        sentences.push(current.trim().to_string());
    }
    let mut summary = sentences[0].clone();
    if sentences.len() > 1 && summary.chars().count() + sentences[1].chars().count() < limit {
        summary = format!("{summary} {}", sentences[1]);
    }
    if summary.chars().count() > limit {
        let cut: String = summary.chars().take(limit).collect();
        let mut words: Vec<&str> = cut.split(' ').collect();
        words.pop();
        summary = format!("{}…", words.join(" ").trim_matches(|c: char| ",;:–- ".contains(c)));
    }
    summary
}

// ---------- Soft news / quick filters ----------

const SOFT_CATEGORIES: &[&str] = &[
    "monden", "showbiz", "vedete", "lifestyle", "life", "horoscop", "zodiac", "entertainment", "divertisment", "cancan", "bfashion",
    "fashion", "moda ", "frumusete", "retete", "culinar", "inedit", "astrolog", "tarot",
];
const SOFT_PATHS: &[&str] = &[
    "/showbiz", "/monden", "/vedete", "/stiri-mondene", "/lifestyle", "/life-style", "/horoscop", "/zodiac", "/astrologie", "/inedit",
    "/bfashion", "/retete", "/divertisment", "/entertainment", "/cancan", "/stiri-vedete", "/life/", "/timp-liber",
];
const SOFT_TITLE_WORDS: &[&str] = &[
    "horoscop", "zodia", "zodii", "zodiac", "nativii", "tarot", "numerologie", "vedeta", "vedete", "divorteaza", "s-a afisat", "tinuta",
    "decolteu", "costum de baie", "bikini", "logodnic", "influencer", "reteta", "retete", "trucul", "concurentul", "concurentii",
    "reality show",
];
const CLICKBAIT: &[&str] = &[
    "nu o sa-ti vina sa crezi", "nu o sa iti vina sa crezi", "nu-ti vine sa crezi", "nu iti vine sa crezi", "ce a putut sa",
    "uite cum arata", "cum arata acum", "motivul pentru care", "iata ce", "iata cum", "ce s-a intamplat cu", "ai fi crezut",
    "imagini de senzatie", "detaliul care", "nimeni nu se astepta", "doar la kanal d", "afla din editia",
];

/// Strict "hard news" mode: advertorials, horoscopes and promo on top of zodiac, celebrity/tabloid,
/// lifestyle and soft clickbait pieces.
pub fn is_soft(a: &Article) -> bool {
    if a.is_noise || is_noise(&a.title, None, &a.url) {
        return true;
    }
    let path = url::Url::parse(&a.url).map(|u| u.path().to_lowercase()).unwrap_or_default();
    if SOFT_PATHS.iter().any(|p| path.contains(p)) {
        return true;
    }
    let title = format!(" {} ", fold(&a.title));
    SOFT_TITLE_WORDS.iter().any(|w| title.contains(&format!(" {}", fold(w)))) || CLICKBAIT.iter().any(|p| title.contains(&format!(" {} ", fold(p))))
}

/// Same, with the raw RSS category when known.
pub fn is_soft_with_category(a: &Article, raw_category: Option<&str>) -> bool {
    let cat = format!(" {} ", fold(raw_category.unwrap_or("")));
    is_soft(a) || SOFT_CATEGORIES.iter().any(|c| cat.contains(&format!(" {c}")))
}

/// The quick filters above Latest and Astăzi. There is deliberately no "Doar video" filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickFilters {
    /// "Fără advertoriale / monden".
    pub hard_news_only: bool,
    /// "Ascunde citite".
    pub hide_read: bool,
    /// "Fără clickbait".
    #[serde(default)]
    pub hide_clickbait: bool,
}

impl QuickFilters {
    pub fn allows(&self, a: &Article, is_read: bool) -> bool {
        !(self.hide_read && is_read) && !(self.hard_news_only && is_soft(a)) && !(self.hide_clickbait && crate::quality::clickbait(&a.title).is_clickbait())
    }
}

// ---------- Briefing ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BriefingPeriod {
    /// 00:00–13:00.
    Morning,
    /// 13:00–24:00.
    Evening,
    /// 00:00–24:00.
    AllDay,
}

impl BriefingPeriod {
    pub fn label(self) -> &'static str {
        match self {
            BriefingPeriod::Morning => "Dimineața",
            BriefingPeriod::Evening => "Seara",
            BriefingPeriod::AllDay => "Toată ziua",
        }
    }

    /// Morning before 13:00 (Bucharest), evening after.
    pub fn current(now_ms: i64) -> BriefingPeriod {
        use chrono::Timelike;
        if to_local(now_ms).hour() < 13 {
            BriefingPeriod::Morning
        } else {
            BriefingPeriod::Evening
        }
    }

    /// Half-open window [start, end) of this period on `day` (DST days are 23 or 25 h long).
    pub fn window(self, day: CalendarDay) -> (i64, i64) {
        match self {
            BriefingPeriod::Morning => (day.start(), day.at_hour(13)),
            BriefingPeriod::Evening => (day.at_hour(13), day.next_start()),
            BriefingPeriod::AllDay => (day.start(), day.next_start()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BriefingDomain {
    Politic,
    Economie,
    Extern,
    SocialSiguranta,
    SanatateEducatie,
    Altele,
}

impl BriefingDomain {
    pub const ALL: [BriefingDomain; 6] = [
        BriefingDomain::Politic,
        BriefingDomain::Economie,
        BriefingDomain::Extern,
        BriefingDomain::SocialSiguranta,
        BriefingDomain::SanatateEducatie,
        BriefingDomain::Altele,
    ];

    pub fn title(self) -> &'static str {
        match self {
            BriefingDomain::Politic => "Politic",
            BriefingDomain::Economie => "Economie",
            BriefingDomain::Extern => "Extern",
            BriefingDomain::SocialSiguranta => "Social & Siguranță",
            BriefingDomain::SanatateEducatie => "Sănătate & Educație",
            BriefingDomain::Altele => "Altele",
        }
    }

    const POLITIC: &'static [&'static str] = &[
        "guvern", "premier", "prim ministr", "parlament", "senat", "deputat", "senator", "camera deputatilor", "psd", "pnl", "usr ",
        "udmr", "partid", "coalitie", "motiune", "presedinte", "presedintel", "cotroceni", "ministr", "alegeri", "prezidential", "ccr ",
        "curtea constitutional", "ordonanta de urgenta",
    ];
    const ECONOMIE: &'static [&'static str] = &[
        "buget", "tva", "taxa", "taxe", "impozit", "inflati", "bnr", "curs valutar", "euro ", "salari", "pensii", "pensia ", "pensiil",
        "preturi", "pretul", "scumpir", "deficit", "bursa", "investiti", "economi", "energie", "carburant", "facturi", "anaf", "fmi ",
        "pib",
    ];
    const EXTERN: &'static [&'static str] = &[
        "ucraina", "rusia", "kiev", "moscova", "kremlin", "putin", "zelenski", "trump", "casa alba", "sua ", "nato", "israel", "gaza",
        "iran", "china", "beijing", "germania", "franta", "bruxelles", "comisia europeana", "republica moldova", "republicii moldova",
        "maia sandu", "chisinau", "ungaria", "bulgaria", "serbia",
    ];
    const SOCIAL: &'static [&'static str] = &[
        "accident", "politi", "jandarm", "isu ", "incendiu", "cutremur", "cod galben", "cod portocaliu", "cod rosu", "anm ", "meteo",
        "spital", "medic", "sanatat", "scoal", "elevi", "profesor", "dna", "diicot", "procuror", "arestat", "retinut", "crima", "ucis",
        "victim", "trafic", "drum", "autostrad", "cfr", "tren ", "trenul",
    ];

    /// Domain from the outlet category, refined by headline keywords for general news.
    pub fn classify(a: &Article) -> BriefingDomain {
        let path = url::Url::parse(&a.url).map(|u| u.path().to_lowercase()).unwrap_or_default();
        // Sport sections are never "hard" domains, whatever a homepage block labelled them.
        if a.category == Category::Sport || path.contains("/sport") {
            return BriefingDomain::Altele;
        }
        match a.category {
            Category::Politica => BriefingDomain::Politic,
            Category::Economie => BriefingDomain::Economie,
            Category::Extern => BriefingDomain::Extern,
            Category::Sanatate | Category::Educatie => {
                // A minister's resignation is politics; a vaccination campaign or the BAC is not.
                let text = format!(" {} ", fold(&a.title));
                let political = ["demisi", "demite", "motiune", "partid", "coalitie", "alegeri", "remaniere"];
                if political.iter().any(|w| text.contains(&format!(" {w}"))) {
                    BriefingDomain::Politic
                } else {
                    BriefingDomain::SanatateEducatie
                }
            }
            _ => {
                let text = format!(" {} ", fold(&format!("{} {}", a.title, a.summary)));
                let has = |words: &[&str]| words.iter().any(|w| text.contains(&format!(" {w}")));
                if has(Self::POLITIC) {
                    BriefingDomain::Politic
                } else if has(Self::EXTERN) {
                    BriefingDomain::Extern
                } else if has(Self::ECONOMIE) {
                    BriefingDomain::Economie
                } else if a.category == Category::Actualitate || has(Self::SOCIAL) {
                    BriefingDomain::SocialSiguranta
                } else {
                    BriefingDomain::Altele
                }
            }
        }
    }
}

/// What a briefing is made of: the outlets chosen (none: all of them) and, while Știrile ProTV is
/// one of them, the parts of its site (none: all of it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BriefingScope {
    pub sources: Vec<Source>,
    pub subsites: BTreeSet<String>,
}

impl BriefingScope {
    pub fn new(sources: Vec<Source>, subsites: BTreeSet<String>) -> BriefingScope {
        let subsites = if sources.contains(&Source::Protv) { subsites } else { BTreeSet::new() };
        BriefingScope { sources, subsites }
    }

    /// "Digi24, Știrile ProTV (Inspectorul PRO)"; None when every outlet is read.
    pub fn title(&self) -> Option<String> {
        let name = |s: &Source| match subsites::title(&self.subsites).filter(|_| *s == Source::Protv) {
            Some(parts) => format!("{} ({parts})", s.display_name()),
            None => s.display_name().to_string(),
        };
        (!self.sources.is_empty()).then(|| self.sources.iter().map(name).collect::<Vec<_>>().join(", "))
    }

    fn has(&self, a: &Article) -> bool {
        (self.sources.is_empty() || self.sources.contains(&a.source)) && (a.source != Source::Protv || subsites::contains(&a.url, &self.subsites))
    }

    /// From a part of the site picked by hand, which is shown whole, its soft news included.
    fn is_picked(&self, a: &Article) -> bool {
        !self.subsites.is_empty() && a.source == Source::Protv && subsites::contains(&a.url, &self.subsites)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingItem {
    /// The article the line refers to (opened on click).
    pub article: Article,
    pub headline: String,
    pub summary: String,
    pub published_at: i64,
    /// "14:05"; None when only the day is known.
    pub time: Option<String>,
    pub sources: Vec<Source>,
    pub source_count: usize,
    #[serde(skip)]
    rank: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingSection {
    pub domain: BriefingDomain,
    pub title: &'static str,
    pub items: Vec<BriefingItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyBriefing {
    pub day: String,
    pub date_title: String,
    pub period: BriefingPeriod,
    pub period_label: &'static str,
    pub sections: Vec<BriefingSection>,
    pub generated_at: i64,
    pub story_count: usize,
    /// Stories of that day whose hour nobody printed (old archives): they are only in "Toată ziua".
    pub without_hour: usize,
    /// Outlets that did not answer: an empty Briefing says nothing about them.
    pub silent: Vec<Source>,
    /// The chosen outlets by name; None for all of them.
    pub scope: Option<String>,
    /// Stories of this window in each part of the Știrile ProTV site.
    pub subsite_counts: BTreeMap<&'static str, usize>,
    /// Outlets are still being read, and what is read right now.
    pub is_loading: bool,
    pub progress: Option<String>,
}

impl DailyBriefing {
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Clean Markdown for notes, mail or Slack.
    pub fn markdown(&self) -> String {
        let mut lines = vec![format!("# Briefing NewsRO — {} · {}", self.date_title, self.period_label), String::new()];
        let of = self.scope.as_ref().map(|s| format!(" · {s}")).unwrap_or_default();
        lines.push(format!("_Generat local la {} · {}{of}_", to_local(self.generated_at).format("%H:%M"), counted(self.story_count, "știre", "știri")));
        for section in &self.sections {
            lines.extend([String::new(), format!("## {}", section.title), String::new()]);
            for item in &section.items {
                let mut line = format!("- **{}**", escape_markdown(&item.headline));
                if !item.summary.is_empty() {
                    line.push_str(&format!(" — {}", escape_markdown(&item.summary)));
                }
                lines.push(line);
                let mut meta = vec![item.sources.iter().map(|s| s.display_name()).collect::<Vec<_>>().join(", ")];
                if item.source_count > 1 {
                    meta.push(format!("{} surse", item.source_count));
                }
                if let Some(a) = &item.article.author {
                    meta.push(a.clone());
                }
                meta.extend(item.time.clone());
                meta.push(format!("[link]({})", item.article.url));
                lines.push(format!("  {}", meta.join(" · ")));
            }
        }
        lines.join("\n") + "\n"
    }
}

pub struct DailyBriefingBuilder {
    pub max_per_domain: usize,
    pub max_other: usize,
}

impl Default for DailyBriefingBuilder {
    fn default() -> Self {
        DailyBriefingBuilder { max_per_domain: 6, max_other: 4 }
    }
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

/// The most informative summary in the cluster: the lead's when it says more than the headline,
/// else the longest other one; cut to one or two sentences.
fn best_summary(articles: &[&Article], lead: &Article) -> String {
    let useful = |a: &Article| -> Option<String> {
        let summary = clean_headline(&a.summary);
        if summary.chars().count() < 40 {
            return None;
        }
        let (fs, ft) = (fold(&summary), fold(&a.title));
        if fs.starts_with(&ft) && fs.chars().count() < ft.chars().count() + 20 {
            return None;
        }
        Some(summary)
    };
    if let Some(s) = useful(lead) {
        return brief_summary(&s, 240);
    }
    let mut others: Vec<String> = articles.iter().filter(|a| a.id != lead.id).filter_map(|a| useful(a)).collect();
    others.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
    others.first().map(|s| brief_summary(s, 240)).unwrap_or_default()
}

impl DailyBriefingBuilder {
    pub fn build(&self, stories: &[RankedStory], day: CalendarDay, period: BriefingPeriod, scope: &BriefingScope, now: i64) -> DailyBriefing {
        let (from, to) = period.window(day);
        // One outlet has the page to itself, so it gets twice the lines.
        let depth = if scope.sources.len() == 1 { 2 } else { 1 };
        let is_wanted = |a: &Article| scope.has(a) && (scope.is_picked(a) || !is_soft(a));
        let mut candidates: Vec<(BriefingItem, BriefingDomain)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let (day_from, day_to) = BriefingPeriod::AllDay.window(day);
        let mut without_hour = 0;
        for story in stories {
            let of_day = story.all_articles().filter(|a| a.published_at >= day_from && a.published_at < day_to && a.has_verified_date() && is_wanted(a));
            // The hour of a story known only to the day is a stand-in, never a reason to call it
            // morning news.
            let (placed, unplaced): (Vec<&Article>, Vec<&Article>) = of_day.partition(|a| period == BriefingPeriod::AllDay || a.has_exact_time());
            let in_window: Vec<&Article> = placed.into_iter().filter(|a| a.published_at >= from && a.published_at < to).collect();
            let is_shown = |found: &[&Article]| !found.is_empty() && (!is_soft(&story.lead) || found.iter().any(|a| scope.is_picked(a)));
            if in_window.is_empty() && is_shown(&unplaced) {
                without_hour += 1;
            }
            if !is_shown(&in_window) {
                continue;
            }
            // A story split across two clusters must not appear twice.
            if in_window.iter().any(|a| seen.contains(&a.id)) {
                continue;
            }
            seen.extend(story.all_articles().map(|a| a.id.clone()));
            let article = in_window.iter().find(|a| a.id == story.lead.id).copied().unwrap_or(in_window[0]);
            let mut story_sources: Vec<Source> = Vec::new();
            for a in &in_window {
                if !story_sources.contains(&a.source) {
                    story_sources.push(a.source);
                }
            }
            let rank = story.breakdown.convergence + story.breakdown.prominence + story_sources.len() as f64 + 0.25 * story.breakdown.recency;
            let first_exact = in_window.iter().filter(|a| a.has_exact_time()).map(|a| a.published_at).min();
            let item = BriefingItem {
                article: article.clone(),
                headline: clean_headline(&article.title),
                summary: best_summary(&in_window, article),
                published_at: first_exact.unwrap_or(article.published_at),
                time: first_exact.map(|at| to_local(at).format("%H:%M").to_string()),
                source_count: story_sources.len(),
                sources: story_sources,
                rank,
            };
            candidates.push((item, BriefingDomain::classify(article)));
        }
        let mut sections = Vec::new();
        for domain in BriefingDomain::ALL {
            let mut ranked: Vec<&(BriefingItem, BriefingDomain)> = candidates.iter().filter(|c| c.1 == domain).collect();
            ranked.sort_by(|a, b| {
                b.0.rank
                    .total_cmp(&a.0.rank)
                    .then_with(|| b.0.source_count.cmp(&a.0.source_count))
                    .then_with(|| b.0.published_at.cmp(&a.0.published_at))
                    .then_with(|| a.0.article.id.cmp(&b.0.article.id))
            });
            let limit = depth * if domain == BriefingDomain::Altele { self.max_other } else { self.max_per_domain };
            let mut picked: Vec<BriefingItem> = Vec::new();
            let mut picked_stems: Vec<HashSet<String>> = Vec::new();
            for (item, _) in ranked {
                // Distinct stories only: skip near-identical headlines the clusterer kept apart.
                let s = stems(&item.headline);
                if picked_stems.iter().any(|p| jaccard(p, &s) >= 0.6) {
                    continue;
                }
                picked.push(item.clone());
                picked_stems.push(s);
                if picked.len() == limit {
                    break;
                }
            }
            if !picked.is_empty() {
                sections.push(BriefingSection { domain, title: domain.title(), items: picked });
            }
        }
        let story_count = sections.iter().map(|s| s.items.len()).sum();
        let in_window = stories.iter().flat_map(RankedStory::all_articles).filter(|a| (from..to).contains(&a.published_at));
        DailyBriefing {
            day: day.iso(),
            date_title: day.long_title(),
            period,
            period_label: period.label(),
            sections,
            generated_at: now,
            story_count,
            without_hour,
            silent: Vec::new(),
            scope: scope.title(),
            subsite_counts: subsites::counts(in_window),
            is_loading: false,
            progress: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::bucharest_time;
    use crate::ranking::{rank, RankingConfig};
    use std::collections::HashMap;

    fn art(id: &str, title: &str, source: Source, category: Category, h: u32, m: u32) -> Article {
        Article {
            id: format!("https://x.ro/{id}"),
            source,
            title: title.into(),
            summary: "Guvernul a decis joi seara să adopte o ordonanță de urgență privind noile taxe pe energie. Măsura intră în vigoare de luni.".into(),
            url: format!("https://x.ro/{id}"),
            image_url: None,
            published_at: bucharest_time(2026, 12, 15, h, m, 0).unwrap(),
            category,
            is_noise: false,
            author: None,
            video: false,
            precision: Some(crate::model::Precision::Minute),
            previous_title: None,
            previous_summary: None,
            content_updated_at: None, outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        }
    }

    fn day() -> CalendarDay {
        CalendarDay::new(2026, 12, 15).unwrap()
    }

    fn briefing(period: BriefingPeriod) -> DailyBriefing {
        let mut explosion = art("c", "Explozie într-un bloc din Galați, doi răniți", Source::Protv, Category::Actualitate, 8, 5);
        explosion.summary = "Pompierii și ambulanțele au intervenit în cartierul Mazepa, iar locatarii au fost evacuați din scara afectată de deflagrație.".into();
        let list = vec![
            art("a", "VIDEO | BREAKING NEWS: Guvernul adoptă ordonanța privind taxele pe energie", Source::Digi24, Category::Politica, 9, 10),
            art("b", "Guvernul adoptă ordonanța privind taxele pe energie electrică", Source::Hotnews, Category::Politica, 9, 20),
            explosion,
            art("d", "Seara: Ministerul Sănătății lansează campania de vaccinare antigripală", Source::Agerpres, Category::Sanatate, 18, 0),
            art("e", "Horoscop 15 decembrie: zodiile norocoase", Source::Kanald, Category::Divers, 7, 0),
            art("f", "Vedeta X s-a afișat în costum de baie", Source::Kanald, Category::Divers, 7, 30),
            art("g", "Meci mare în Liga 1", Source::Digi24, Category::Sport, 10, 0),
            art("h", "Ucraina și Rusia, noi lovituri în noaptea de marți", Source::Observator, Category::Extern, 6, 45),
        ];
        let now = bucharest_time(2026, 12, 15, 19, 0, 0).unwrap();
        let stories = rank(&list, &HashMap::new(), now, &RankingConfig::default());
        DailyBriefingBuilder::default().build(&stories, day(), period, &BriefingScope::default(), now)
    }

    #[test]
    fn morning_and_evening_windows_split_at_13_bucharest() {
        let (from, to) = BriefingPeriod::Morning.window(day());
        assert_eq!((from, to), (day().start(), bucharest_time(2026, 12, 15, 13, 0, 0).unwrap()));
        assert_eq!(BriefingPeriod::Evening.window(day()).0, to);
        assert_eq!(BriefingPeriod::AllDay.window(day()).1, day().next_start());
        assert_eq!(BriefingPeriod::current(bucharest_time(2026, 12, 15, 12, 59, 0).unwrap()), BriefingPeriod::Morning);
        assert_eq!(BriefingPeriod::current(bucharest_time(2026, 12, 15, 13, 0, 0).unwrap()), BriefingPeriod::Evening);
        // DST change day: 25 hours long, the morning still ends at 13:00 local.
        let dst = CalendarDay::new(2026, 10, 25).unwrap();
        assert_eq!(BriefingPeriod::Morning.window(dst).1, bucharest_time(2026, 10, 25, 13, 0, 0).unwrap());
    }

    #[test]
    fn briefing_groups_by_domain_clusters_and_excludes_noise_and_tabloid() {
        let b = briefing(BriefingPeriod::AllDay);
        let titles: Vec<&str> = b.sections.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Politic", "Extern", "Social & Siguranță", "Sănătate & Educație", "Altele"]);
        let politic = &b.sections[0].items;
        assert_eq!(politic.len(), 1, "two outlets about the same ordinance are one story");
        assert_eq!(politic[0].source_count, 2);
        assert!(!politic[0].headline.starts_with("VIDEO"), "clickbait prefix cleaned: {}", politic[0].headline);
        let all: String = b.sections.iter().flat_map(|s| s.items.iter().map(|i| i.headline.clone())).collect::<Vec<_>>().join("|");
        assert!(!all.contains("Horoscop") && !all.contains("costum de baie"));
        assert!(b.sections.last().unwrap().items.iter().any(|i| i.headline.contains("Liga 1")), "sport goes to Altele");
        assert_eq!(b.story_count, b.sections.iter().map(|s| s.items.len()).sum::<usize>());
    }

    #[test]
    fn periods_filter_by_time_and_markdown_is_clean() {
        let morning = briefing(BriefingPeriod::Morning);
        assert!(morning.sections.iter().all(|s| s.items.iter().all(|i| i.published_at < bucharest_time(2026, 12, 15, 13, 0, 0).unwrap())));
        assert!(!morning.sections.iter().any(|s| s.domain == BriefingDomain::SanatateEducatie));
        let evening = briefing(BriefingPeriod::Evening);
        assert_eq!(evening.sections.len(), 1);
        assert_eq!(evening.sections[0].domain, BriefingDomain::SanatateEducatie);
        let md = briefing(BriefingPeriod::AllDay).markdown();
        assert!(md.starts_with("# Briefing NewsRO — Marți, 15 decembrie 2026 · Toată ziua"));
        assert!(md.contains("## Politic") && md.contains("[link](https://x.ro/"));
        assert!(md.contains("2 surse"));
    }

    #[test]
    fn headline_cleaner_and_summaries() {
        assert_eq!(clean_headline("VIDEO | BREAKING NEWS: Guvernul a căzut"), "Guvernul a căzut");
        assert_eq!(clean_headline("Guvernul (VIDEO) a căzut"), "Guvernul a căzut");
        assert_eq!(clean_headline("ULTIMA ORĂ - explozie la Galați"), "Explozie la Galați");
        assert_eq!(clean_headline("Video-ul zilei"), "Video-ul zilei");
        let s = brief_summary("Prețul a ajuns la 2.000 de euro. Specialiștii se așteaptă la mai mult. A treia propoziție lungă care nu mai încape.", 100);
        assert!(s.starts_with("Prețul a ajuns la 2.000 de euro."), "{s}");
    }

    #[test]
    fn quick_filters_never_include_video_only() {
        let hard = art("z", "Guvernul se întrunește", Source::Digi24, Category::Politica, 9, 0);
        let soft = art("y", "Horoscop azi pentru toate zodiile", Source::Digi24, Category::Divers, 9, 0);
        let f = QuickFilters { hard_news_only: true, hide_read: true, hide_clickbait: true };
        assert!(f.allows(&hard, false) && !f.allows(&soft, false) && !f.allows(&hard, true));
        assert!(QuickFilters::default().allows(&soft, true));
    }
}
