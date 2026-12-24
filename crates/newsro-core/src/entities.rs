//! Local recognition of the people, institutions and places an article names: gazetteers plus the
//! way Romanian writes names. No model, no network.
//!
//! Precision first, because a wrong "Dosar" is worse than a missing one: a capital that merely
//! starts a sentence is never a name by itself, a person needs a known given name, a role
//! ("premierul"), "lui" before it or an attribution verb after it, and case forms collapse to the
//! nominative ("Ministerului Sănătății" → "Ministerul Sănătății").

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::stemmer::{stem, ACRONYMS};
use crate::text::{fold, STOPWORDS};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntityType {
    Person,
    Institution,
    Location,
}

impl EntityType {
    pub fn id(self) -> &'static str {
        match self {
            EntityType::Person => "person",
            EntityType::Institution => "institution",
            EntityType::Location => "location",
        }
    }

    pub fn from_id(id: &str) -> Option<EntityType> {
        [EntityType::Person, EntityType::Institution, EntityType::Location].into_iter().find(|t| t.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            EntityType::Person => "Persoană",
            EntityType::Institution => "Instituție",
            EntityType::Location => "Loc",
        }
    }
}

/// A person, institution or place named by an article, in one canonical form.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NamedEntity {
    /// Folded key every spelling and case form shares ("ministerul sanatatii").
    pub norm: String,
    /// Nominative form for display ("Ministerul Sănătății").
    pub display: String,
    #[serde(rename = "type")]
    pub kind: EntityType,
}

impl NamedEntity {
    fn new(display: &str, kind: EntityType) -> NamedEntity {
        NamedEntity { norm: fold(display), display: display.to_string(), kind }
    }
}

// ---------- Gazetteer ----------

/// Institution → the ways it is written (nominative; case endings are handled by stemming).
const INSTITUTIONS: &[(&str, &[&str])] = &[
    ("BNR", &["bnr", "banca nationala", "banca nationala a romaniei"]), ("ANAF", &["anaf", "agentia nationala de administrare fiscala"]),
    ("CCR", &["ccr", "curtea constitutionala", "curtea constitutionala a romaniei"]), ("NATO", &["nato", "alianta nord atlantica"]),
    ("MAE", &["mae", "ministerul afacerilor externe", "ministerul de externe"]), ("CSM", &["csm", "consiliul superior al magistraturii"]),
    ("ANM", &["anm", "administratia nationala de meteorologie"]), ("DNA", &["dna", "directia nationala anticoruptie"]), ("DIICOT", &["diicot"]),
    ("PSD", &["psd", "partidul social democrat"]), ("PNL", &["pnl", "partidul national liberal"]), ("USR", &["usr", "uniunea salvati romania"]),
    ("AUR", &["AUR"]), ("UDMR", &["udmr"]), ("SRI", &["sri", "serviciul roman de informatii"]), ("SIE", &["sie", "serviciul de informatii externe"]),
    ("MApN", &["mapn", "ministerul apararii", "ministerul apararii nationale"]), ("MAI", &["MAI", "ministerul afacerilor interne", "ministerul de interne"]),
    ("ISU", &["isu"]), ("IGSU", &["igsu"]), ("DSU", &["dsu", "departamentul pentru situatii de urgenta"]),
    ("ICCJ", &["iccj", "inalta curte de casatie si justitie", "inalta curte"]), ("CNAIR", &["cnair"]), ("CFR", &["cfr"]), ("FMI", &["fmi", "fondul monetar international"]),
    ("ONU", &["onu", "natiunile unite", "organizatia natiunilor unite"]), ("OMS", &["oms", "organizatia mondiala a sanatatii"]),
    ("Uniunea Europeană", &["ue", "uniunea europeana"]), ("Comisia Europeană", &["comisia europeana"]), ("Parlamentul European", &["parlamentul european"]),
    ("Consiliul European", &["consiliul european"]), ("CJUE", &["cjue", "curtea de justitie a uniunii europene"]), ("CEDO", &["cedo"]),
    ("BCE", &["bce", "banca centrala europeana"]), ("Guvernul", &["guvernul", "guvernul romaniei", "executivul"]),
    ("Parlamentul", &["parlamentul", "parlamentul romaniei"]), ("Senatul", &["senatul", "senatul romaniei"]), ("Camera Deputaților", &["camera deputatilor"]),
    ("CSAT", &["csat", "consiliul suprem de aparare a tarii"]), ("Administrația Prezidențială", &["administratia prezidentiala", "palatul cotroceni"]),
    ("Poliția Română", &["politia romana"]), ("Jandarmeria Română", &["jandarmeria romana", "jandarmeria"]), ("Armata Română", &["armata romana", "armata romaniei"]),
    ("Biserica Ortodoxă Română", &["biserica ortodoxa romana", "bor", "patriarhia romana", "patriarhia"]), ("ANRE", &["anre"]), ("ANPC", &["anpc"]),
    ("CNAS", &["cnas"]), ("INS", &["INS", "institutul national de statistica"]), ("BEC", &["bec", "biroul electoral central"]), ("AEP", &["aep"]),
    ("CNA", &["cna"]), ("Curtea de Conturi", &["curtea de conturi"]), ("Avocatul Poporului", &["avocatul poporului"]), ("Metrorex", &["metrorex"]),
    ("Hidroelectrica", &["hidroelectrica"]), ("Romgaz", &["romgaz"]), ("OMV Petrom", &["omv petrom", "petrom"]), ("Tarom", &["tarom"]),
    ("Casa Albă", &["casa alba"]), ("Kremlin", &["kremlin", "kremlinul"]), ("Pentagon", &["pentagon", "pentagonul"]), ("FBI", &["fbi"]), ("CIA", &["cia"]),
    ("UEFA", &["uefa"]), ("FIFA", &["fifa"]), ("FRF", &["frf", "federatia romana de fotbal"]), ("FCSB", &["fcsb"]), ("CFR Cluj", &["cfr cluj"]),
    ("Rapid", &["rapid bucuresti"]), ("Hamas", &["hamas"]), ("Hezbollah", &["hezbollah"]),
];

