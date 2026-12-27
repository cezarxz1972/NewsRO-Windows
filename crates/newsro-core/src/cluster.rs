//! Groups the articles in which different outlets cover the same event.
//!
//! TF-IDF vectors (headline 2.5×, lead 1×) compared by cosine through an inverted index, with what
//! a Romanian news desk would add: shared names and exact figures pull two articles together;
//! different towns, ages, people or kinds of incident push them apart; recurring rubrics (weather
//! codes, exchange rate, horoscope, church calendar) only match on the same day; and the further
//! apart two articles were published, the more alike they must be. Clusters grow from the
//! strongest pair down, and two groups join only when they agree as groups, so one ambiguous
//! headline cannot chain unrelated stories together. (Same engine as the macOS app.)

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use crate::dates::CalendarDay;
use crate::model::{Article, Source};
use crate::ranking::RankingConfig;
use crate::stemmer::{hash, scan, stem_hash};
use crate::text::normalize;

#[derive(Clone, Copy)]
struct Term {
    id: u32,
    in_title: bool,
    is_name: bool,
    /// A name of the headline that is neither a place nor an everyday word.
    is_subject: bool,
    is_common: bool,
    /// Weight in the headline + lead vector, and in the headline-only one.
    full: f32,
    title: f32,
}

/// Recurring pieces that read alike every day.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rubric {
    Weather,
    Horoscope,
    Calendar,
    ExchangeRate,
    Lottery,
    Fuel,
    Guide,
}

#[derive(Default)]
struct Document {
    /// Its terms in `Corpus.terms`, sorted by id.
    terms: Range<usize>,
    has_subject: bool,
    numbers: Vec<(f64, u32)>,
    ages: Vec<f64>,
    /// Sets of small place numbers, one bit each.
    places: u128,
    title_places: u128,
    /// Kinds of incident that exclude each other unless a headline names both.
    incident: u16,
    rubric: Option<Rubric>,
    day: Option<CalendarDay>,
    title_norm: f64,
    full_norm: f64,
    title_weight: f64,
    has_lead: bool,
}

const INCIDENTS: &[(&str, u16)] = &[
    ("accident", 0), ("accidentat", 0), ("coliziune", 0), ("incendiu", 1), ("foc", 1), ("flacari", 1), ("arde", 1),
    ("explozie", 2), ("deflagratie", 2), ("cutremur", 3), ("seism", 3), ("injunghiat", 4), ("crima", 4), ("ucis", 4), ("omor", 4),
    ("impuscat", 4), ("jaf", 5), ("furt", 5), ("furat", 5), ("talhar", 5), ("viol", 6), ("inecat", 7), ("avalansa", 8),
    ("droguri", 9), ("cocaina", 9), ("inundatii", 10), ("viitura", 10), ("greva", 11), ("protest", 11),
];

/// Words so frequent in Romanian headlines that sharing them says little, whatever the corpus.
const COMMON: &str = "
    accident persoane persoana politie politist politisti ancheta anchetatori romania romani roman romanesc bucuresti capitala ministru
    ministerul guvern presedinte premier parlament lege proiect decizie masuri masura situatie problema mort ranit victima barbat
    femeie tanar copil om oameni spital judet localitate oras comuna strada masina autoturism sofer pompieri interventie european europa
    tara tari stat autoritati oficial anunt declaratie mesaj an luna saptamana ora lei euro milioane miliarde mii pret bani
    buget lider partid coalitie alegeri tribunal judecator procuror dosar arestat retinut cercetat acuzat incident atac razboi armata
    meci echipa jucator antrenor campionat victorie film vedeta emisiune gest scandal criza risc pericol alerta avertisment
    elev scoala profesor medic pacient companie firma piata economie crestere scadere nivel record mondial international local national
    sfarsit inceput program cale zona casa familie mama tata fiu fiica sot sotie viata lume grav puternic important major urgent special
    castiga pierde cere vrea trebuie ramane incepe continua primeste ofera face devine revine apare raspuns intrebare motiv
";

