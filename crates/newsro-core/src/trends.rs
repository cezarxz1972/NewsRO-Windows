//! "Breaking acum" and "Subiectele zilei": pure, deterministic analysis of stories that are already
//! loaded. No network, no AI, no timers; it runs once after each feed refresh.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::Serialize;

use crate::model::{Article, RankedStory, Source};
use crate::stemmer::stem;
use crate::text::{normalize, STOPWORDS};

const MINUTE_MS: i64 = 60_000;
const SPIKE_WINDOW_MS: i64 = 45 * MINUTE_MS;
const SPIKE_OUTLETS: usize = 4;
const SPIKE_FRESHNESS_MS: i64 = 180 * MINUTE_MS;
const MAXIMUM_SPIKES: usize = 2;
const TOPIC_WINDOW_MS: i64 = 24 * 60 * MINUTE_MS;
const MAXIMUM_TOPICS: usize = 6;
/// A topic must be written about by this many distinct outlets.
const TOPIC_OUTLETS: usize = 2;
/// Clocks of outlets run a little ahead.
const AHEAD_MS: i64 = 5 * MINUTE_MS;

/// A story that many newsrooms published within minutes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakingSpike {
    pub lead: Article,
    /// Another outlet's article, for "Compară".
    pub other: Option<Article>,
    /// Every article id of the cluster (a dismissal survives a change of lead).
    pub article_ids: Vec<String>,
    /// Distinct outlets inside the tightest window, in publication order.
    pub sources: Vec<Source>,
    pub window_start: i64,
    pub window_end: i64,
    /// Newest article of the whole cluster.
    pub latest_update: i64,
}

/// One "Subiectele zilei" pill.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendingTopic {
    /// Folded grouping key ("minister sanatatii").
    pub key: String,
    /// Clean Romanian form as most outlets wrote it ("Ministerul Sănătății").
    pub display: String,
    pub outlet_count: usize,
    /// Articles that mention the topic, newest first.
    pub article_ids: Vec<String>,
}

/// Clusters where at least 4 outlets published within 45 minutes and that were updated in the last
/// 3 hours, strongest first (outlets, then recency); at most two.
pub fn breaking_spikes(stories: &[RankedStory], now: i64) -> Vec<BreakingSpike> {
    let mut spikes: Vec<BreakingSpike> = stories.iter().filter(|s| !s.lead.is_noise).filter_map(|s| spike(s, now)).collect();
    spikes.sort_by(|a, b| {
        (b.sources.len(), b.window_end).cmp(&(a.sources.len(), a.window_end)).then_with(|| a.lead.id.cmp(&b.lead.id))
    });
    spikes.truncate(MAXIMUM_SPIKES);
    spikes
}

fn spike(story: &RankedStory, now: i64) -> Option<BreakingSpike> {
    // Only real publication times count: a dateless listing card says nothing about "when".
    let mut dated: Vec<&Article> = story.all_articles().filter(|a| a.has_exact_time() && a.published_at <= now + AHEAD_MS).collect();
    dated.sort_by(|a, b| (a.published_at, &a.id).cmp(&(b.published_at, &b.id)));
    let latest_update = dated.last()?.published_at;
    if now - latest_update > SPIKE_FRESHNESS_MS {
        return None;
    }
    // The 45-minute window holding the most distinct outlets (latest such window on ties).
    let mut best: Option<(Vec<Source>, i64, i64)> = None;
    let mut lower = 0;
    for upper in 0..dated.len() {
        while dated[upper].published_at - dated[lower].published_at > SPIKE_WINDOW_MS {
            lower += 1;
        }
        let mut seen: Vec<Source> = Vec::new();
        for a in &dated[lower..=upper] {
            if !seen.contains(&a.source) {
                seen.push(a.source);
            }
        }
        if seen.len() >= SPIKE_OUTLETS && best.as_ref().is_none_or(|b| seen.len() >= b.0.len()) {
            best = Some((seen, dated[lower].published_at, dated[upper].published_at));
        }
    }
    let (sources, window_start, window_end) = best?;
    Some(BreakingSpike {
        lead: story.lead.clone(),
        other: story.related.iter().find(|a| a.source != story.lead.source).cloned(),
        article_ids: story.all_articles().map(|a| a.id.clone()).collect(),
        sources,
        window_start,
        window_end,
        latest_update,
    })
}