/// First words that make an institution together with the capitalized words after them.
const INSTITUTION_HEADS: &[&str] = &[
    "Ministerul", "Primăria", "Prefectura", "Curtea", "Tribunalul", "Judecătoria", "Parchetul", "Spitalul", "Universitatea", "Agenția",
    "Autoritatea", "Direcția", "Inspectoratul", "Institutul", "Comisia", "Consiliul", "Academia", "Compania", "Federația", "Partidul",
    "Penitenciarul", "Institutul", "Facultatea", "Aeroportul", "Opera", "Teatrul", "Banca", "Garda",
];

const LOCATIONS: &[&str] = &[
    "Alba Iulia", "Arad", "Pitești", "Argeș", "Bacău", "Oradea", "Bihor", "Bistrița", "Bistrița-Năsăud", "Botoșani", "Brașov", "Brăila", "București",
    "Buzău", "Caraș-Severin", "Reșița", "Călărași", "Cluj-Napoca", "Cluj", "Constanța", "Covasna", "Sfântu Gheorghe", "Dâmbovița", "Târgoviște",
    "Craiova", "Dolj", "Galați", "Giurgiu", "Gorj", "Târgu Jiu", "Harghita", "Miercurea Ciuc", "Hunedoara", "Deva", "Ialomița", "Slobozia", "Iași",
    "Ilfov", "Maramureș", "Baia Mare", "Mehedinți", "Drobeta-Turnu Severin", "Târgu Mureș", "Mureș", "Neamț", "Piatra Neamț", "Slatina", "Prahova",
    "Ploiești", "Satu Mare", "Sălaj", "Zalău", "Sibiu", "Suceava", "Teleorman", "Timiș", "Timișoara", "Tulcea", "Vaslui", "Bârlad", "Vâlcea",
    "Râmnicu Vâlcea", "Vrancea", "Focșani", "Otopeni", "Mamaia", "Mangalia", "Sinaia", "Predeal", "Poiana Brașov", "Delta Dunării", "Marea Neagră",
    "Dunărea", "Valea Prahovei", "Transfăgărășan", "Moldova", "Muntenia", "Oltenia", "Dobrogea", "Transilvania", "Banat", "Bucovina",
    "România", "Ucraina", "Kiev", "Harkov", "Odesa", "Crimeea", "Donețk", "Rusia", "Moscova", "Belarus", "Chișinău", "Transnistria", "Bulgaria", "Sofia",
    "Ungaria", "Budapesta", "Serbia", "Belgrad", "Croația", "Slovenia", "Slovacia", "Cehia", "Praga", "Polonia", "Varșovia", "Germania", "Berlin",
    "München", "Austria", "Viena", "Elveția", "Franța", "Paris", "Italia", "Roma", "Milano", "Spania", "Madrid", "Barcelona", "Portugalia", "Lisabona",
    "Belgia", "Bruxelles", "Olanda", "Amsterdam", "Danemarca", "Groenlanda", "Suedia", "Norvegia", "Finlanda", "Estonia", "Letonia", "Lituania",
    "Irlanda", "Londra", "Grecia", "Atena", "Turcia", "Ankara", "Istanbul", "Cipru", "Israel", "Ierusalim", "Gaza", "Palestina", "Liban", "Siria",
    "Irak", "Iran", "Teheran", "Arabia Saudită", "Qatar", "Dubai", "Egipt", "China", "Beijing", "Taiwan", "Japonia", "Tokyo", "Coreea de Nord",
    "Coreea de Sud", "India", "Pakistan", "Afganistan", "Australia", "Canada", "Mexic", "Brazilia", "Argentina", "Venezuela", "Cuba", "Washington",
    "New York", "California", "Florida", "Texas", "Africa", "Asia", "Strasbourg", "Davos", "Geneva", "Haga", "Republica Moldova",
];