/// Towns and counties → county, so "Ploiești" and "Prahova" agree and "Cluj" and "Iași" do not;
/// then countries, with the capitals and adjectives headlines use for them.
const PLACES: &[&[&str]] = &[
    &["alba", "sebes", "aiud", "blaj"], &["arad", "ineu"], &["arges", "pitesti", "mioveni", "campulung"], &["bacau", "onesti", "comanesti"],
    &["bihor", "oradea", "salonta"], &["bistrita", "nasaud"], &["botosani", "dorohoi"], &["brasov", "sinaia", "fagaras", "sacele", "codlea"],
    &["braila"], &["bucuresti", "capitala", "ilfov", "otopeni", "voluntari", "bragadiru"], &["buzau"], &["caras", "resita"], &["calarasi", "oltenita"],
    &["cluj", "napoca", "turda", "floresti", "gherla"], &["constanta", "mangalia", "navodari", "mamaia", "medgidia"], &["covasna", "gheorghe"],
    &["dambovita", "targoviste", "titu"], &["dolj", "craiova", "bailesti"], &["galati", "tecuci"], &["giurgiu"], &["gorj"], &["harghita", "miercurea"],
    &["hunedoara", "deva", "petrosani", "lupeni"], &["ialomita", "slobozia", "urziceni"], &["iasi", "pascani"], &["maramures", "sighet"],
    &["mehedinti", "severin"], &["mures", "reghin", "sighisoara"], &["neamt", "roman"], &["olt", "slatina", "caracal"], &["prahova", "ploiesti", "campina"],
    &["satu"], &["salaj", "zalau"], &["sibiu", "medias"], &["suceava", "falticeni", "radauti"], &["teleorman", "alexandria"],
    &["timis", "timisoara", "lugoj"], &["tulcea"], &["vaslui", "barlad", "husi"], &["valcea", "ramnicu"], &["vrancea", "focsani"],
    &["ucraina", "kiev", "kiiv"], &["rusia", "moscova", "kremlin"], &["turcia", "istanbul", "ankara"], &["spania", "madrid", "barcelona"],
    &["italia", "roma", "milano"], &["franta", "paris"], &["germania", "berlin", "munchen"], &["ungaria", "budapesta"], &["bulgaria", "sofia"],
    &["serbia", "belgrad"], &["polonia", "varsovia"], &["grecia", "atena"], &["israel", "gaza", "ierusalim"], &["iran", "teheran"],
    &["china", "beijing"], &["japonia", "tokyo"], &["india"], &["anglia", "britanie", "londra"], &["austria", "viena"], &["elvetia"],
    &["chisinau"], &["siria"], &["egipt"], &["australia"], &["brazilia"], &["mexic"], &["venezuela"], &["croatia"], &["portugalia", "lisabona"], &["norvegia"], &["danemarca"], &["suedia"], &["olanda"], &["belgia"],
    &["cehia", "praga"], &["slovacia"], &["slovenia"], &["finlanda"], &["irlanda"], &["coreea"], &["liban"], &["irak"], &["canada"],
];

/// Words two desks use for the same thing.
const SYNONYMS: &[(&str, &str)] = &[
    ("seism", "cutremur"), ("foc", "incendiu"), ("flacari", "incendiu"), ("arde", "incendiu"), ("ard", "incendiu"), ("executiv", "guvern"),
    ("american", "sua"), ("camion", "tir"), ("tren", "feroviar"), ("bolid", "autoturism"), ("masina", "autoturism"), ("automobil", "autoturism"),
    ("scumpeste", "crestere"), ("scumpesc", "crestere"), ("scumpire", "crestere"), ("majorare", "crestere"),
    ("ieftineste", "scadere"), ("ieftinire", "scadere"), ("ieftinesc", "scadere"), ("incarcerat", "arestat"), ("politai", "politist"),
    ("agent", "politist"), ("uniunea", "ue"), ("prezident", "presedinte"),
];

const MONTHS: &[&str] =
    &["ianuarie", "februarie", "martie", "aprilie", "iunie", "iulie", "august", "septembrie", "octombrie", "noiembrie", "decembrie"];

struct Vocabulary {
    common: HashSet<u64>,
    places: HashMap<u64, u8>,
    incidents: HashMap<u64, u16>,
    synonyms: HashMap<u64, u64>,
    months: HashSet<u64>,
    age_unit: u64,
}

static VOCABULARY: LazyLock<Vocabulary> = LazyLock::new(|| {
    let mut incidents = HashMap::new();
    for (word, bit) in INCIDENTS {
        incidents.entry(stem_hash(word)).or_insert(1 << bit);
    }
    let mut synonyms = HashMap::new();
    for (word, other) in SYNONYMS {
        synonyms.entry(stem_hash(word)).or_insert(stem_hash(other));
    }
    Vocabulary {
        common: COMMON.split_whitespace().map(stem_hash).collect(),
        places: PLACES.iter().enumerate().flat_map(|(i, names)| names.iter().map(move |n| (stem_hash(n), i as u8))).collect(),
        incidents,
        synonyms,
        months: MONTHS.iter().map(|m| hash(m.as_bytes())).collect(),
        age_unit: stem_hash("ani"),
    }
});

