//! Local, rule-based reading of editorial quality (no model, no network) and „Cine a dat primul &
//! ce unghi are": the outlets covering one story in the order they published.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::author::normalize_author;
use crate::citation::{escape_markdown, markdown_link};
use crate::dates::{now_ms, to_local, CalendarDay};
use crate::entities::{entities, EntityType};
use crate::model::{Article, Block, ExtractedArticle, Source};
use crate::quotes;
use crate::text::{collapse_whitespace, counted, fold, normalize};

/// How much a headline baits instead of informing, 0–100, with the reasons in Romanian.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    pub score: u32,
    pub reasons: Vec<String>,
}

impl Verdict {
    pub fn is_clickbait(&self) -> bool {
        self.score >= CLICKBAIT_THRESHOLD
    }
}

const CLICKBAIT_THRESHOLD: u32 = 40;

/// Hype adjectives by folded word start. "Cutremurător" is hype, "cutremur" is an earthquake.
const HYPE: &[(&str, u32)] = &[
    ("halucinant", 42), ("incredibil", 42), ("socant", 42), ("cutremurator", 42), ("cutremuratoare", 42), ("senzational", 42), ("ireal", 42),
    ("infiorator", 35), ("naucitor", 42), ("uluitor", 40), ("devastator", 25), ("devastatoare", 25), ("terifiant", 30), ("scandalos", 25),
];

/// Phrases that withhold the news to earn the click.
const TEASERS: &[(&str, u32)] = &[
    ("nu o sa crezi", 55), ("n o sa crezi", 55), ("nu ti vine sa crezi", 50), ("nu o sa ti vina sa crezi", 55), ("nu iti vine sa crezi", 50),
    ("vezi ce a", 42), ("vezi ce s a", 42), ("vezi cum a", 40), ("vezi cine", 40), ("afla cine", 42), ("afla ce", 40), ("afla cum", 25), ("afla de ce", 40),
    ("ce s a intamplat de fapt", 45), ("ce s a intamplat dupa", 30), ("ce a urmat", 25), ("motivul incredibil", 25), ("motivul pentru care", 15),
    ("anuntul momentului", 45), ("anuntul care schimba tot", 45), ("toti romanii trebuie sa stie", 50), ("trebuie sa stie toti", 40), ("trebuie sa stii", 20),
    ("a ramas fara cuvinte", 40), ("au ramas fara cuvinte", 40), ("a lasat pe toata lumea", 40), ("a uimit pe toata lumea", 40), ("toata lumea vorbeste", 35),
    ("secretul pe care", 30), ("nimeni nu se astepta", 40), ("nimeni nu s ar fi asteptat", 40), ("a facut praf", 30), ("face furori", 25), ("uite ce", 30),
    ("ce au gasit", 20), ("detaliul care", 25), ("bomba momentului", 45), ("lovitura de teatru", 25), ("a rupt tacerea", 30),
];

/// A bomb is a bomb next to these; elsewhere "BOMBĂ" is hype.
const REAL_BOMB: &[&str] = &[
    "alerta", "amenintare", "razboi", "dezamorsa", "genisti", "exploz", "deton", "aviatie", "atomic", "nuclear", "artizanal",
    "colet", "geamantan", "evacua", "pirotehn", "proiectil", "kg", "kilograme", "neexplodat", "masina", "atentat",
];

/// Things that really are devastating.
const DISASTERS: &[&str] = &[
    "cutremur", "seism", "incendi", "inundat", "uragan", "taifun", "explozi", "tornad", "furtun", "viitur", "razboi", "atac",
];

