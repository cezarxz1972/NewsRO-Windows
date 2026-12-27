//! Every part of the Știrile ProTV site: sections, shows, projects, bulletins and older corners.
//!
//! Checked address by address in December 2026 against the site's menus, `/sitemap.html`,
//! `/sitemap-categories.xml` and the 12,384 pages of "Ultimele știri" (July 2008 to today). A story
//! belongs to the part with the longest matching address; stories published at the root of the site
//! (`/titlul-stirii.html`, some in every year) belong to none.
//!
//! Only the newsroom's own hosts count. protv.md is another newsroom, and the partner sites linked
//! from its pages (adevarul.ro, sport.ro, voyo.ro…) are not part of it either.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use serde::Serialize;

use crate::model::{Article, Source};
use crate::protv::HOME;

/// How the filter groups the parts of the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    News,
    Magazine,
    Show,
    Project,
    Local,
    Bulletin,
    Legacy,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::News, Category::Magazine, Category::Show, Category::Project, Category::Local, Category::Bulletin, Category::Legacy,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::News => "Știri",
            Category::Magazine => "Magazin",
            Category::Show => "Emisiuni",
            Category::Project => "Proiecte",
            Category::Local => "Știri locale",
            Category::Bulletin => "Jurnale",
            Category::Legacy => "Secțiuni vechi",
        }
    }
}

/// One section, show, project or older corner of stirileprotv.ro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProTvSubsite {
    /// Stable: stored with every indexed story (`articles.subsite_id`). Never reuse one.
    pub id: &'static str,
    pub display_name: &'static str,
    /// Its front page.
    #[serde(rename = "baseURL")]
    pub base_url: String,
    /// Its listing, newest first, with `{page}` for the page number; None when it has none.
    pub archive_path_pattern: Option<String>,
    /// The sitemap that names its stories.
    pub sitemap_hint: Option<&'static str>,
    pub category: Category,
    /// No longer written to; its stories are all in the archive.
    pub is_legacy: bool,
    /// Its archive is a list of clips, not of stories.
    pub is_video_vertical: bool,
    /// Beginnings of its stories' paths ("/show-buzz/film-tv"), without the closing slash.
    pub path_prefixes: Vec<&'static str>,
    /// Hosts that belong to it alone ("vremea.stirileprotv.ro").
    pub hosts: &'static [&'static str],
}

impl ProTvSubsite {
    /// Page `page` of its archive.
    pub fn archive_url(&self, page: u32) -> Option<String> {
        let pattern = self.archive_path_pattern.as_deref()?;
        let path = if page > 1 { pattern.replace("{page}", &page.to_string()) } else { pattern.split('?').next().unwrap_or(pattern).to_string() };
        Some(format!("{HOME}{path}"))
    }
}

// ---------- Hosts ----------

/// The newsroom's own hosts. The last four only redirect to a section today; old links use them.
pub const HOSTS: [&str; 12] = [
    "stirileprotv.ro", "www.stirileprotv.ro", "m.stirileprotv.ro", "amp.stirileprotv.ro", "vremea.stirileprotv.ro", "ibani.stirileprotv.ro",
    "ilikeit.stirileprotv.ro", "rss.stirileprotv.ro", "incont.stirileprotv.ro", "video.stirileprotv.ro", "sport.stirileprotv.ro",
    "romaniateiubesc.stirileprotv.ro",
];

pub fn is_allowed_host(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// An address on the newsroom's own hosts that does not lead elsewhere (`/redirect?url=…`).
pub fn is_allowed(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else { return false };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(is_allowed_host)
        && !parsed.query_pairs().any(|(_, value)| {
            value.contains("//")
                && url::Url::parse(&value).or_else(|_| url::Url::parse(&format!("https:{value}"))).ok().and_then(|u| u.host_str().map(|h| !is_allowed_host(h))).unwrap_or(false)
        })
}

// ---------- The registry ----------

const MONTHLY: Option<&str> = Some("/sitemap/{yyyy}.{MM}.xml");
const CLIPS: Option<&str> = Some("/sitemap-video.xml");

/// A listed part, still written to, named by the monthly sitemaps: what most of them are.
fn part(id: &'static str, name: &'static str, path: &'static str, category: Category, also: &[&'static str]) -> ProTvSubsite {
    ProTvSubsite {
        id,
        display_name: name,
        base_url: format!("{HOME}{path}/"),
        archive_path_pattern: Some(format!("{path}/?page={{page}}")),
        sitemap_hint: MONTHLY,
        category,
        is_legacy: false,
        is_video_vertical: false,
        path_prefixes: std::iter::once(path).chain(also.iter().copied()).collect(),
        hosts: &[],
    }
}