pub fn rubric(title: &str) -> Option<Rubric> {
    let text = format!(" {} ", normalize(title));
    // Phrases at a word start ("zodi" finds "zodiile").
    let has = |phrases: &[&str]| phrases.iter().any(|p| text.match_indices(p).any(|(i, _)| i > 0 && text.as_bytes()[i - 1] == b' '));
    if has(&["horoscop", "zodi"]) {
        return Some(Rubric::Horoscope);
    }
    if has(&["curs valutar", "curs bnr", "cursul bnr", "cursul valutar", "cursul euro", "curs euro"]) {
        return Some(Rubric::ExchangeRate);
    }
    if has(&["loto ", "loteri", "numerele castigatoare", "joker "]) {
        return Some(Rubric::Lottery);
    }
    if has(&["calendar ortodox", "calendar crestin", "sarbatoare ", "cruce rosie", "sfantul zilei", "ce sfant"]) {
        return Some(Rubric::Calendar);
    }
    if has(&["pretul carburantilor", "pret carburanti", "preturi carburanti", "pretul benzinei", "pretul motorinei"]) {
        return Some(Rubric::Fuel);
    }
    if has(&[
        "cod galben", "cod portocaliu", "cod rosu", "vremea ", "prognoza meteo", "prognoza anm", "meteo ", "avertizare meteo", "alerta meteo",
        "avertizari meteo", "cum va fi vremea",
    ]) {
        return Some(Rubric::Weather);
    }
    has(&["program tv", "stirile zilei", "jurnalul de stiri", "revista presei"]).then_some(Rubric::Guide)
}

/// All documents with their weights. Terms sit in one flat array, so comparing two articles is a
/// merge over contiguous memory.
#[derive(Default)]
struct Corpus {
    documents: Vec<Document>,
    terms: Vec<Term>,
    /// Document frequency per term.
    frequency: Vec<u32>,
}

/// Words of the lead that are read.
const LEAD_WORDS: usize = 45;
const HOUR_MS: i64 = 3_600_000;

/// What the tables say about each term, looked up once per distinct word.
#[derive(Default)]
struct Terms {
    ids: HashMap<u64, u32>,
    place: Vec<Option<u8>>,
    incident: Vec<u16>,
    is_common: Vec<bool>,
    /// Written as a name somewhere inside a sentence.
    is_name_somewhere: Vec<bool>,
}

impl Terms {
    fn intern(&mut self, word: u64) -> u32 {
        if let Some(id) = self.ids.get(&word) {
            return *id;
        }
        let v = &*VOCABULARY;
        let shared = v.synonyms.get(&word).copied().unwrap_or(word);
        if let Some(id) = self.ids.get(&shared).copied() {
            self.ids.insert(word, id);
            return id;
        }
        let id = self.place.len() as u32;
        self.ids.insert(word, id);
        self.ids.insert(shared, id);
        self.place.push(v.places.get(&shared).copied());
        self.incident.push(v.incidents.get(&shared).copied().unwrap_or(0));
        self.is_common.push(v.common.contains(&shared));
        self.is_name_somewhere.push(false);
        id
    }
}

fn read(text: &str, in_title: bool, titles_only: bool, known: &mut Terms, document: &mut Document, terms: &mut Vec<Term>, ambiguous: &mut Vec<u32>) {
    let limit = if in_title { 40 } else { LEAD_WORDS };
    let v = &*VOCABULARY;
    let term = |id, is_name| Term { id, in_title, is_name, is_subject: false, is_common: false, full: 0.0, title: 0.0 };
    let mut last_number = None;
    // A sentence-initial capital waiting for its neighbour ("Cristiano" + "Ronaldo").
    let mut pending: Option<(usize, usize)> = None;
    scan(text, limit, |token| {
        if let Some(number) = token.number {
            // Years say nothing about which event it is.
            let is_year = (1900.0..2100.0).contains(&number) && number.fract() == 0.0;
            last_number = (!is_year).then_some(number);
            if titles_only {
                terms.push(term(known.intern(token.id), false));
            }
            return;
        }
        let id = known.intern(token.id);
        if let Some(number) = last_number.take() {
            if token.id == v.age_unit {
                if (1.0..=110.0).contains(&number) {
                    document.ages.push(number);
                }
            } else if !v.months.contains(&token.id) {
                document.numbers.push((number, id));
            }
        }
        if token.is_name {
            known.is_name_somewhere[id as usize] = true;
            if let Some((index, position)) = pending {
                if position + 1 == token.position {
                    terms[index].is_name = true;
                }
            }
        }
        pending = token.is_ambiguous_name.then_some((terms.len(), token.position));
        if token.is_ambiguous_name {
            ambiguous.push(id);
        }
        if let Some(county) = known.place[id as usize].filter(|_| token.is_name || token.is_ambiguous_name) {
            document.places |= 1 << county;
            if in_title {
                document.title_places |= 1 << county;
            }
        }
        if in_title {
            document.incident |= known.incident[id as usize];
        }
        terms.push(term(id, token.is_name));
    });
}