static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"„[^”"“]*[”"“]|«[^»]*»|“[^”]*”|"[^"]*""#).unwrap());

/// Works on the headline as written, since capitals and punctuation are half of the bait.
pub fn clickbait(title: &str) -> Verdict {
    // What someone said is news, however colourful: quoted words do not count against the outlet.
    let own = QUOTED.replace_all(title, " ");
    let raw_words: Vec<&str> = own.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let shouted = |w: &str| !w.chars().any(char::is_lowercase);
    let text = format!(" {} ", fold(&own));
    let near = |list: &[&str]| list.iter().any(|w| text.contains(&format!(" {w}")));
    let mut score = 0;
    let mut reasons = Vec::new();

    let mut hype = 0;
    for raw in &raw_words {
        let word = normalize(raw);
        let is_shouted = raw.chars().count() >= 4 && shouted(raw);
        if let Some((prefix, points)) = HYPE.iter().find(|h| word.starts_with(h.0)) {
            if prefix.starts_with("devasta") && near(DISASTERS) {
                continue;
            }
            hype += points + if is_shouted { 15 } else { 0 };
        } else if word == "bomba" && !near(REAL_BOMB) && (is_shouted || text.starts_with(" bomba ")) {
            hype += 45;
        } else {
            continue;
        }
        reasons.push(format!("Cuvânt senzaționalist: „{raw}”"));
    }
    score += hype.min(65);

    let mut teaser = 0;
    for (phrase, points) in TEASERS.iter().filter(|t| text.contains(&format!(" {} ", t.0))) {
        teaser += points;
        reasons.push(format!("Ascunde informația: „{phrase}”"));
    }
    score += teaser.min(65);

    if ["!!", "?!", "!?"].iter().any(|p| title.contains(p)) {
        score += if title.contains("!!!") || title.contains("?!") { 40 } else { 25 };
        reasons.push("Punctuație excesivă".into());
    } else if title.ends_with('!') {
        score += 5;
    }
    if own.trim().ends_with('…') || title.ends_with("...") {
        score += 12;
        reasons.push("Titlu neterminat".into());
    }
    // Whole headlines in capitals (acronyms and labels aside).
    let long: Vec<&&str> = raw_words.iter().filter(|w| w.chars().count() >= 5).collect();
    if long.len() >= 4 && long.iter().filter(|w| shouted(w)).count() * 3 >= long.len() * 2 {
        score += 20;
        reasons.push("Titlu scris cu majuscule".into());
    }

    // Verifiable facts in the headline soften borderline cases.
    if score > 0 && score < 60 {
        let institution = entities(&own, "", None).iter().any(|e| e.kind == EntityType::Institution);
        let figure = own.chars().any(char::is_numeric);
        score = score.saturating_sub(6 * (u32::from(institution) + u32::from(figure)));
    }
    Verdict { score: score.min(100), reasons }
}

// ---------- Density ----------

/// How well an article is documented, from its own text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Density {
    pub words: usize,
    pub quotes: usize,
    /// Figures: amounts, percentages, counts (years, dates and clock times excluded).
    pub numbers: usize,
    /// Distinct institutions named as sources, plus "comunicat de presă".
    pub official_sources: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Brief,
    Standard,
    Documented,
}

impl Density {
    pub fn level(&self) -> Level {
        let evidence = self.quotes.min(4) + (self.numbers / 2).min(4) + self.official_sources.min(3);
        match self.words {
            0..150 => Level::Brief,
            400.. if evidence >= 4 => Level::Documented,
            280.. if evidence >= 7 => Level::Documented,
            _ => Level::Standard,
        }
    }
}

pub fn density(content: &ExtractedArticle) -> Density {
    // A caption is not the outlet's reporting.
    let texts: Vec<&str> = content
        .blocks
        .iter()
        // A caption or somebody else's post is not the outlet's reporting.
        .filter(|b| !matches!(b, Block::Image { .. } | Block::EmbedCard { .. }))
        .flat_map(Block::text_parts)
        .collect();
    text_density(&texts.join("\n"), quotes::extract(&content.blocks).len())
}

/// The same from the stored text, one block per line.
pub fn stored_density(body: &str) -> Density {
    let mut seen = HashSet::new();
    let quotes = body.lines().flat_map(quotes::from_text).filter(|q| seen.insert(crate::revisions::key(&q.text))).count();
    text_density(body, quotes)
}

fn text_density(text: &str, quotes: usize) -> Density {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:[.,]\d+)*").unwrap());
    const MONTHS: [&str; 12] =
        ["ianuarie", "februarie", "martie", "aprilie", "mai", "iunie", "iulie", "august", "septembrie", "octombrie", "noiembrie", "decembrie"];
    // Years, clock times and dates locate the story; they do not document it.
    let is_figure = |m: &regex::Match| {
        let digits = m.as_str().bytes().filter(u8::is_ascii_digit).count();
        if digits == 4 && m.len() == 4 && (m.as_str().starts_with("19") || m.as_str().starts_with("20")) {
            return false;
        }
        let next = &text[m.end()..];
        if next.starts_with(':') || text[..m.start()].ends_with(':') {
            return false;
        }
        let after: String = next.chars().take(12).collect();
        let after = normalize(&after);
        let month = after.split_whitespace().next().unwrap_or("");
        !(month.len() >= 3 && MONTHS.iter().any(|m| m.starts_with(month)) && (month != "mai" || digits <= 2))
    };
    let head: String = text.chars().take(12_000).collect();
    let institutions = entities("", &head, None).iter().filter(|e| e.kind == EntityType::Institution).count();
    Density {
        words: text.split_whitespace().filter(|w| w.chars().any(char::is_alphabetic)).count(),
        quotes,
        numbers: NUMBER.find_iter(text).filter(is_figure).count(),
        official_sources: institutions + usize::from(normalize(text).contains("comunicat")),
    }
}