// ---------- Topics of the day ----------

#[derive(Default)]
struct Tally<'a> {
    outlets: HashMap<Source, usize>,
    articles: Vec<&'a Article>,
    surfaces: HashMap<String, usize>,
    /// Articles that write the word with a capital / in lower case.
    capitalised: usize,
    lowercase: usize,
}

/// The 5–6 dominant topics and names of the last 24 hours, weighted by how many distinct outlets
/// wrote about them (one outlet repeating a word never wins on its own).
pub fn topics<'a>(articles: impl IntoIterator<Item = &'a Article>, now: i64) -> Vec<TrendingTopic> {
    let mut seen = HashSet::new();
    let recent = articles
        .into_iter()
        .filter(|a| !a.is_noise && a.published_at >= now - TOPIC_WINDOW_MS && a.published_at <= now + AHEAD_MS && seen.insert(a.id.as_str()));
    let mut tallies: HashMap<String, Tally> = HashMap::new();
    for article in recent {
        let mut keys: HashMap<String, String> = HashMap::new();
        for chunk in chunks(&article.title).chain(chunks(&article.summary)) {
            for (key, surface) in candidates(chunk) {
                keys.entry(key).or_insert(surface);
            }
        }
        for (key, surface) in keys {
            let tally = tallies.entry(key).or_default();
            *tally.outlets.entry(article.source).or_default() += 1;
            tally.articles.push(article);
            if is_capitalised(&surface) {
                tally.capitalised += 1;
            } else {
                tally.lowercase += 1;
            }
            *tally.surfaces.entry(surface).or_default() += 1;
        }
    }

    // A name, or a known subject. Any other common word ("condițiile", "sezon") is written by every
    // newsroom every day, about unrelated things.
    let mut scored: Vec<(String, Tally)> = tallies
        .into_iter()
        .filter(|(key, t)| t.outlets.len() >= TOPIC_OUTLETS && (key.contains(' ') || SUBJECTS.contains(&stem(key)) || t.lowercase * 5 <= t.capitalised))
        .collect();
    // Articles counted at most 3 per outlet, so a single newsroom cannot inflate a topic.
    let weight = |t: &Tally| t.outlets.values().map(|n| (*n).min(3)).sum::<usize>();
    let words = |key: &str| key.split(' ').count();
    scored.sort_by(|(ak, a), (bk, b)| {
        (b.outlets.len(), weight(b), words(bk)).cmp(&(a.outlets.len(), weight(a), words(ak))).then_with(|| ak.cmp(bk))
    });

    let mut chosen: Vec<(String, Tally)> = Vec::new();
    let mut stems = HashSet::new();
    for (key, tally) in scored {
        if chosen.len() == MAXIMUM_TOPICS {
            break;
        }
        // A word that only appears as part of a chosen phrase ("Banca" in "Banca Națională") or a
        // phrase made of an already chosen word with weaker coverage is the same topic.
        let own: HashSet<&str> = key.split(' ').collect();
        let duplicate = chosen.iter().any(|(other, _)| {
            let other: HashSet<&str> = other.split(' ').collect();
            own.is_subset(&other) || other.is_subset(&own)
        });
        // "Ucraina" and "Ucrainei" are one topic too.
        if !duplicate && stems.insert(stem(&key)) {
            chosen.push((key, tally));
        }
    }
    chosen
        .into_iter()
        .map(|(key, mut tally)| {
            tally.articles.sort_by(|a, b| (b.published_at, &b.id).cmp(&(a.published_at, &a.id)));
            TrendingTopic {
                display: display_form(&tally.surfaces).unwrap_or_else(|| key.clone()),
                key,
                outlet_count: tally.outlets.len(),
                article_ids: tally.articles.iter().map(|a| a.id.clone()).collect(),
            }
        })
        .collect()
}