/// Places with spellings beyond their own name.
const LOCATION_FORMS: &[(&str, &[&str])] = &[
    ("SUA", &["sua", "statele unite", "statele unite ale americii"]), ("Marea Britanie", &["marea britanie", "regatul unit"]),
    ("București", &["capitala"]), ("Emiratele Arabe Unite", &["emiratele arabe unite"]), ("Europa", &["europa"]),
];

/// Given names (folded): what tells "Ilie Bolojan" from "Valea Lungă".
const GIVEN_NAMES: &str = "
    adelina adina adrian adriana agnes alain albert alberto alessandro alex alexandra alexandre alexandru alexei alfred ali alin alina alice
    amalia ana anamaria anastasia anca anda andra andre andreea andrea andrei andrew angela angelina anita anna anne annalena anthony anton antonela
    antonia antonio antony arthur aurel aurelia aurora barack barbara barbu bashar beatrice ben benjamin bernard bianca bill bob bogdan
    boris brad brigitte bruno calin camelia camila carla carlos carmen carol carolina catalin catalina catherine cecilia celine cesar charles charlie chris
    christian christine christopher ciprian claudia claudiu clara constantin corina cornel cornelia corneliu cosmin costel costin cristi cristian
    cristiana cristiano cristina cyril dacian damian dan dana daniel daniela daria darius david debora delia demi denis denisa diana diego dimitri dmitri dmitro
    dinu dominic dominique donald dorel dorin dorina doru dragos dumitru ecaterina edi edmond eduard edward elena elon eliza elisabeta elisabeth ella elvira
    emanuel emil emilia emily emma emmanuel enrique erdogan eric erik ernest eugen eugenia eva evelina felicia felix filip florentin florentina
    florian florica florin florina francis francisc francisco franck francois frank friedrich fulvia gabriel gabriela gavril gelu george georges georgeta georgia
    georgiana gerard gerhard gheorghe ghita gica gigi gina giorgia giorgio giovanni giuseppe grigore guy hakan harry helmut henri henry herman horatiu
    horia hugo ian ianis iancu ibrahim igor ileana ilie ilinca ilona ina ines ioan ioana ion ionel ionela ionut irina iulia iulian iuliana iuliu ivan ivo
    jack jacques jake james jan jane janet jannik jason javier jd jean jeff jennifer jens jeremy jerome jessica jim jimmy joao joe johann johannes john johnny
    jonathan jordan jorge jose josep joseph josh juan jude julia julian julien jurgen justin kaja kamala karim karina karl karol kate katherine keir kelemen kelly
    ken kevin kim klaus kristina kylian lamine larisa larry laszlo laura laurent laurentiu lavinia lavrov lee leonard leonardo leonid leontin lia
    liana lidia ligia lilia liliana lindsey lionel lisa liviu livia lorena louis luca lucas lucia lucian luciana ludovic luis luiza luka luminita lula
    madalin madalina magda magdalena maia mahmoud manuel mara marc marcel marcela marco marcos margareta maria marian mariana marie marin marina marine marinel
    mario marius mark marko markus marta martin mary masoud mateo matei matteo matthias maurice max maxim mel melania melinda melissa mette mia michael michel
    michelle miguel mihaela mihai mihail mihnea mike mikhail milan minodora mircea mirela miron miruna mitica mohamed mohammad mohammed monica
    moritz mugur nadia narcis narendra natalia neculai nelu nic nicolae nicolas nicoleta nicu nicusor nigel nikol nikolai noah norbert octav octavian olaf oana
    oleg oleksandr olga olivia olivier olaf olimpia oliver oprea oscar otilia ovidiu ozempic pablo pam patricia patrick paul paula pavel pedro peter petra petre petrisor
    petru petrica philip phil pierre pietro radoslaw radu rafael raluca ramona rareș rares raul razvan rebeca recep remus renate ricardo richard rishi robert
    roberta roberto rodica rodrigo roger roland roman romeo ronald rose roxana ruben rudolf ruxandra ryan sabin sabina samuel sanda sanna sandra sara sarah scott
    sebastian serban serena sergei serghei sergiu sergio sean silvia silviu simion simon simona sorana sorin sorina stefan stefania stelian stephen steve steven
    stoian susan svetlana sylvester taylor tatiana teodor teodora teodorescu theodor theresa thierry thomas tiberiu tim timothy titus tom tony toma traian tudor ursula
    valentin valentina valer valeria valeriu valeriy vali vasile vasilica veronica victor victoria viktor vincent viorel viorica virgil virginia vitali vlad vladimir
    vladut volodimir volodymyr walter warren william xi yair yann yoav yulia zoe zlatan ștefan