// ---------- Who was first ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Badge {
    Clickbait,
    Documentat,
    Scurt,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub article: Article,
    /// "14:12", "20 dec · 23:58" when the story spans midnight, or "Oră neverificată".
    pub time_text: String,
    pub author: Option<String>,
    /// First with a verified time, or within a minute of it (never when only one has it).
    pub is_first: bool,
    /// Delay after the first outlet: "+12 min", "+1 h 05 min", "+2 zile".
    pub lag_text: Option<String>,
    /// The one label worth a pill, and why.
    pub badge: Option<Badge>,
    pub badge_reason: String,
    /// "420 cuv.", once the article's text was read.
    pub word_text: Option<String>,
    /// "3 citate".
    pub quote_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    /// "Acoperit de 5 surse · Primul: Digi24 la 14:12".
    pub summary: String,
    pub rows: Vec<Row>,
}

/// Outlets this close together count as a tie: feeds round to the minute.
const TIE_MS: i64 = 60_000;

/// `densities`: of the texts read so far, by article id.
pub fn compare(articles: &[Article], densities: &HashMap<String, Density>) -> Comparison {
    // A day alone cannot say who was first.
    let time = |a: &Article| a.has_exact_time().then_some(a.published_at);
    let mut seen = HashSet::new();
    let mut sorted: Vec<&Article> = articles.iter().filter(|a| seen.insert(a.id.as_str())).collect();
    sorted.sort_by(|a, b| (time(a).unwrap_or(i64::MAX), &a.id).cmp(&(time(b).unwrap_or(i64::MAX), &b.id)));
    let known: Vec<i64> = sorted.iter().filter_map(|a| time(a)).collect();
    let first = known.first().filter(|_| known.len() >= 2);
    let spans_days = known.iter().any(|t| CalendarDay::containing(*t) != CalendarDay::containing(known[0]));
    let rows: Vec<Row> = sorted
        .into_iter()
        .map(|a| {
            let lag = first.and_then(|start| time(a).map(|t| t - start));
            let is_first = lag.is_some_and(|l| l <= TIE_MS);
            let density = densities.get(&a.id);
            let verdict = clickbait(&a.title);
            let (badge, reason) = match density.map(Density::level) {
                _ if verdict.is_clickbait() => (Some(Badge::Clickbait), verdict.reasons.join("\n")),
                Some(Level::Documented) => (Some(Badge::Documentat), "Text amplu, cu citate, cifre și surse oficiale".into()),
                Some(Level::Brief) => (Some(Badge::Scurt), "Text foarte scurt".into()),
                _ => (None, String::new()),
            };
            Row {
                article: a.clone(),
                time_text: time(a).map_or_else(|| "Oră neverificată".into(), |t| time_text(t, spans_days)),
                author: a.author.as_deref().and_then(normalize_author),
                is_first,
                lag_text: lag.filter(|_| !is_first).map(lag_text),
                badge,
                badge_reason: reason,
                word_text: density.map(|d| format!("{} cuv.", d.words)),
                quote_text: density.filter(|d| d.quotes > 0).map(|d| counted(d.quotes, "citat", "citate")),
            }
        })
        .collect();
    Comparison { summary: summary(&rows), rows }
}