/// The most common spelling, in the nominative when anyone wrote it that way ("Guvernul", not
/// "Guvernului").
fn display_form(surfaces: &HashMap<String, usize>) -> Option<String> {
    let is_nominative = |s: &str| !["lui", "lor", "ei"].iter().any(|e| fold_word(s).ends_with(e));
    let any = surfaces.keys().any(|s| is_nominative(s));
    surfaces.iter().filter(|(s, _)| !any || is_nominative(s)).max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))).map(|(s, _)| s.clone())
}

/// Sentence-ish chunks: a phrase never spans a colon, dash or full stop.
fn chunks(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| ".:;!?|–—•\n\"„”“()[]".contains(c)).filter(|c| !c.is_empty())
}

/// Single meaningful words plus capitalised multi-word names ("Banca Națională", "Curtea
/// Constituțională"), at most three words long, as (grouping key, words as written).
fn candidates(chunk: &str) -> Vec<(String, String)> {
    let words: Vec<&str> = chunk
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '\'' | '’')))
        .map(|w| w.trim_matches(['-', '\'', '’']))
        .filter(|w| !w.is_empty())
        .collect();
    let mut result: Vec<(String, String)> = Vec::new();
    for word in &words {
        let folded = fold_word(word);
        if is_topic_word(&folded) && (!word.contains('-') || word.split('-').all(is_capitalised)) {
            result.push((group_key(&folded), word.to_string()));
        }
    }
    // Proper names: runs of capitalised, non-filler words.
    let is_name = |w: &&str| {
        let folded = fold_word(w);
        is_capitalised(w) && folded.len() >= 2 && !FILLER.contains(&folded) && !folded.bytes().all(|b| b.is_ascii_digit())
    };
    for run in words.split(|w| !is_name(w)).filter(|r| r.len() >= 2) {
        for length in 2..=run.len().min(3) {
            for slice in run.windows(length) {
                let key: Vec<String> = slice.iter().map(|w| group_key(&fold_word(w))).collect();
                result.push((key.join(" "), slice.join(" ")));
            }
        }
    }
    result
}

fn fold_word(word: &str) -> String {
    normalize(word).replace(' ', "")
}

/// Light Romanian grouping: the definite article and common case endings are folded together
/// ("Guvernul" / "Guvernului" → "guvern"), keeping at least five letters of the stem.
fn group_key(folded: &str) -> String {
    ["ului", "ilor", "elor", "ul", "ua", "ei", "le", "lui"]
        .iter()
        .filter_map(|s| folded.strip_suffix(s))
        .find(|s| s.len() >= 5)
        .unwrap_or(folded)
        .to_string()
}

fn is_topic_word(folded: &str) -> bool {
    // "-ează" is always a verb ("protestează").
    folded.len() >= 4
        && !folded.ends_with("eaza")
        && !FILLER.contains(folded)
        && !folded.bytes().all(|b| b.is_ascii_digit())
        && !GENERIC.contains(&stem(folded))
}

fn is_capitalised(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

/// Common nouns that do name a subject of the day. Compared by stem, so every form counts.
static SUBJECTS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    [
        "buget", "taxe", "impozite", "inflatie", "salarii", "pensii", "preturi", "facturi", "dobanzi", "curs", "bursa", "somaj", "deficit",
        "energie", "gaze", "curent", "petrol", "benzina", "motorina", "carburanti", "locuinte", "chirii", "turism", "agricultura",
        "alegeri", "referendum", "motiune", "coalitie", "reforma", "coruptie", "spionaj", "sanctiuni", "tarife", "migratie",
        "razboi", "armistitiu", "drone", "rachete", "explozie", "atentat", "terorism", "ostatici",
        "inundatii", "cutremur", "incendiu", "viscol", "ninsoare", "zapada", "canicula", "furtuna", "seceta", "avalansa", "uragan", "tornada", "alunecari",
        "accident", "crima", "droguri", "evaziune", "frauda", "perchezitii", "proteste", "protest", "greva",
        "gripa", "vaccin", "vaccinare", "epidemie", "pandemie", "rujeola", "spitale", "medicamente", "cancer",
        "scoli", "bacalaureat", "evaluare", "universitati", "profesori", "autostrada", "metrou", "trenuri", "aeroport",
        "sarbatori", "colinde", "fotbal", "tenis", "olimpiada",
    ]
    .iter()
    .map(|w| stem(w))
    .collect()
});