impl ProTvSubsite {
    fn legacy(self) -> Self {
        ProTvSubsite { is_legacy: true, ..self }
    }

    /// Its own list is gone; its stories are on "Ultimele știri".
    fn unlisted(self) -> Self {
        ProTvSubsite { is_legacy: true, archive_path_pattern: None, ..self }
    }

    fn listed_at(self, path: &str) -> Self {
        ProTvSubsite { archive_path_pattern: Some(format!("{path}/?page={{page}}")), ..self }
    }

    fn on(self, hosts: &'static [&'static str]) -> Self {
        ProTvSubsite { hosts, ..self }
    }

    fn clips(self) -> Self {
        ProTvSubsite { is_video_vertical: true, sitemap_hint: CLIPS, ..self }
    }
}

pub static ALL: LazyLock<Vec<ProTvSubsite>> = LazyLock::new(|| {
    use Category::*;
    vec![
        // Știri
        part("actualitate", "Actualitate", "/stiri/actualitate", News, &[]),
        part("politic", "Politică", "/stiri/politic", News, &["/alegeri-europarlamentare", "/alegeri-prezidentiale", "/alegeri-parlamentare", "/alegeri-locale"]),
        part("international", "Internațional", "/stiri/international", News, &[]),
        part("financiar", "Financiar", "/stiri/financiar", News, &[]),
        part("social", "Social", "/stiri/social", News, &[]),
        part("sanatate", "Sănătate", "/stiri/sanatate", News, &[]),
        part("stiinta", "Știință", "/stiri/stiinta", News, &[]),
        part("sport", "Sport", "/stiri/sport", News, &[]),
        part("justitie", "Justiție", "/justitie", News, &["/stiri/justitie"]),
        part("educatie", "Educație", "/educatie", News, &["/stiri/educatie", "/stiri/bacalaureat", "/stiri/evaluare-nationala"]),
        part("vremea", "Vremea", "/stiri/vremea", News, &[]).on(&["vremea.stirileprotv.ro"]),
        part("auto", "Auto", "/stiri/auto", News, &[]),
        part("travel", "Travel", "/stiri/travel", News, &["/stiri/romania-pitoreasca", "/stiri/10-locuri-de-vazut"]),
        part("cultura", "Cultură", "/cultura", News, &[]),
        part("divers", "Diverse", "/divers", News, &["/stiri/diverse"]),
        part("punct-si-de-la-capat", "Punct. Și de la capăt", "/stiri/punct-si-de-la-capat", News, &[]),
        part("special", "Știrile ProTV Special", "/stiri/stirileprotv-special", News, &["/stiri/special"]),
        // Magazin
        part("show-buzz", "Show Buzz", "/show-buzz", Magazine, &[]),
        part("entertainment", "Mondene", "/show-buzz/entertainment", Magazine, &[]),
        part("film-tv", "Film și TV", "/show-buzz/film-tv", Magazine, &[]),
        part("muzica", "Muzică", "/show-buzz/muzica", Magazine, &[]),
        part("horoscop", "Horoscop", "/show-buzz/horoscop", Magazine, &[]),
        part("romanii-au-talent", "Românii au talent", "/show-buzz/romanii-au-talent", Magazine, &[]),
        part("socant", "Șocant", "/socant", Magazine, &[]),
        part("bizar", "Bizar", "/bizar", Magazine, &["/stiri/bizar"]),
        part("fun", "Fun", "/show-buzz/fun", Magazine, &[]).legacy(),
        part("divertisment", "Divertisment", "/divertisment", Magazine, &[]).unlisted(),
        part("fashion", "Fashion", "/fashion", Magazine, &[]).unlisted(),
        part("femei", "Femei", "/femei", Magazine, &[]).unlisted(),
        part("masini", "Mașini", "/masini", Magazine, &[]).unlisted(),
        part("food-travel", "Food & Travel", "/food-travel", Magazine, &[]).unlisted(),
        part("top10", "Top 10", "/top10", Magazine, &[]).unlisted(),
        // Emisiuni
        part("romania-te-iubesc", "România, te iubesc!", "/romania-te-iubesc", Show, &["/emisiuni-integrale/romania-te-iubesc", "/emisiuni/romania-te-iubesc", "/video/romania-te-iubesc"])
            .listed_at("/emisiuni-integrale/romania-te-iubesc"),
        part("inspectorul-pro", "Inspectorul PRO", "/stiri/inspectorul-pro", Show, &["/emisiuni-integrale/inspectorul-pro", "/video/inspectorul-pro", "/emisiuni/inspectorul-pro"]),
        part("ilikeit", "iLikeIT", "/stiri/ilikeit", Show, &["/emisiuni-integrale/ilikeit", "/ilikeit", "/video/ilikeit", "/emisiuni/ilikeit"]).on(&["ilikeit.stirileprotv.ro"]),
        part("i-like-ai", "I like AI", "/stiri/i-like-ai", Show, &["/emisiuni-integrale/i-like-ai", "/ilikeit/chatgpt"]),
        part("ibani", "iBani", "/stiri/ibani", Show, &["/emisiuni-integrale/ibani", "/video/ibani"]).on(&["ibani.stirileprotv.ro"]),
        part("doctor-de-bine", "Doctor de bine", "/stiri/doctor-de-bine", Show, &["/emisiuni-integrale/doctor-de-bine", "/video/doctor-de-bine"]),
        part("medicina-extraordinara", "Sănătos Acasă", "/medicina-extraordinara", Show, &["/emisiuni-integrale/medicina-extraordinara"]),
        part("interviurile", "Interviurile Știrile ProTV", "/stiri/interviurile-stirileprotv", Show, &["/emisiuni-integrale/interviurile-stirileprotv"]),
        part("biz-power", "BIZ POWER", "/emisiuni-integrale/biz-power", Show, &["/stiri/biz-power"]),
        part("deep-dive", "Dive Deep", "/emisiuni-integrale/deep-dive", Show, &["/stiri/deep-dive", "/stiri/dive-deep"]),
        part("conectat-la-romania", "Conectat la România", "/stiri/conectat-la-romania", Show, &["/emisiuni-integrale/conectat-la-romania"]),
        part("cafea-cu-visuri", "Cafea cu visuri", "/emisiuni-integrale/cafea-cu-visuri", Show, &["/stiri/cafea-cu-visuri"]),
        part("emisiuni", "Emisiuni integrale", "/emisiuni-integrale", Show, &["/emisiuni"]),
        // Proiecte
        part("economisire-investitii", "Economisire și investiții", "/economisire-investitii", Project, &[]),
        part("eu-romania", "EURomânia", "/stiri/eu-romania", Project, &["/emisiuni-integrale/eu-romania", "/stiri/fonduri-ue", "/emisiuni-integrale/eu-yes-la-vot"]),
        part("pro-verde", "Pro Verde", "/stiri/pro-verde", Project, &["/emisiuni-integrale/pro-verde"]),
        part("viitor-cu-clasa", "Viitor cu clasă", "/emisiuni-integrale/viitor-cu-clasa", Project, &["/stiri/viitor-cu-clasa"]),
        part("protvnews", "PRO TV NEWS", "/protvnews", Project, &["/stiri/protvnews"]),
        part("my-impact", "myImpact", "/my-impact", Project, &["/stiri/my-impact"]),
        part("campanii", "Campanii", "/campanii", Project, &[]),
        part("csid", "Ce se întâmplă, doctore?", "/csid", Project, &["/stiri/csid"]),
        part("desteapta-te-romania", "Deșteaptă-te, România!", "/stiri/desteapta-te-romania", Project, &[]),
        part("incendiu-in-colectiv", "Incendiul din Colectiv", "/stiri/incendiu-in-colectiv", Project, &[]),
        part("cartea", "Omul care aduce cartea", "/stiri/omul-care-aduce-cartea", Project, &[]),
        // Știri locale
        part("arad", "Arad", "/stiri/arad", Local, &[]).legacy(),
        part("ardeal", "Ardeal", "/stiri/ardeal", Local, &[]).legacy(),
        part("bihor", "Bihor", "/stiri/bihor", Local, &[]).legacy(),
        part("caras-severin", "Caraș-Severin", "/stiri/caras-severin", Local, &[]).legacy(),
        part("hunedoara", "Hunedoara", "/stiri/hunedoara", Local, &[]).legacy(),
        part("timis", "Timiș", "/stiri/timis", Local, &[]).legacy(),
        part("locale", "Alte știri locale", "/locale", Local, &[]).legacy(),
        // Jurnale
        part("ora-7", "Știrile dimineții", "/video/stirile-diminetii", Bulletin, &["/video/stirile-ora-7-00"]).clips(),
        part("ora-13", "Știrile de la 13:00", "/video/stirile-ora-13-00", Bulletin, &[]).clips(),
        part("ora-17", "Știrile de la 17:00", "/video/stirile-ora-17-00", Bulletin, &[]).clips(),
        part("ora-19", "Știrile de la 19:00", "/video/stirile-ora-19-00", Bulletin, &[]).clips(),
        part("video", "Arhiva video", "/video", Bulletin, &[]).listed_at("/video/arhiva").clips(),
        part("programe-inregistrate", "Programe înregistrate", "/programe-inregistrate", Bulletin, &[]).legacy(),
        // Secțiuni vechi: their lists are gone, their stories are on "Ultimele știri".
        part("special-vechi", "Special (2009–2019)", "/special", Legacy, &[]).legacy(),
        part("exclusiv", "Exclusiv", "/exclusiv", Legacy, &["/exclusiv-online"]).unlisted(),
        part("eveniment", "Eveniment", "/stiri/eveniment", Legacy, &[]).unlisted(),
        part("economie", "Economie", "/stiri/economie", Legacy, &["/stiri/economic"]).unlisted(),
        part("meteo", "Meteo", "/stiri/meteo", Legacy, &[]).unlisted(),
        part("incont", "InCont", "/incont", Legacy, &[]).unlisted().on(&["incont.stirileprotv.ro"]),
        part("lbin", "Galerii foto vechi", "/lbin", Legacy, &[]).unlisted(),
    ]
});