";

/// Words written before a name that are not part of it.
const ROLES: &str = "
    președintele premierul vicepremierul ministrul ministra primarul senatorul senatoarea deputatul deputata generalul colonelul comisarul procurorul procuroarea
    judecătorul judecătoarea avocatul doctorul medicul profesorul actorul actrița cântărețul cântăreața artistul artista antrenorul fotbalistul jucătorul
    tenismena sportiva regele regina prințul prințesa cancelarul liderul fostul fosta europarlamentarul prefectul secretarul directorul șeful patronul
    omul candidatul candidata jurnalistul jurnalista prezentatorul prezentatoarea vedeta analistul economistul guvernatorul purtătorul scriitorul
    regizorul consilierul consiliera ambasadorul episcopul patriarhul preotul influencerul interlopul milionarul miliardarul inculpatul
";

/// People known by one name in headlines (folded) → full name.
const KNOWN_FIGURES: &[(&str, &str)] = &[
    ("trump", "Donald Trump"), ("putin", "Vladimir Putin"), ("zelenski", "Volodimir Zelenski"), ("zelensky", "Volodimir Zelenski"),
    ("zelenskyi", "Volodimir Zelenski"), ("macron", "Emmanuel Macron"), ("meloni", "Giorgia Meloni"), ("netanyahu", "Benjamin Netanyahu"),
    ("erdogan", "Recep Tayyip Erdogan"), ("bolojan", "Ilie Bolojan"), ("ciolacu", "Marcel Ciolacu"), ("iohannis", "Klaus Iohannis"),
    ("basescu", "Traian Băsescu"), ("ciuca", "Nicolae Ciucă"), ("halep", "Simona Halep"), ("musk", "Elon Musk"), ("merz", "Friedrich Merz"), ("starmer", "Keir Starmer"),
    ("isarescu", "Mugur Isărescu"), ("grindeanu", "Sorin Grindeanu"), ("lavrov", "Serghei Lavrov"), ("zelenska", "Olena Zelenska"), ("rubio", "Marco Rubio"),
];

/// Full names written differently by different outlets (folded) → one form.
const PERSON_ALIASES: &[(&str, &str)] = &[
    ("volodymyr zelensky", "Volodimir Zelenski"), ("volodimir zelensky", "Volodimir Zelenski"), ("volodymyr zelenski", "Volodimir Zelenski"),
    ("volodymyr zelenskyy", "Volodimir Zelenski"), ("vladimir zelenski", "Volodimir Zelenski"), ("recep erdogan", "Recep Tayyip Erdogan"),
    ("benjamin netaniahu", "Benjamin Netanyahu"), ("sergei lavrov", "Serghei Lavrov"),
];

struct Entry {
    entity: NamedEntity,
    /// Written in capitals only: "AUR" the party, not "aur" the metal.
    needs_capitals: bool,
    /// Number of words.
    length: usize,
}

struct Gazetteer {
    /// By stemmed words joined by a space.
    phrases: HashMap<String, Entry>,
    /// First words of a phrase, to skip the lookup for every other word.
    phrase_starts: HashSet<String>,
    heads: HashMap<String, &'static str>,
    given_names: HashSet<String>,
    roles: HashSet<String>,
    figures: HashMap<&'static str, &'static str>,
    aliases: HashMap<&'static str, &'static str>,
}

const MAXIMUM_PHRASE: usize = 7;

fn stem_words(folded: &str) -> String {
    folded.split(' ').filter(|w| !w.is_empty()).map(stem).collect::<Vec<_>>().join(" ")
}

fn is_upper(text: &str) -> bool {
    !text.is_empty() && text.chars().all(char::is_uppercase)
}