/// Institutions' and offices' generic words, often written with a capital: a topic only inside a
/// full name ("Banca Națională"), never alone.
static GENERIC: LazyLock<HashSet<String>> = LazyLock::new(|| {
    [
        "minister", "ministru", "ministri", "presedinte", "premier", "primar", "primaria", "prefect", "prefectura", "consiliu", "consilier",
        "national", "nationala", "general", "generala", "european", "europeana", "american", "americana", "rus", "rusi", "ruse", "program", "proiect",
        "casa", "directie", "director", "directorat", "uniune", "comisie", "comitet", "autoritate", "autoritati", "agentie", "inspectorat", "institut",
        "delegatie", "reprezentanti", "domn", "inalt", "calendar", "piata", "capitala", "municipiu", "judet", "judetean", "local",
        "politie", "politia", "politisti", "sindicat", "sindicalisti", "partid", "lider", "sef", "deputat", "senator", "purtator",
        "banca", "tribunal", "judecatorie", "curtea", "palat", "centru", "centrul", "serviciu", "departament", "companie", "societate",
        "drumuri", "transporturi", "statele", "statul", "republica", "sfant", "biserica", "fostul", "fosta", "mesaj", "raport", "acord", "decizie",
        "reuters", "hotnews", "digi", "observator", "agerpres", "mediafax", "facebook", "tiktok", "youtube", "whatsapp",
    ]
    .iter()
    .map(|w| stem(w))
    .collect()
});