fn time_text(ms: i64, with_day: bool) -> String {
    let clock = to_local(ms).format("%H:%M");
    if !with_day {
        return clock.to_string();
    }
    let day = CalendarDay::containing(ms);
    let year = if day.year == CalendarDay::containing(now_ms()).year { String::new() } else { format!(" {}", day.year) };
    format!("{:02} {}{year} · {clock}", day.day, day.short_month())
}

fn lag_text(ms: i64) -> String {
    let minutes = (ms + 30_000) / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("+{m} min"),
        (h, 0) if h < 24 => format!("+{h} h"),
        (h, m) if h < 24 => format!("+{h} h {m:02} min"),
        (h, _) => format!("+{}", counted((h / 24) as usize, "zi", "zile")),
    }
}

fn summary(rows: &[Row]) -> String {
    let outlets: HashSet<Source> = rows.iter().map(|r| r.article.source).collect();
    let covered = format!("Acoperit de {}", counted(outlets.len(), "sursă", "surse"));
    let first: Vec<&Row> = rows.iter().filter(|r| r.is_first).collect();
    let names: Vec<&str> = first.iter().map(|r| r.article.source.display_name()).collect();
    let who = match names.split_last() {
        None => return covered,
        Some((name, [])) => format!("Primul: {name}"),
        Some((last, others)) => format!("Primii: {} și {last}", others.join(", ")),
    };
    format!("{covered} · {who} la {}", first[0].time_text)
}