static GAZETTEER: LazyLock<Gazetteer> = LazyLock::new(|| {
    let mut phrases: HashMap<String, Entry> = HashMap::new();
    let mut add = |display: &str, form: &str, kind: EntityType| {
        let folded = fold(form);
        phrases.entry(stem_words(&folded)).or_insert_with(|| Entry {
            entity: NamedEntity::new(display, kind),
            needs_capitals: form.len() > 1 && is_upper(form),
            length: folded.split(' ').count(),
        });
    };
    for (display, forms) in INSTITUTIONS {
        forms.iter().for_each(|f| add(display, f, EntityType::Institution));
    }
    LOCATIONS.iter().for_each(|l| add(l, l, EntityType::Location));
    for (display, forms) in LOCATION_FORMS {
        forms.iter().for_each(|f| add(display, f, EntityType::Location));
    }
    Gazetteer {
        phrase_starts: phrases.keys().filter_map(|k| k.split(' ').next().map(str::to_string)).collect(),
        phrases,
        heads: INSTITUTION_HEADS.iter().map(|h| (stem(h), *h)).collect(),
        given_names: GIVEN_NAMES.split_whitespace().map(str::to_string).collect(),
        roles: ROLES.split_whitespace().map(stem).collect(),
        figures: KNOWN_FIGURES.iter().copied().collect(),
        aliases: PERSON_ALIASES.iter().copied().collect(),
    }
});

/// Two spellings with the same key name the same institution or place.
pub fn phrase_key(folded: &str) -> String {
    stem_words(folded)
}

// ---------- Extraction ----------

/// Most entities kept per article, most mentioned first.
const LIMIT: usize = 20;
/// Body text read (characters): the names that matter come early.
const BODY_LIMIT: usize = 12_000;

struct Tally {
    entity: NamedEntity,
    score: f64,
    order: usize,
}

/// Entities of an article, the most prominent first (headline, then lead, then body mentions). A
/// name found only in the body must appear there twice.
pub fn entities(title: &str, summary: &str, body: Option<&str>) -> Vec<NamedEntity> {
    let body: String = body.unwrap_or("").chars().take(BODY_LIMIT).collect();
    let parts: Vec<(Vec<Word>, f64)> = [(title, 3.0), (summary, 1.5), (&body, 0.5)].into_iter().map(|(t, w)| (words(t), w)).collect();
    // Words the article also writes in lower case are ordinary words, not names.
    let lowercase: HashSet<&str> = parts.iter().flat_map(|p| &p.0).filter(|w| !w.is_capital).map(|w| w.folded.as_str()).collect();
    let mut tally: HashMap<String, Tally> = HashMap::new();
    for (list, weight) in &parts {
        for entity in find(list, &lowercase) {
            let order = tally.len();
            tally.entry(entity.norm.clone()).or_insert(Tally { entity, score: 0.0, order }).score += weight;
        }
    }
    // A surname alone is the person already named in full in the same article.
    let mut lone: Vec<(usize, String)> =
        tally.iter().filter(|(n, t)| t.entity.kind == EntityType::Person && !n.contains(' ')).map(|(n, t)| (t.order, n.clone())).collect();
    lone.sort();
    for (_, norm) in lone {
        let suffix = format!(" {norm}");
        let full: Vec<String> = tally.iter().filter(|(n, t)| t.entity.kind == EntityType::Person && n.ends_with(&suffix)).map(|(n, _)| n.clone()).collect();
        if full.len() > 1 {
            continue;
        }
        let Some(item) = tally.remove(&norm) else { continue };
        if let Some(target) = full.first().and_then(|n| tally.get_mut(n)) {
            target.score += item.score;
        } else if let Some(figure) = GAZETTEER.figures.get(norm.as_str()) {
            let entity = NamedEntity::new(figure, EntityType::Person);
            tally.entry(entity.norm.clone()).or_insert(Tally { entity, score: 0.0, order: item.order }).score += item.score;
        }
    }
    let mut found: Vec<Tally> = tally.into_values().filter(|t| t.score >= 1.0).collect();
    found.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.order.cmp(&b.order)));
    found.into_iter().take(LIMIT).map(|t| t.entity).collect()
}

struct Word {
    text: String,
    folded: String,
    stem: String,
    is_capital: bool,
    is_all_caps: bool,
    starts_sentence: bool,
    /// Punctuation right after it: a name never continues across it.
    is_boundary: bool,
}

fn modern_diacritics(text: &str) -> String {
    text.replace('ş', "ș").replace('ţ', "ț").replace('Ş', "Ș").replace('Ţ', "Ț")
}