fn corpus(articles: &[&Article], titles_only: bool) -> Corpus {
    let mut corpus = Corpus::default();
    let mut known = Terms::default();
    let mut ambiguous: Vec<(usize, u32)> = Vec::new();
    for (position, article) in articles.iter().enumerate() {
        let mut document = Document::default();
        let mut terms: Vec<Term> = Vec::with_capacity(48);
        let mut unsure = Vec::new();
        read(&article.title, true, titles_only, &mut known, &mut document, &mut terms, &mut unsure);
        if !titles_only {
            document.has_lead = article.summary.len() > 30;
            read(&article.summary, false, false, &mut known, &mut document, &mut terms, &mut unsure);
            document.rubric = rubric(&article.title);
            document.day = document.rubric.map(|_| CalendarDay::containing(article.published_at));
        }
        ambiguous.extend(unsure.into_iter().map(|id| (position, id)));
        // One entry per term, sorted by id for merge joins.
        terms.sort_by_key(|t| t.id);
        let start = corpus.terms.len();
        for term in terms {
            match corpus.terms[start..].last_mut() {
                Some(last) if last.id == term.id => {
                    last.in_title |= term.in_title;
                    last.is_name |= term.is_name;
                }
                _ => corpus.terms.push(term),
            }
        }
        corpus.frequency.resize(known.place.len(), 0);
        for term in &corpus.terms[start..] {
            corpus.frequency[term.id as usize] += 1;
        }
        document.terms = start..corpus.terms.len();
        corpus.documents.push(document);
    }
    // "Meloni ajunge la București": a sentence-initial capital is a name when the word is one elsewhere.
    for (document, id) in ambiguous {
        if known.is_name_somewhere[id as usize] {
            let range = corpus.documents[document].terms.clone();
            if let Some(term) = corpus.terms[range].iter_mut().find(|t| t.id == id) {
                term.is_name = true;
            }
        }
    }
    // A handful of articles is no corpus: frequencies are read as if from a few hundred.
    let n = articles.len().max(250) as f64;
    let idf: Vec<f64> = corpus
        .frequency
        .iter()
        .zip(&known.is_common)
        .map(|(df, common)| {
            let value = ((n + 1.0) / (f64::from(*df) + 0.5)).ln();
            (if *common { value * 0.35 } else { value }).max(0.1)
        })
        .collect();
    for document in &mut corpus.documents {
        let (mut title, mut full, mut sum) = (0.0, 0.0, 0.0);
        for term in &mut corpus.terms[document.terms.clone()] {
            let id = term.id as usize;
            let own = idf[id] * if term.is_name { 1.2 } else { 1.0 };
            let weight = own * if term.in_title { 2.5 } else { 1.0 };
            term.title = own as f32;
            term.full = weight as f32;
            term.is_common = known.is_common[id];
            full += weight * weight;
            if !term.in_title {
                continue;
            }
            title += own * own;
            sum += own;
            if term.is_name && !term.is_common && known.place[id].is_none() {
                term.is_subject = true;
                document.has_subject = true;
            }
        }
        document.title_norm = title.sqrt();
        document.full_norm = full.sqrt();
        document.title_weight = sum;
    }
    corpus
}