static BY_PREFIX: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| {
    let mut found = HashMap::new();
    for (i, part) in ALL.iter().enumerate() {
        for prefix in &part.path_prefixes {
            found.entry(*prefix).or_insert(i);
        }
    }
    found
});

/// The parts a part is filed under: "Horoscop" is in "Show Buzz".
static ENCLOSING: LazyLock<HashMap<&'static str, BTreeSet<&'static str>>> = LazyLock::new(|| {
    let is_under = |inner: &ProTvSubsite, outer: &ProTvSubsite| {
        inner.path_prefixes.iter().any(|path| outer.path_prefixes.iter().any(|p| path.strip_prefix(p).is_some_and(|rest| rest.starts_with('/'))))
    };
    ALL.iter().map(|part| (part.id, ALL.iter().filter(|other| other.id != part.id && is_under(part, other)).map(|o| o.id).collect())).collect()
});

/// The parts `id` is filed under.
pub fn enclosing(id: &str) -> Vec<&'static str> {
    ENCLOSING.get(id).map(|outer| outer.iter().copied().collect()).unwrap_or_default()
}

pub fn by_id(id: &str) -> Option<&'static ProTvSubsite> {
    ALL.iter().find(|p| p.id == id)
}

/// The part of the site a story belongs to; None for stories at the root and for other sites.
pub fn of_url(url: &str) -> Option<&'static ProTvSubsite> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str().filter(|h| is_allowed_host(h))?.trim_end_matches('.').to_ascii_lowercase();
    let path = parsed.path().to_ascii_lowercase();
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // The headline itself is no section.
    if parts.last().is_some_and(|p| p.ends_with(".html")) {
        parts.pop();
    }
    while !parts.is_empty() {
        if let Some(&found) = BY_PREFIX.get(format!("/{}", parts.join("/")).as_str()) {
            return Some(&ALL[found]);
        }
        parts.pop();
    }
    ALL.iter().find(|p| p.hosts.contains(&host.as_str()))
}