fn words(text: &str) -> Vec<Word> {
    let mut result: Vec<Word> = Vec::new();
    let mut current = String::new();
    let mut starts_sentence = true;
    let mut flush = |current: &mut String, boundary: bool, sentence_end: bool| {
        let trimmed = std::mem::take(current);
        let trimmed = trimmed.trim_matches(['-', '\'', '’']);
        let folded = fold(trimmed);
        if !folded.is_empty() {
            let mut letters = trimmed.chars().filter(|c| c.is_alphabetic()).peekable();
            let count = letters.clone().count();
            result.push(Word {
                text: modern_diacritics(trimmed),
                stem: stem_words(&folded),
                folded,
                is_capital: trimmed.chars().next().is_some_and(char::is_uppercase),
                is_all_caps: count > 1 && letters.all(char::is_uppercase),
                starts_sentence,
                is_boundary: boundary,
            });
            starts_sentence = false;
        } else if boundary {
            if let Some(last) = result.last_mut() {
                last.is_boundary = true;
            }
        }
        if sentence_end {
            starts_sentence = true;
        }
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || matches!(c, '-' | '’' | '\'') {
            current.push(c);
        } else if c == '.' {
            // "J.D. Vance", "Nicolae I. Popescu": an initial does not end the sentence.
            let is_initial = current.chars().count() == 1 && current.chars().all(char::is_uppercase) && chars.peek().is_some_and(|n| *n != '\n');
            flush(&mut current, !is_initial, !is_initial);
        } else {
            flush(&mut current, !c.is_whitespace() || c == '\n', "!?:;|„”“\"«»–—…\n•(".contains(c));
        }
    }
    flush(&mut current, true, true);
    result
}

fn find(words: &[Word], lowercase: &HashSet<&str>) -> Vec<NamedEntity> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if !words[i].is_capital && !words[i].is_all_caps {
            i += 1;
        } else if let Some((entity, length)) = phrase(words, i).or_else(|| institution(words, i)) {
            found.push(entity);
            i += length;
        } else if let Some((entity, length)) = person(words, i, lowercase) {
            found.extend(entity);
            i += length;
        } else {
            i += 1;
        }
    }
    found
}

/// The longest gazetteer entry starting here.
fn phrase(words: &[Word], start: usize) -> Option<(NamedEntity, usize)> {
    let g = &*GAZETTEER;
    if !g.phrase_starts.contains(words[start].stem.split(' ').next()?) {
        return None;
    }
    let mut key = String::new();
    let mut best = None;
    for (offset, word) in words[start..].iter().take(MAXIMUM_PHRASE).enumerate() {
        if offset > 0 {
            if words[start + offset - 1].is_boundary {
                break;
            }
            key.push(' ');
        }
        key.push_str(&word.stem);
        let Some(entry) = g.phrases.get(&key) else { continue };
        // "AUR" the party is written in capitals; "BNR-ului" keeps its capitals before the hyphen.
        if entry.needs_capitals && !word.is_all_caps {
            continue;
        }
        // A one-word institution ("Senatul", "Guvernul") at a sentence start is still it, but a
        // short acronym must look like one.
        let looks_like_acronym = is_upper(&word.text.chars().take(2).collect::<String>());
        if entry.length == 1 && entry.entity.kind == EntityType::Institution && is_upper(&entry.entity.display) && !looks_like_acronym {
            continue;
        }
        best = Some((entry.entity.clone(), offset + 1));
    }
    best.or_else(|| acronym_with_ending(&words[start]))
}

/// "BNR-ul", "ANAF-ului": the acronym before the hyphen.
fn acronym_with_ending(word: &Word) -> Option<(NamedEntity, usize)> {
    let (head, tail) = word.text.split_once('-')?;
    if head.chars().count() < 2 || !is_upper(head) || !tail.chars().all(char::is_lowercase) {
        return None;
    }
    GAZETTEER.phrases.get(&stem(head)).map(|e| (e.entity.clone(), 1))
}

/// "Ministerului Sănătății", "Spitalul Județean Constanța": a known first word and what follows it.
fn institution(words: &[Word], start: usize) -> Option<(NamedEntity, usize)> {
    let head = *GAZETTEER.heads.get(&words[start].stem)?;
    // Only the definite singular is one institution ("Spitalele din țară" is not).
    if words[start].is_all_caps || !is_singular_definite(&words[start].folded, head) {
        return None;
    }
    let mut end = start;
    let mut cursor = start + 1;
    while cursor < words.len() && cursor - start <= 6 && !words[cursor - 1].is_boundary {
        if words[cursor].is_capital {
            end = cursor;
        } else if !["de", "a", "al", "ai", "ale", "si", "pentru", "din", "pe"].contains(&words[cursor].folded.as_str()) {
            break;
        }
        cursor += 1;
    }
    if end == start {
        return None;
    }
    // "Consiliul Județean a respins" ends at the last capital, connectors after it are dropped.
    let rest: Vec<&str> = words[start + 1..=end].iter().map(|w| w.text.as_str()).collect();
    let entity = NamedEntity::new(&format!("{head} {}", rest.join(" ")), EntityType::Institution);
    let known = GAZETTEER.phrases.get(&stem_words(&entity.norm)).map(|e| e.entity.clone());
    Some((known.unwrap_or(entity), end - start + 1))
}