/// How surely two articles cover the same event, about 0…1.
fn similarity(a: &Document, b: &Document, terms: &[Term]) -> f64 {
    let (mut title_dot, mut full_dot, mut cross_ab, mut cross_ba) = (0f32, 0f32, 0f32, 0f32);
    // Distinctive shared words that are not names; shared names.
    let (mut topics, mut names, mut shared_title) = (0, 0, 0);
    let mut shares_subject = false;
    let (mut i, mut j) = (a.terms.start, b.terms.start);
    while i < a.terms.end && j < b.terms.end {
        let (x, y) = (terms[i], terms[j]);
        if x.id < y.id {
            i += 1;
            continue;
        }
        if x.id > y.id {
            j += 1;
            continue;
        }
        i += 1;
        j += 1;
        full_dot += x.full * y.full;
        let own = x.title * y.title;
        if x.in_title && y.in_title {
            title_dot += own;
            shared_title += 1;
        }
        if x.in_title {
            cross_ab += own;
        }
        if y.in_title {
            cross_ba += own;
        }
        shares_subject |= x.is_subject || y.is_subject;
        if !(x.in_title || y.in_title) || x.is_common {
            continue;
        }
        if x.is_name || y.is_name {
            names += 1;
        } else {
            topics += 1;
        }
    }
    if full_dot <= 0.0 {
        return 0.0;
    }
    let title = f64::from(title_dot) / (a.title_norm * b.title_norm).max(0.001);
    let full = f64::from(full_dot) / (a.full_norm * b.full_norm).max(0.001);
    // A headline found inside the other article's headline + lead.
    let cross_a = if b.has_lead { f64::from(cross_ab) / (a.title_norm * a.title_norm).max(0.001) } else { 0.0 };
    let cross_b = if a.has_lead { f64::from(cross_ba) / (b.title_norm * b.title_norm).max(0.001) } else { 0.0 };
    let cross = cross_a.max(cross_b).min(1.0);
    let mut score = 0.5 * title + 0.35 * full + 0.15 * cross;
    if !a.has_lead || !b.has_lead {
        score = score.max(0.7 * title + 0.3 * cross).max(0.9 * title);
    }

    // Names and exact figures.
    if names >= 1 && topics >= 1 {
        score += (0.04 * f64::from(names)).min(0.12);
    }
    let shared_numbers = a.numbers.iter().filter(|x| b.numbers.iter().any(|y| y.0 == x.0 && (y.1 == x.1 || x.0 >= 10.0))).count();
    if shared_numbers > 0 && topics + names >= 1 {
        score += (0.06 * shared_numbers as f64).min(0.12);
    }
    let shares_age = a.ages.iter().any(|x| b.ages.contains(x));
    if shares_age {
        score += 0.05;
    }

    // The same person in the news twice is not one story.
    if topics == 0 {
        score *= if names >= 3 { 0.8 } else { 0.55 };
    }
    // One shared word in a headline is a coincidence unless the leads agree.
    if shared_title <= 1 && full < 0.35 {
        score *= 0.75;
    }

    // Contradictions.
    if a.title_places != 0 && b.title_places != 0 && a.title_places & b.title_places == 0 {
        score *= if a.title_places & b.places == 0 && b.title_places & a.places == 0 { 0.45 } else { 0.8 };
    } else if a.places != 0 && b.places != 0 && a.places & b.places == 0 {
        score *= 0.6;
    }
    if !a.ages.is_empty() && !b.ages.is_empty() && !shares_age {
        score *= 0.6;
    }
    if a.incident != 0 && b.incident != 0 && a.incident & b.incident == 0 {
        score *= 0.55;
    }
    // Both headlines name someone (or some body), and neither name appears in the other article.
    if a.has_subject && b.has_subject && !shares_subject {
        score *= 0.72;
    }
    if a.rubric.is_some() && b.rubric.is_some() && a.rubric != b.rubric {
        score *= 0.3;
    }
    score
}

/// The score two articles need, by the time between them; None when they are too far apart.
pub fn required_score(gap_ms: i64, config: &RankingConfig) -> Option<f64> {
    if gap_ms > config.cluster_window_ms {
        return None;
    }
    Some(match gap_ms {
        g if g <= 12 * HOUR_MS => config.cluster_threshold,
        g if g <= 18 * HOUR_MS => config.cluster_threshold + 0.05,
        _ => config.cluster_threshold + 0.17,
    })
}