/// The part of the Știrile ProTV site a story was published in.
pub fn of_article(article: &Article) -> Option<&'static ProTvSubsite> {
    if article.source == Source::Protv { of_url(&article.url) } else { None }
}

/// "Știrile ProTV · Inspectorul PRO"; just the outlet's name for everyday news and other outlets.
pub fn outlet_label(article: &Article) -> String {
    match of_article(article).filter(|p| p.category != Category::News) {
        Some(part) => format!("{} · {}", article.source.display_name(), part.display_name),
        None => article.source.display_name().to_string(),
    }
}

/// How many of these stories each part has; a part counts what is filed under it too.
pub fn counts<'a>(articles: impl IntoIterator<Item = &'a Article>) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for part in articles.into_iter().filter_map(of_article) {
        *counts.entry(part.id).or_insert(0) += 1;
        for other in &ENCLOSING[part.id] {
            *counts.entry(*other).or_insert(0) += 1;
        }
    }
    counts
}

/// "Inspectorul PRO", "iLikeIT, iBani" or "3 microsite-uri"; None when none is chosen.
pub fn title(ids: &BTreeSet<String>) -> Option<String> {
    let chosen: Vec<&str> = ALL.iter().filter(|p| ids.contains(p.id)).map(|p| p.display_name).collect();
    match chosen.len() {
        0 => None,
        1 | 2 => Some(chosen.join(", ")),
        n => Some(format!("{n} microsite-uri")),
    }
}