fn is_singular_definite(folded: &str, head: &str) -> bool {
    let base = fold(head);
    // masculine "ministerul / ministerului"; feminine "curtea / curții", "primăria / primăriei".
    match base.strip_suffix('l').filter(|b| b.ends_with('u')) {
        Some(b) => folded == base || folded.strip_prefix(b) == Some("lui"),
        None => folded == base || (folded.ends_with('i') && !folded.ends_with("ri")),
    }
}

/// Two to four capitalized words that evidence says are a person, and how many words they take;
/// no entity and one word to skip when they are something else.
fn person(words: &[Word], start: usize, lowercase: &HashSet<&str>) -> Option<(Option<NamedEntity>, usize)> {
    const PARTICLES: &[&str] = &["de", "van", "von", "der", "bin", "al", "ben", "da", "di", "la", "le"];
    let g = &*GAZETTEER;
    let is_given = |w: &str| g.given_names.contains(w);
    let is_particle = |w: &Word| PARTICLES.contains(&w.folded.as_str());
    let mut begin = start;
    // "Premierul Ilie Bolojan", "Fostul Ministru X": the role is evidence, not part of the name.
    let mut has_role = begin > 0 && !words[begin - 1].is_boundary && (g.roles.contains(&words[begin - 1].stem) || words[begin - 1].folded == "lui");
    while begin < words.len() && words[begin].is_capital && g.roles.contains(&words[begin].stem) && !is_given(&words[begin].folded) {
        if words[begin].is_boundary {
            return Some((None, begin - start + 1));
        }
        begin += 1;
        has_role = true;
    }
    if begin >= words.len() || !words[begin].is_capital {
        return (begin > start).then_some((None, begin - start));
    }
    let mut end = begin;
    while !words[end].is_boundary && end + 1 < words.len() && end - begin < 5 {
        let next = &words[end + 1];
        if next.is_capital && !is_acronym(next) && !g.phrases.contains_key(&next.stem) && !g.heads.contains_key(&next.stem) {
            end += 1;
        } else if is_particle(next) && (next.folded.len() > 2 || next.folded == "al") && !next.is_boundary && is_given(&words[begin].folded) {
            // "Ursula von der Leyen": one or two particles, then the name goes on.
            let mut after = end + 2;
            if after < words.len() && is_particle(&words[after]) && !words[after].is_capital && !words[after].is_boundary {
                after += 1;
            }
            if after >= words.len() || !words[after].is_capital {
                break;
            }
            end = after;
        } else {
            break;
        }
    }
    // A sentence start with an ordinary word before the name: "Astăzi Ilie Bolojan".
    if words[begin].starts_sentence && end > begin && !is_given(&words[begin].folded) && is_given(&words[begin + 1].folded) {
        begin += 1;
    }
    let length = end - start + 1;
    let run = &words[begin..=end];
    if let [word] = run {
        // A lone surname is kept only as a reference to a full name (collapsed by the caller).
        let is_figure = g.figures.contains_key(word.folded.as_str());
        let is_name = word.folded.len() >= 4
            && !is_acronym(word)
            && (!word.starts_sentence || is_figure)
            && !lowercase.contains(word.folded.as_str())
            && !STOPWORDS.contains(word.folded.as_str())
            && (!is_given(&word.folded) || is_figure);
        if !is_name {
            return Some((None, 1));
        }
        return Some((Some(NamedEntity { norm: word.folded.clone(), display: word.text.clone(), kind: EntityType::Person }), length));
    }
    if run.len() > 6 || !run.iter().all(|w| w.text.chars().any(char::is_alphabetic) && !w.text.chars().any(char::is_numeric)) {
        return Some((None, 1));
    }
    let is_known = is_given(run[0].folded.split(' ').next().unwrap_or(""));
    let is_attributed = run.len() == 2
        && !words[end].is_boundary
        && words.get(end + 1).is_some_and(|w| ["a", "declara", "spune", "afirma", "precizeaza"].contains(&w.folded.as_str()))
        && !words[begin].starts_sentence
        && !run.iter().any(|w| lowercase.contains(w.folded.as_str()) || STOPWORDS.contains(w.folded.as_str()));
    if !is_known && !has_role && !is_attributed {
        return Some((None, 1));
    }
    // "Sfântul Ion", "Maria Mea": every word after the given name must not be an ordinary one.
    if run[1..].iter().any(|w| STOPWORDS.contains(w.folded.as_str()) && !["dan", "mare"].contains(&w.folded.as_str()) && w.folded.len() > 2) {
        return Some((None, 1));
    }
    let display: Vec<String> = run.iter().map(|w| if w.is_all_caps && w.text.chars().count() > 3 { capitalized(&w.text) } else { w.text.clone() }).collect();
    let entity = NamedEntity::new(&display.join(" "), EntityType::Person);
    let alias = g.aliases.get(entity.norm.as_str()).map(|a| NamedEntity::new(a, EntityType::Person));
    Some((Some(alias.unwrap_or(entity)), length))
}