/// Romanian function words, verbs of saying and news filler (diacritic-folded): never a topic.
static FILLER: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let more = [
        "romania", "romaniei", "romanii", "romanilor", "roman", "romana", "romane", "romanesc", "romaneasca",
        "astazi", "azi", "maine", "ieri", "acum", "atunci", "inca", "deja", "mereu", "niciodata", "iar",
        "video", "foto", "galerie", "live", "update", "exclusiv", "breaking", "ultima", "urgent", "oficial", "surse",
        "stiri", "stire", "stirea", "stirile", "news", "articol", "presa", "jurnalist", "redactia",
        "anunta", "anuntat", "anuntul", "spune", "spus", "zice", "zis", "afirma", "afirmat", "declara", "declarat",
        "declaratie", "declaratia", "precizat", "precizeaza", "transmis", "transmite", "explicat", "explica",
        "dezvaluie", "dezvaluit", "arata", "aratat", "cere", "cerut", "vrea", "vor", "poate", "trebuie", "devine",
        "dupa", "pentru", "care", "intr", "intro", "intr-o", "intr-un", "dintr-o", "dintr-un", "printr-o", "printr-un",
        "intre", "despre", "catre", "langa", "contra", "impotriva", "privind", "potrivit", "conform", "inclusiv",
        "fara", "decat", "doar", "chiar", "foarte", "mult", "multi", "multe", "putin", "putine", "toti", "toate",
        "acesta", "aceasta", "acestia", "acestea", "acelasi", "aceeasi", "fiecare", "nimeni", "nimic", "ceva", "cineva",
        "unul", "una", "unei", "unui", "unor", "doua", "trei", "patru", "cinci", "sase", "sapte", "opt", "noua", "zece",
        "suta", "sute", "mie", "mii", "milion", "milioane", "miliard", "miliarde", "procent", "procente", "lei", "euro",
        "prima", "primul", "primii", "primele", "ultimul", "ultimii", "ultimele", "noul", "noua", "nou", "noi", "vechi",
        "mare", "mari", "marea", "marele", "mic", "mica", "bun", "buna", "important", "importanta", "grav", "grava",
        "anul", "anului", "ani", "luna", "lunii", "luni", "saptamana", "saptamanii", "ziua", "zilei", "zile", "ora",
        "orei", "ore", "minute", "secunde", "noaptea", "seara", "dimineata", "weekend", "weekendul", "perioada",
        "ianuarie", "februarie", "martie", "aprilie", "mai", "iunie", "iulie", "august", "septembrie", "octombrie",
        "noiembrie", "decembrie", "luni", "marti", "miercuri", "joi", "vineri", "sambata", "duminica",
        "oameni", "oamenii", "persoane", "persoana", "copii", "copiii", "lume", "lumea", "tara", "tarii", "tarile",
        "cazul", "cazuri", "urma", "cauza", "motiv", "motivul", "situatie", "situatia", "lucru", "lucruri", "momentul",
        "parte", "partea", "fel", "felul", "loc", "locul", "timp", "timpul", "viata", "lista", "detalii", "imagini",
        "afla", "aflat", "iata", "cum", "ce", "cine", "unde", "cand", "cat", "cate", "cati", "sunt", "este", "era",
        "fost", "fi", "fiind", "avea", "are", "au", "avut", "face", "facut", "fac", "da", "dat", "luat", "ajuns",
        "venit", "plecat", "ramas", "intrat", "iesit", "pus", "inceput", "incepe", "continua", "urmeaza",
        "the", "and", "for", "with", "from", "this", "that",
    ];
    STOPWORDS.iter().chain(more.iter()).map(|w| fold_word(w)).collect()
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{sample, Precision, ScoreBreakdown};

    const NOW: i64 = 1_797_400_000_000;
    const OUTLETS: [Source; 6] = [Source::Digi24, Source::Hotnews, Source::Protv, Source::Observator, Source::Agerpres, Source::Kanald];

    fn article(title: &str, source: Source, minutes_ago: i64) -> Article {
        let mut a = sample(title, source, NOW - minutes_ago * MINUTE_MS);
        a.id = format!("{}-{minutes_ago}", a.id);
        a
    }

    fn story(articles: Vec<Article>) -> RankedStory {
        RankedStory {
            source_count: articles.len(),
            homepage_rank: None,
            lead: articles[0].clone(),
            related: articles[1..].to_vec(),
            score: 0.0,
            breakdown: ScoreBreakdown { convergence: 0.0, prominence: 0.0, recency: 0.0, noise_penalty: 0.0 },
        }
    }

    /// One article per outlet at the given minutes-ago offsets.
    fn cluster(title: &str, minutes: &[i64]) -> RankedStory {
        story(OUTLETS.iter().zip(minutes).map(|(s, m)| article(title, *s, *m)).collect())
    }

    fn detect(s: RankedStory) -> Vec<BreakingSpike> {
        breaking_spikes(&[s], NOW)
    }

    #[test]
    fn four_outlets_within_45_minutes_are_breaking() {
        let spike = detect(cluster("Cutremur", &[50, 30, 20, 10])).remove(0);
        assert_eq!(spike.sources, OUTLETS[..4]);
        assert_eq!((spike.window_start, spike.window_end), (NOW - 50 * MINUTE_MS, NOW - 10 * MINUTE_MS));
        assert_eq!(detect(cluster("Exact", &[55, 40, 25, 10])).len(), 1);
        // The first report came 5 hours earlier; four more outlets then piled in within 20 minutes.
        assert_eq!(detect(cluster("Târziu", &[300, 40, 30, 25, 20]))[0].sources, OUTLETS[1..5]);
    }

    #[test]
    fn few_slow_old_or_undated_stories_are_not() {
        for minutes in [&[30, 20, 10][..], &[360, 270, 180, 90, 5], &[56, 40, 30, 10], &[250, 240, 230, 220]] {
            assert!(detect(cluster("Nu", minutes)).is_empty(), "{minutes:?}");
        }
        assert!(detect(story((0..5).map(|i| article("Repetat", Source::Digi24, i * 5)).collect())).is_empty());
        let mut undated = cluster("Fără dată", &[30, 20, 10, 5]);
        undated.lead.precision = Some(Precision::Unknown);
        assert!(detect(undated).is_empty());
        let mut promo = cluster("Promo", &[30, 20, 10, 5]);
        promo.lead.is_noise = true;
        assert!(detect(promo).is_empty());
    }

    #[test]
    fn the_strongest_two_come_first() {
        let stories = [cluster("Patru vechi", &[100, 90, 80, 70]), cluster("Patru recent", &[20, 15, 10, 5]), cluster("Cinci", &[60, 50, 40, 30, 20])];
        let titles: Vec<String> = breaking_spikes(&stories, NOW).into_iter().map(|s| s.lead.title).collect();
        assert_eq!(titles, ["Cinci", "Patru recent"]);
    }

    #[test]
    fn filler_never_becomes_a_topic() {
        let filler = "România astăzi VIDEO FOTO Exclusiv știri anunță spune după pentru care într-o";
        let articles: Vec<Article> = OUTLETS.iter().map(|s| article(filler, *s, 10)).collect();
        assert_eq!(topics(&articles, NOW), []);
    }

    #[test]
    fn names_keep_their_romanian_form() {
        let articles = [
            article("Ministerul Sănătății lansează o campanie de vaccinare", Source::Digi24, 30),
            article("Anunț de la Ministerul Sănătății despre gripă", Source::Hotnews, 60),
            article("Ministerului Sanatatii i se cer explicatii", Source::Protv, 90),
            article("Banca Națională păstrează dobânda cheie", Source::Observator, 20),
            article("Ce a decis Banca Națională a României", Source::Agerpres, 40),
            article("Consiliul European se reunește joi", Source::Kanald, 50),
        ];
        let found = topics(&articles, NOW);
        assert_eq!((found[0].key.as_str(), found[0].display.as_str(), found[0].outlet_count), ("minister sanatatii", "Ministerul Sănătății", 3));
        assert_eq!(found[0].article_ids, [articles[0].id.clone(), articles[1].id.clone(), articles[2].id.clone()]);
        assert!(found.iter().any(|t| t.display == "Banca Națională"));
        assert!(!found.iter().any(|t| t.key.contains("european") || t.key == "banca" || t.key == "sanatatii"));
    }

    #[test]
    fn one_outlet_cannot_hijack_the_topics() {
        let mut articles: Vec<Article> = (0..12).map(|i| article(&format!("Horoscop horoscop zodii {i}"), Source::Kanald, i * 10)).collect();
        articles.push(article("Inundații în Moldova, cod roșu", Source::Digi24, 30));
        articles.push(article("Inundațiile afectează zeci de sate", Source::Hotnews, 35));
        articles.push(article("Pompierii intervin după inundații", Source::Protv, 40));
        let found = topics(&articles, NOW);
        assert_eq!((found[0].key.as_str(), found[0].outlet_count), ("inundatii", 3));
        assert!(!found.iter().any(|t| t.key.starts_with("horoscop")));
    }

    #[test]
    fn everyday_words_are_not_topics() {
        let articles = [
            article("Într-un oraș din Ucraina, condițiile de sezon s-au schimbat", Source::Digi24, 10),
            article("Un bărbat a murit într-un accident, în condiții de iarnă", Source::Hotnews, 20),
            article("Consiliul General a votat, într-un final, bugetul Ucrainei", Source::Protv, 30),
            article("Condițiile din plin sezon, în general, sunt bune la Cluj-Napoca", Source::Observator, 40),
            article("Directorul general spune că sezonul e greu, iar bugetul e mic", Source::Agerpres, 50),
            article("Ajutor pentru Ucraina într-un nou sezon la Cluj-Napoca", Source::Kanald, 60),
        ];
        let mut found: Vec<String> = topics(&articles, NOW).into_iter().map(|t| t.display).collect();
        found.sort();
        assert_eq!(found, ["Cluj-Napoca", "Ucraina", "bugetul"]);
    }
}