impl Comparison {
    /// A chronological table, then each outlet's lead and link.
    pub fn markdown(&self) -> String {
        let cell = |t: &str| escape_markdown(&collapse_whitespace(t)).replace('|', "\\|");
        let mut out = format!(
            "## Cine a dat primul\n\n{}\n\n| Nr. | Redacție | Ora | Diferență | Jurnalist | Titlu |\n| ---: | --- | --- | --- | --- | --- |\n",
            self.summary
        );
        for (i, row) in self.rows.iter().enumerate() {
            let delay = if row.is_first { "Primul" } else { row.lag_text.as_deref().unwrap_or("—") };
            out += &format!(
                "| {} | {} | {} | {delay} | {} | {} |\n",
                i + 1,
                cell(row.article.source.display_name()),
                row.time_text,
                cell(row.author.as_deref().unwrap_or("—")),
                markdown_link(&row.article, None).replace('|', "\\|"),
            );
        }
        for row in &self.rows {
            out += &format!("\n**{}** ({})\n", cell(row.article.source.display_name()), row.time_text);
            if !row.article.summary.is_empty() {
                out += &format!("\n> {}\n", escape_markdown(&collapse_whitespace(&row.article.summary)));
            }
            out += &format!("\n<{}>\n", row.article.url);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::bucharest_time;
    use crate::model::{sample, Precision};

    #[test]
    fn bait_is_flagged() {
        for title in [
            "HALUCINANT! Ce au găsit polițiștii în casa unui pensionar", "BOMBĂ în showbiz! Divorțul anului", "INCREDIBIL ce a făcut un șofer pe autostradă",
            "ȘOCANT: imagini de la nuntă", "Mesaj cutremurător al unei mame", "SENZAȚIONAL! România a uimit lumea", "Nu o să crezi cât costă o cafea la mare",
            "Un gest IREAL pe stadion", "Vezi ce a pățit o turistă în Grecia", "Află cine este bărbatul din imagine", "Ce s-a întâmplat de fapt la petrecerea vedetelor",
            "Motivul incredibil pentru care a fost dat afară", "A făcut anunțul momentului: ce urmează pentru pensionari", "Toți românii trebuie să știe asta despre facturi",
            "S-a întâmplat chiar azi!!! Nimeni nu a reacționat", "Chiar e adevărat?! Decizia luată peste noapte", "Şocant! Ce a mâncat un copil la grădiniţă", "DEVASTATOR pentru familie: vestea primită azi",
        ] {
            let verdict = clickbait(title);
            assert!(verdict.is_clickbait() && !verdict.reasons.is_empty(), "{title}: {verdict:?}");
        }
        assert_eq!(clickbait("ȘOCANT! HALUCINANT! Nu o să crezi! Vezi ce a făcut, toți românii trebuie să știe!!!").score, 100);
    }

    #[test]
    fn news_is_not() {
        for title in [
            "ALERTĂ: Cod roșu de inundații în Bacău și Neamț până la ora 18:00", "BREAKING: Guvernul a adoptat bugetul pe 2027", "EXCLUSIV Digi24: Interviu cu premierul Ilie Bolojan",
            "BOMBĂ din Al Doilea Război Mondial, găsită la Constanța", "Alertă cu bombă la Judecătoria Sectorului 1", "Un cutremur cu magnitudinea 4,2 s-a produs în Vrancea",
            "Cutremur devastator în Turcia: peste 1.000 de morți", "Trump, despre negocieri: „Este incredibil ce au făcut”", "BNR menține dobânda cheie la 6,5%", "ANAF începe controalele la firmele de construcții",
            "Ce se întâmplă cu pensiile de la 1 ianuarie", "Cum se calculează impozitul pe clădiri în 2027", "Simona Halep a câștigat turneul de la Cluj!", "Cine sunt noii miniștri ai Guvernului", "",
        ] {
            let verdict = clickbait(title);
            assert!(!verdict.is_clickbait(), "{title}: {verdict:?}");
        }
    }

    #[test]
    fn short_standard_and_documented_texts() {
        let level = |text: &str| {
            let blocks: Vec<Block> = text.split('\n').map(|t| Block::Paragraph { text: t.into() }).collect();
            let d = text_density(text, quotes::extract(&blocks).len());
            (d.words, d.level(), d.official_sources)
        };
        assert_eq!(level("O știre foarte scurtă.").1, Level::Brief);
        let filler = "Oamenii au așteptat rezultatul anunțat de organizatori pentru că programul fusese schimbat. ".repeat(45);
        assert_eq!((level(&filler).0, level(&filler).1), (540, Level::Standard));
        let documented = level(&format!(
            "{filler}\n„Vom aloca 12,5 miliarde de lei pentru spitale în acest an”, a declarat ministrul Alexandru Rogobete.\nPotrivit unui comunicat al Ministerului Sănătății, 340 de paturi și 1.200 de angajați sunt vizați, adică 14% din total. Curtea de Conturi a verificat 27 de contracte."
        ));
        assert_eq!(documented.1, Level::Documented);
        assert!(documented.2 >= 3);
    }

    #[test]
    fn years_dates_and_clock_times_are_not_figures() {
        assert_eq!(text_density("Pe 12 ianuarie 2027, la ora 18:30, ședința a început.", 0).numbers, 0);
        assert_eq!(text_density("Au fost 34 de răniți și pagube de 1.200.000 de lei, cu 12,5% mai mult.", 0).numbers, 3);
    }

    fn at(source: Source, day: u32, h: u32, m: u32, s: u32, precision: Precision) -> Article {
        let mut a = sample("Guvernul a aprobat bugetul", source, bucharest_time(2026, 12, day, h, m, s).unwrap());
        a.precision = Some(precision);
        a.url = format!("https://{}.ro/stire", source.id());
        a.id = a.url.clone();
        a.summary = "Rezumat.".into();
        a
    }

    fn compared(articles: &[Article]) -> (Vec<Source>, Vec<Option<String>>, Vec<bool>, String) {
        let c = compare(articles, &HashMap::new());
        (
            c.rows.iter().map(|r| r.article.source).collect(),
            c.rows.iter().map(|r| r.lag_text.clone()).collect(),
            c.rows.iter().map(|r| r.is_first).collect(),
            c.summary,
        )
    }

    #[test]
    fn the_earliest_verified_hour_wins() {
        let (sources, lags, first, summary) = compared(&[
            at(Source::Hotnews, 20, 14, 39, 50, Precision::Second),
            at(Source::Agerpres, 20, 12, 0, 0, Precision::Day),
            at(Source::Kanald, 20, 9, 0, 0, Precision::Unknown),
            at(Source::Digi24, 20, 14, 12, 50, Precision::Second),
            at(Source::Protv, 20, 14, 16, 10, Precision::Minute),
        ]);
        assert_eq!(sources, [Source::Digi24, Source::Protv, Source::Hotnews, Source::Agerpres, Source::Kanald]);
        assert_eq!(lags, [None, Some("+3 min".into()), Some("+27 min".into()), None, None]);
        assert_eq!(first, [true, false, false, false, false]);
        assert_eq!(summary, "Acoperit de 5 surse · Primul: Digi24 la 14:12");
    }

    #[test]
    fn a_minute_apart_is_a_tie_and_unknown_hours_never_win() {
        let tied = compared(&[
            at(Source::Digi24, 20, 14, 12, 0, Precision::Second),
            at(Source::Protv, 20, 14, 13, 0, Precision::Second),
            at(Source::Hotnews, 20, 14, 13, 1, Precision::Second),
        ]);
        assert_eq!((tied.2, tied.1[2].as_deref()), (vec![true, true, false], Some("+1 min")));
        assert_eq!(tied.3, "Acoperit de 3 surse · Primii: Digi24 și Știrile ProTV la 14:12");
        let unknown = compared(&[at(Source::Digi24, 20, 14, 12, 0, Precision::Second), at(Source::Agerpres, 20, 12, 0, 0, Precision::Day)]);
        assert_eq!((unknown.2, unknown.3.as_str()), (vec![false, false], "Acoperit de 2 surse"));
    }

    #[test]
    fn a_story_that_crosses_midnight_prints_the_day() {
        let c = compare(
            &[
                at(Source::Digi24, 19, 23, 58, 0, Precision::Second),
                at(Source::Protv, 20, 0, 3, 0, Precision::Second),
                at(Source::Hotnews, 20, 1, 3, 0, Precision::Second),
            ],
            &HashMap::new(),
        );
        let times: Vec<&str> = c.rows.iter().map(|r| r.time_text.as_str()).collect();
        assert_eq!(times, ["19 dec · 23:58", "20 dec · 00:03", "20 dec · 01:03"]);
        assert_eq!(c.rows[2].lag_text.as_deref(), Some("+1 h 05 min"));
    }

    #[test]
    fn labels_and_markdown() {
        let mut protv = at(Source::Protv, 20, 14, 16, 0, Precision::Second);
        (protv.title, protv.author) = ("Buget | vot [live]".into(), Some("Mariana Nica".into()));
        let densities = HashMap::from([(protv.id.clone(), Density { words: 420, quotes: 3, numbers: 8, official_sources: 2 })]);
        let c = compare(&[protv, at(Source::Digi24, 20, 14, 12, 0, Precision::Second)], &densities);
        let row = &c.rows[1];
        assert_eq!((row.badge, row.word_text.as_deref(), row.quote_text.as_deref()), (Some(Badge::Documentat), Some("420 cuv."), Some("3 citate")));
        let markdown = c.markdown();
        assert!(markdown.contains("| 1 | Digi24 | 14:12 | Primul | — | [Guvernul a aprobat bugetul](https://digi24.ro/stire) |"), "{markdown}");
        assert!(markdown.contains("| 2 | Știrile ProTV | 14:16 | +4 min | Mariana Nica | [Buget \\| vot \\[live\\]](https://protv.ro/stire) |"), "{markdown}");
        assert!(markdown.ends_with("**Știrile ProTV** (14:16)\n\n> Rezumat.\n\n<https://protv.ro/stire>\n"), "{markdown}");
    }
}