fn capitalized(word: &str) -> String {
    let mut start = true;
    word.chars()
        .flat_map(|c| {
            let first = std::mem::replace(&mut start, !c.is_alphabetic());
            if first { c.to_string() } else { c.to_lowercase().to_string() }.chars().collect::<Vec<_>>()
        })
        .collect()
}

fn is_acronym(word: &Word) -> bool {
    word.is_all_caps && word.text.chars().count() <= 5 && ACRONYMS.contains(&word.folded.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(title: &str) -> Vec<String> {
        entities(title, "", None).into_iter().map(|e| e.display).collect()
    }

    #[test]
    fn people_institutions_and_places_of_headlines() {
        for (title, expected) in [
            ("Premierul Ilie Bolojan a anunțat măsurile Guvernului la București", &["Ilie Bolojan", "Guvernul", "București"][..]),
            ("Ministerul Sănătății trimite echipe la Spitalul Județean Constanța", &["Ministerul Sănătății", "Spitalul Județean Constanța"]),
            ("Decizia CCR, criticată de Nicușor Dan: „E greu de înțeles”", &["CCR", "Nicușor Dan"]),
            ("Ursula von der Leyen, întâlnire cu Volodimir Zelenski la Kiev", &["Ursula von der Leyen", "Volodimir Zelenski", "Kiev"]),
            ("BNR-ul menține dobânda. Mugur Isărescu, explicații", &["BNR", "Mugur Isărescu"]),
            ("AUR și PSD, negocieri în Parlament", &["AUR", "PSD", "Parlamentul"]),
            ("Accident la Cluj-Napoca, șoferul a fugit", &["Cluj-Napoca"]),
            ("Curtea de Apel București suspendă ordinul", &["Curtea de Apel București"]),
        ] {
            let mut found = names(title);
            let mut expected = expected.to_vec();
            found.sort();
            expected.sort();
            assert_eq!(found, expected, "{title}");
        }
    }

    #[test]
    fn case_forms_collapse_to_the_nominative() {
        for (title, expected) in [
            ("Bugetul Ministerului Sănătății crește", "Ministerul Sănătății"),
            ("Decizia Guvernului", "Guvernul"),
            ("Votul Senatului", "Senatul"),
            ("Plenul Camerei Deputaților", "Camera Deputaților"),
            ("Drumurile din județul Bacăului", "Bacău"),
            ("Granița Ucrainei", "Ucraina"),
            ("Ședința Curții Constituționale", "CCR"),
            ("Raportul Băncii Naționale a României", "BNR"),
            ("Statul de plată al Primăriei Sectorului 1", "Primăria Sectorului"),
            ("Politica Uniunii Europene", "Uniunea Europeană"),
        ] {
            assert!(names(title).first().is_some_and(|n| n.starts_with(expected)), "{title}: {:?}", names(title));
        }
    }

    #[test]
    fn ordinary_capitals_are_not_people() {
        for title in [
            "Astăzi plouă în toată țara",
            "Vremea se schimbă. Meteorologii anunță ninsori",
            "Piața Victoriei, blocată de protestatari",
            "Black Friday aduce reduceri mari",
            "Marea Schimbare vine de la 1 ianuarie",
            "Un aur mai scump decât anul trecut",
            "Oamenii au ieșit în stradă",
        ] {
            assert!(entities(title, "", None).iter().all(|e| e.kind == EntityType::Location), "{title}: {:?}", names(title));
        }
    }

    #[test]
    fn a_surname_joins_its_full_name() {
        let found = entities(
            "Bolojan, despre buget",
            "Ilie Bolojan a vorbit despre buget.",
            Some("Bolojan a spus că așteaptă avizul. Întâlnirea cu Sorin Grindeanu a durat două ore. Andrei Popescu a fost prezent."),
        );
        assert_eq!(found.iter().filter(|e| e.kind == EntityType::Person).count(), 1);
        assert_eq!(found[0], NamedEntity { norm: "ilie bolojan".into(), display: "Ilie Bolojan".into(), kind: EntityType::Person });
        assert_eq!(names("Trump amenință cu tarife")[0], "Donald Trump");
        assert_eq!(names("Întâlnire cu Volodymyr Zelensky"), ["Volodimir Zelenski"]);
        assert_eq!(entities("Preşedintele Nicuşor Dan la Iaşi", "", None), entities("Președintele Nicușor Dan la Iași", "", None));
        assert!(entities("", "", None).is_empty());
    }
}