/// Only ids of real parts: what the interface or a saved filter may send.
pub fn known(ids: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    ids.into_iter().filter(|id| by_id(id).is_some()).collect()
}

/// The chosen parts with everything filed under them: "Show Buzz" also means its horoscope.
pub fn including(ids: &BTreeSet<String>) -> BTreeSet<String> {
    ALL.iter().filter(|p| is_chosen(p, ids)).map(|p| p.id.to_string()).collect()
}

fn is_chosen(part: &ProTvSubsite, ids: &BTreeSet<String>) -> bool {
    ids.contains(part.id) || ENCLOSING[part.id].iter().any(|other| ids.contains(*other))
}

/// Whether a story belongs to one of the chosen parts (none chosen: to any).
pub fn contains(url: &str, ids: &BTreeSet<String>) -> bool {
    ids.is_empty() || of_url(url).is_some_and(|p| is_chosen(p, ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(url: &str) -> Option<&'static str> {
        of_url(url).map(|p| p.id)
    }

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_part_is_complete_and_named_once() {
        assert_eq!(ALL.len(), 76);
        let ids: BTreeSet<&str> = ALL.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), ALL.len());
        let mut prefixes = BTreeSet::new();
        for part in ALL.iter() {
            assert!(!part.display_name.is_empty() && part.base_url.starts_with(HOME) && part.base_url.ends_with('/'), "{part:?}");
            assert!(part.hosts.iter().all(|h| is_allowed_host(h)), "{part:?}");
            assert!(part.is_legacy || part.archive_path_pattern.is_some(), "only a closed part has no list: {part:?}");
            for prefix in &part.path_prefixes {
                assert!(prefix.starts_with('/') && !prefix.ends_with('/') && prefixes.insert(*prefix), "{prefix}");
            }
        }
        for category in Category::ALL {
            assert!(ALL.iter().any(|p| p.category == category), "{category:?}");
        }
        let video = by_id("video").unwrap();
        assert_eq!(video.archive_url(1).unwrap(), "https://stirileprotv.ro/video/arhiva/");
        assert_eq!(video.archive_url(3).unwrap(), "https://stirileprotv.ro/video/arhiva/?page=3");
        assert_eq!(by_id("incont").unwrap().archive_url(1), None);
    }

    #[test]
    fn a_story_belongs_to_the_part_with_the_longest_address() {
        for (url, part) in [
            ("https://stirileprotv.ro/stiri/actualitate/un-titlu-lung-de-stire.html", Some("actualitate")),
            ("https://stirileprotv.ro/show-buzz/film-tv/un-titlu.html", Some("film-tv")),
            ("https://stirileprotv.ro/show-buzz/altceva/un-titlu.html", Some("show-buzz")),
            ("https://stirileprotv.ro/emisiuni-integrale/inspectorul-pro/un-titlu.html", Some("inspectorul-pro")),
            ("https://stirileprotv.ro/ilikeit/chatgpt/un-titlu.html", Some("i-like-ai")),
            ("https://vremea.stirileprotv.ro/prognoza-de-azi-pentru-romania.html", Some("vremea")),
            ("https://ibani.stirileprotv.ro/stiri/financiar/un-titlu.html", Some("financiar")),
            ("https://stirileprotv.ro/titlul-unei-stiri-de-la-radacina.html", None),
            // The headline is no section, whatever it is called.
            ("https://stirileprotv.ro/stiri/horoscop.html", None),
            ("https://protv.md/stiri/actualitate/un-titlu.html", None),
            ("https://stirileprotv.ro.protv.md/stiri/actualitate/un-titlu.html", None),
            ("https://adevarul.ro/stiri/actualitate/un-titlu.html", None),
        ] {
            assert_eq!(id(url), part, "{url}");
        }
    }

    #[test]
    fn only_the_newsroom_s_own_hosts_are_allowed() {
        for url in [
            "https://stirileprotv.ro/stiri/politic/a.html", "http://www.stirileprotv.ro/a.html", "https://vremea.stirileprotv.ro/", "https://STIRILEPROTV.RO./a.html",
            "https://stirileprotv.ro/a.html?back=https://www.stirileprotv.ro/",
        ] {
            assert!(is_allowed(url), "{url}");
        }
        for url in [
            "https://protv.md/a.html", "https://stirileprotv.ro.protv.md/a.html", "https://www.protv.md/", "https://xstirileprotv.ro/a.html",
            "https://altceva.stirileprotv.ro/a.html", "https://adevarul.ro/a.html", "https://sport.ro/a.html", "ftp://stirileprotv.ro/a.html", "stirileprotv.ro/a.html",
            "https://stirileprotv.ro/redirect?url=https%3A%2F%2Fprotv.md%2Fa.html", "https://stirileprotv.ro/redirect?url=//adevarul.ro/a.html",
            "https://stirileprotv.ro@protv.md/a.html",
        ] {
            assert!(!is_allowed(url), "{url}");
        }
    }

    #[test]
    fn a_chosen_part_holds_what_is_filed_under_it() {
        let buzz = set(&["show-buzz"]);
        assert!(contains("https://stirileprotv.ro/show-buzz/horoscop/a.html", &buzz) && contains("https://stirileprotv.ro/show-buzz/a.html", &buzz));
        assert!(!contains("https://stirileprotv.ro/stiri/politic/a.html", &buzz) && !contains("https://stirileprotv.ro/titlu.html", &buzz));
        assert!(contains("https://stirileprotv.ro/titlu.html", &BTreeSet::new()));
        assert!(including(&buzz).is_superset(&set(&["show-buzz", "horoscop", "fun", "muzica"])) && !including(&buzz).contains("politic"));
        assert_eq!(including(&BTreeSet::new()), BTreeSet::new());
        assert_eq!(title(&BTreeSet::new()), None);
        assert_eq!(title(&set(&["ibani", "ilikeit"])).unwrap(), "iLikeIT, iBani");
        assert_eq!(title(&set(&["ibani", "ilikeit", "video"])).unwrap(), "3 microsite-uri");
        assert_eq!(known(["ibani".to_string(), "inventat".to_string()]), set(&["ibani"]));
    }
}