/// Daily rubrics match only within one Bucharest day and half a day of each other.
fn rubrics_allow(a: &Document, b: &Document, gap_ms: i64) -> bool {
    match (a.rubric, b.rubric) {
        (None, None) => true,
        (Some(_), Some(_)) => a.day == b.day && gap_ms <= 12 * HOUR_MS,
        // A rubric against an ordinary story is judged by its words alone.
        _ => gap_ms <= 12 * HOUR_MS,
    }
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Index groups of `articles` (already deduplicated); articles alone in their story included.
pub fn groups(articles: &[&Article], config: &RankingConfig) -> Vec<Vec<usize>> {
    // Oldest first, so an article only looks back at the ones before it.
    let mut order: Vec<usize> = (0..articles.len()).collect();
    order.sort_by(|&a, &b| articles[a].published_at.cmp(&articles[b].published_at).then_with(|| articles[a].id.cmp(&articles[b].id)));
    let sorted: Vec<&Article> = order.iter().map(|&i| articles[i]).collect();
    let corpus = corpus(&sorted, false);
    let (documents, terms) = (&corpus.documents, &corpus.terms[..]);

    let mut edges: Vec<(usize, usize, f64)> = Vec::new();
    let mut partial = vec![0f32; sorted.len()];
    let mut touched: Vec<usize> = Vec::new();
    // Words in a large share of the articles never nominate a pair on their own.
    let ubiquitous = (sorted.len() / 8).max(40) as u32;
    // Per term, the articles already passed that hold it (the only possible partners).
    let mut holders: Vec<Vec<(usize, f32)>> = vec![Vec::new(); corpus.frequency.len()];
    let mut window_start = 0;
    for (current, article) in sorted.iter().enumerate() {
        while article.published_at - sorted[window_start].published_at > config.cluster_window_ms {
            window_start += 1;
        }
        if article.is_noise {
            continue;
        }
        let document = &documents[current];
        for term in &terms[document.terms.clone()] {
            let df = corpus.frequency[term.id as usize];
            if df <= 1 || df > ubiquitous {
                continue;
            }
            let list = &mut holders[term.id as usize];
            for &(other, weight) in list.iter().rev().take_while(|h| h.0 >= window_start) {
                if partial[other] == 0.0 {
                    touched.push(other);
                }
                partial[other] += term.full * weight;
            }
            list.push((current, term.full));
        }
        for other in touched.drain(..) {
            let dot = std::mem::take(&mut partial[other]);
            let cosine = f64::from(dot) / (document.full_norm * documents[other].full_norm).max(0.001);
            // Too little in common to ever reach the threshold.
            if cosine <= 0.09 || sorted[other].source == article.source {
                continue;
            }
            let gap = article.published_at - sorted[other].published_at;
            let Some(required) = required_score(gap, config).filter(|_| rubrics_allow(document, &documents[other], gap)) else { continue };
            let score = similarity(document, &documents[other], terms);
            if score >= required {
                edges.push((other, current, score));
            }
        }
    }

    // Strongest pairs first; two groups of several articles join only if they agree on average.
    edges.sort_by(|x, y| y.2.total_cmp(&x.2).then_with(|| (x.0, x.1).cmp(&(y.0, y.1))));
    let mut parent: Vec<usize> = (0..sorted.len()).collect();
    let mut members: Vec<Vec<usize>> = (0..sorted.len()).map(|i| vec![i]).collect();
    for (a, b, _) in edges {
        let (left, right) = (find(&mut parent, a), find(&mut parent, b));
        if left == right {
            continue;
        }
        if members[left].len() + members[right].len() > 2 {
            let last = |m: &[usize]| m[m.len().saturating_sub(6)..].to_vec();
            let (xs, ys) = (last(&members[left]), last(&members[right]));
            let total: f64 = xs.iter().flat_map(|&x| ys.iter().map(move |&y| (x, y))).map(|(x, y)| similarity(&documents[x], &documents[y], terms)).sum();
            if total / ((xs.len() * ys.len()) as f64) < config.cluster_threshold * 0.7 {
                continue;
            }
        }
        parent[right] = left;
        let moved = std::mem::take(&mut members[right]);
        members[left].extend(moved);
    }
    members.into_iter().filter(|m| !m.is_empty()).map(|m| m.into_iter().map(|i| order[i]).collect()).collect()
}

/// Indices of `articles` (newest first) to keep: an outlet's near-identical headline is dropped.
pub fn distinct(articles: &[&Article], config: &RankingConfig) -> Vec<usize> {
    let corpus = corpus(articles, true);
    let threshold = config.duplicate_threshold;
    let mut kept = Vec::new();
    let mut by_source: HashMap<Source, Vec<usize>> = HashMap::new();
    for (index, article) in articles.iter().enumerate() {
        let document = &corpus.documents[index];
        let known = by_source.entry(article.source).or_default();
        let is_duplicate = known.iter().any(|&other| {
            let other = &corpus.documents[other];
            let (low, high) = (other.title_weight.min(document.title_weight), other.title_weight.max(document.title_weight));
            high > 0.0 && low >= threshold * high && overlap(other, document, &corpus.terms) >= threshold
        });
        if !is_duplicate {
            kept.push(index);
            known.push(index);
        }
    }
    kept
}

/// Weighted Jaccard of two headlines.
fn overlap(a: &Document, b: &Document, terms: &[Term]) -> f64 {
    let mut shared = 0.0;
    let (mut i, mut j) = (a.terms.start, b.terms.start);
    while i < a.terms.end && j < b.terms.end {
        let (x, y) = (terms[i], terms[j]);
        match x.id.cmp(&y.id) {
            std::cmp::Ordering::Equal => {
                shared += f64::from(x.title.min(y.title));
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    let union = a.title_weight + b.title_weight - shared;
    if union > 0.0 {
        shared / union
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Category;
    use crate::ranking::cluster;

    fn article(title: &str, lead: &str, source: Source, hours_ago: f64, slug: &str) -> Article {
        let url = format!("{}/stiri/{slug}", source.home());
        Article {
            id: url.clone(),
            source,
            title: title.into(),
            summary: lead.into(),
            url,
            image_url: None,
            // Dec 13 2026, 12:00 in Bucharest.
            published_at: 1_797_156_000_000 - (hours_ago * HOUR_MS as f64) as i64,
            category: Category::Actualitate,
            is_noise: false,
            author: None,
            video: false,
            precision: None,
            previous_title: None,
            previous_summary: None,
            content_updated_at: None,
            outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        }
    }

    fn together(p: &(&str, &str, &str, &str, f64)) -> bool {
        let pair = [article(p.0, p.1, Source::Digi24, 1.0 + p.4, "a"), article(p.2, p.3, Source::Protv, 1.0, "b")];
        cluster(&pair, &RankingConfig::default()).len() == 1
    }

    /// The same event, worded by two news desks.
    const SAME: &[(&str, &str, &str, &str, f64)] = &[
        ("Președintele Nicușor Dan a promulgat legea pensiilor magistraților", "", "Nicușor Dan a semnat decretul: legea privind pensiile magistraților, promulgată", "", 1.0),
        ("Cutremur cu magnitudinea 4,2 în Vrancea", "", "Seism de 4,2 grade în zona seismică Vrancea, resimțit la București", "", 1.0),
        ("BNR a menținut dobânda de politică monetară la 6,5%", "", "Banca Națională păstrează dobânda-cheie la 6,5%. Ce spune BNR despre inflație", "", 1.0),
        ("Incendiu puternic la un depozit de anvelope din Ploiești", "", "Prahova: Foc violent la un depozit din Ploiești. Ard anvelope pe o suprafață mare", "", 1.0),
        ("Trei morți după ce un microbuz s-a ciocnit cu un TIR pe DN2, în Buzău", "", "Accident cumplit în Buzău: microbuz lovit de un TIR pe DN2. Trei oameni au murit", "", 1.0),
        ("Guvernul a aprobat majorarea salariului minim la 4.500 de lei", "", "Salariul minim crește la 4.500 lei. Executivul a adoptat hotărârea", "", 1.0),
        ("Simona Halep își anunță retragerea din tenis", "", "Halep se retrage din tenis: „A venit momentul”", "", 1.0),
        ("CCR amână decizia privind reforma pensiilor speciale", "", "Curtea Constituțională a amânat pronunțarea pe pensiile speciale. Noul termen CCR", "", 1.0),
        ("FCSB a învins CFR Cluj cu 2-1 și urcă pe primul loc", "", "CFR Cluj - FCSB 1-2. Campioana urcă pe locul întâi în Superligă", "", 1.0),
        ("Trump amenință UE cu tarife de 50% din ianuarie", "", "Donald Trump anunță tarife vamale de 50% pentru Uniunea Europeană", "", 1.0),
        ("Polițist din Iași, reținut pentru luare de mită", "", "Un polițist din Iași a fost reținut după ce ar fi luat mită de la un șofer", "", 1.0),
        ("Pasagerii unui avion Wizz Air, blocați 10 ore pe aeroportul Otopeni", "", "Haos la Otopeni: 180 de pasageri Wizz Air au așteptat avionul 10 ore", "", 1.0),
        ("Fost ministru al Sănătății, trimis în judecată de DNA pentru abuz în serviciu", "", "DNA l-a trimis în judecată pe un fost ministru al Sănătății. Acuzația: abuz în serviciu", "", 1.0),
        ("Bărbat de 43 de ani, ucis de urs în Harghita", "", "Atac de urs mortal în Harghita. Un bărbat de 43 de ani a murit", "", 1.0),
        ("Zelenski: Ucraina acceptă armistițiul propus de SUA", "", "Ucraina este de acord cu armistițiul american, anunță Volodimir Zelenski", "", 1.0),
        ("Metroul din Drumul Taberei, oprit după o defecțiune", "", "Circulația metroului, întreruptă în Drumul Taberei din cauza unei defecțiuni tehnice", "", 1.0),
        ("Explozie la o fabrică de armament din Serbia", "", "Exploziile de la fabrica de armament din Serbia au rănit zeci de oameni", "", 16.0),
        ("Preţul gazelor creşte de la 1 ianuarie", "ANRE a anunţat că tarifele la gaze vor fi majorate cu 12 la sută pentru consumatorii casnici.", "Gazele se scumpesc de la 1 ianuarie. Anunțul ANRE", "Consumatorii casnici vor plăti tarife mai mari cu 12% la gaze, potrivit ANRE.", 1.0),
        ("Explozie la fabrica de armament din Serbia, zeci de răniți", "", "Serbia: zeci de răniți în explozia de la fabrica de armament", "", 22.0),
    ];

    /// Headlines that share words, places or people but tell different stories.
    const DIFFERENT: &[(&str, &str, &str, &str, f64)] = &[
        ("Cod galben de viscol în Moldova și Muntenia", "", "Cod galben de viscol în Moldova și Muntenia", "", 19.0),
        ("Accident grav la Cluj: doi tineri au murit", "", "Accident grav la Iași: doi tineri au murit", "", 1.0),
        ("Un bărbat din Bacău și-a înjunghiat soția", "", "Un bărbat din Constanța și-a înjunghiat vecinul", "", 1.0),
        ("Incendiu la un bloc din Craiova, 20 de oameni evacuați", "", "Incendiu la un bloc din Brașov, un copil intoxicat", "", 1.0),
        ("Cristiano Ronaldo a marcat de trei ori pentru Al Nassr", "", "Cristiano Ronaldo și-a cumpărat un avion privat", "", 1.0),
        ("Președintele Nicușor Dan, vizită oficială la Paris", "", "Nicușor Dan a trimis legea bugetului la reexaminare", "", 1.0),
        ("Bărbat de 43 de ani, reținut pentru violență domestică", "", "Bărbat de 27 de ani, reținut pentru trafic de droguri", "", 1.0),
        ("Guvernul a aprobat rectificarea bugetară", "", "Guvernul a aprobat strategia pentru energie nucleară", "", 1.0),
        ("Prețul benzinei a scăzut la pompă", "", "Prețul apartamentelor a scăzut în marile orașe", "", 1.0),
        ("Horoscop 13 decembrie: zodia care primește bani", "", "Horoscop 14 decembrie: zodia care primește vești bune", "", 15.0),
        ("Curs valutar BNR 12 decembrie: euro, 5,09 lei", "", "Curs valutar BNR 11 decembrie: euro, 5,08 lei", "", 23.0),
        ("Cutremur în Vrancea, magnitudine 3,1", "", "Cutremur în Turcia, magnitudine 6,1. Clădiri prăbușite", "", 1.0),
        ("DNA: Primarul din Slatina, trimis în judecată", "", "DNA: Fost judecător din Timișoara, trimis în judecată", "", 1.0),
        ("Ministrul Educației anunță schimbări la Bacalaureat", "", "Ministrul Sănătății anunță schimbări la programul de vaccinare", "", 1.0),
        ("Simona Halep revine la turneul de la Cluj", "", "Sorana Cîrstea, eliminată la turneul de la Cluj", "", 1.0),
        ("Sărbătoare 13 decembrie: ce sfinți sunt pomeniți în calendarul ortodox", "", "Sărbătoare 14 decembrie: ce sfinți sunt pomeniți în calendarul ortodox", "", 20.0),
        ("Tren deraiat în Spania, 12 răniți", "", "Tren deraiat la Titu, traficul feroviar este blocat", "", 1.0),
        ("Un elev a fost bătut într-o școală din Galați", "", "Elevii primesc burse mai mari din semestrul al doilea", "", 1.0),
        ("Trump l-a primit pe Netanyahu la Casa Albă", "", "Trump cere scăderea dobânzii de referință", "", 1.0),
    ];

    #[test]
    fn two_outlets_one_event() {
        let missed: Vec<_> = SAME.iter().filter(|p| !together(p)).map(|p| p.0).collect();
        assert!(missed.is_empty(), "{missed:#?}");
    }

    #[test]
    fn look_alike_headlines_about_different_events() {
        let joined: Vec<_> = DIFFERENT.iter().filter(|p| together(p)).map(|p| p.0).collect();
        assert!(joined.is_empty(), "{joined:#?}");
    }

    #[test]
    fn one_ambiguous_headline_does_not_chain_two_stories() {
        let articles = [
            article("Incendiu la un hotel din Mamaia, turiștii au fost evacuați", "", Source::Digi24, 1.0, "1"),
            article("Hotelul din Mamaia a luat foc: turiști evacuați în noapte", "", Source::Protv, 1.0, "2"),
            article("Incendiu la hotel și percheziții la firme de turism din Constanța", "", Source::Observator, 1.0, "3"),
            article("Percheziții la firme de turism din Constanța, prejudiciu de 2 milioane de euro", "", Source::Hotnews, 1.0, "4"),
            article("Prejudiciu de 2 milioane de euro: percheziții la firme de turism", "", Source::Agerpres, 1.0, "5"),
        ];
        let has = |c: &[Article], s| c.iter().any(|a| a.source == s);
        assert!(!cluster(&articles, &RankingConfig::default()).iter().any(|c| has(c, Source::Protv) && has(c, Source::Agerpres)));
    }

    #[test]
    fn further_apart_needs_more_alike() {
        let c = RankingConfig::default();
        let at = |h: i64| required_score(h * HOUR_MS, &c);
        assert!(at(1) < at(14) && at(14) < at(20));
        assert_eq!(at(40), None);
    }

    #[test]
    fn four_hundred_articles_cluster_quickly() {
        let mut articles = Vec::new();
        for i in 0..400 {
            let p = SAME[i % SAME.len()];
            let source = [Source::Digi24, Source::Protv, Source::Hotnews, Source::Agerpres][i % 4];
            articles.push(article(&format!("{} {}", p.0, i * 7 % 90 + 10), p.2, source, (i % 30) as f64, &i.to_string()));
        }
        let start = std::time::Instant::now();
        cluster(&articles, &RankingConfig::default());
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
