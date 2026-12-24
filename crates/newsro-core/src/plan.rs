//! Which ways lead through an outlet's archive for one search, and in what order they are read.
//! Addresses checked live and against each robots.txt in December 2026:
//!
//! - Digi24: `/cautare?q=…&p=N`, 10 a page, newest first, back to 2014; `/autor/<slug>`.
//! - HotNews and user-added WordPress sites: REST search with `after` / `before`, exact dates.
//! - Observator: topics `/articole-despre/<termeni+cu+plus>/?p=N`, 50 a page, back to 2014, and
//!   its numbered sitemaps.
//! - Știrile ProTV: see [`crate::protv`].
//! - Kanal D: yearly sitemaps since 2017; author pages, one every 10 seconds as robots.txt asks.
//! - Agerpres: the pages of its sections.
//!
//! Off limits to programs in robots.txt and never requested: Știrile ProTV `/cautare/`, Agerpres
//! `/search`, the searches of Kanal D and Observator `/cautare/`.

use std::sync::Arc;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

use crate::archive::kanald_sitemap_urls;
use crate::dates::CalendarDay;
use crate::model::Source;
use crate::period::Period;
use crate::protv::{self, Volume};
use crate::resolver;
use crate::search::{terms, MatchMode, Sort};

/// One archive search, for every outlet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub text: String,
    pub mode: MatchMode,
    pub period: Period,
    pub sort: Sort,
    /// Empty: every outlet.
    pub sources: Vec<Source>,
    pub video_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Html,
    Json,
    Rss,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub format: Format,
    /// The server already keeps to the period asked for (`after` / `before`).
    pub is_date_filtered: bool,
}

impl Endpoint {
    fn new(format: Format, url: String) -> Endpoint {
        Endpoint { url, format, is_date_filtered: format == Format::Json }
    }
}

/// Alternative addresses of page N, best first. The one that answers for the first page is kept.
pub type Pages = Arc<dyn Fn(u32) -> Vec<Endpoint> + Send + Sync>;

#[derive(Clone)]
pub struct Listing {
    pub endpoints: Pages,
    /// How the page links to its other pages (parameter, path); None when it does not.
    pub pager: Option<(&'static str, String)>,
    /// Stories on a full page, for listings that link to no other page. Slightly below the real
    /// size, so a card the parser skips never ends the paging early.
    pub full_page: usize,
    /// Pages per day, for a first guess on listings that do not say how long they are.
    pub pages_per_day: Option<f64>,
    /// Agerpres section, read by its own parser.
    pub agerpres_section: Option<&'static str>,
    /// The page is only right when its heading names the journalist (sites that answer an unknown
    /// address with some other page).
    pub checks_heading: bool,
    /// The outlet's search: its first page always exists, so "404" there is a fault. A topic or an
    /// author the outlet does not have simply answers "404".
    pub is_search: bool,
    /// What was searched, for reading a page whose layout is no longer recognised.
    pub subject: String,
}

#[derive(Clone)]
pub enum Kind {
    Listing(Listing),
    /// Sitemap files read a few at a time; "page" N is the N-th group.
    Sitemaps { volumes: Vec<Volume>, per_page: usize },
    /// Observator's numbered files; what each covers is read from the files themselves.
    ObservatorSitemaps,
}

/// One way through an outlet's archive for one search: an author page, a topic, its sitemaps.
#[derive(Clone)]
pub struct ArchiveRoute {
    pub kind: Kind,
    /// The listing is this journalist's own page: its stories carry their name.
    pub author: Option<String>,
    /// Words a story's headline must have (listings of everything: sections, sitemaps).
    pub words: Vec<String>,
    /// Only read during "Cercetare profundă", or when nothing before it found anything.
    pub is_deep: bool,
    /// Different spellings of the same address: once one finds stories, the others are skipped.
    pub group: Option<u32>,
    /// Pause between two pages (Kanal D's robots.txt asks for 10 seconds between requests).
    pub pause: Option<Duration>,
}

/// Every route of one outlet for one search.
#[derive(Clone, Default)]
pub struct Plan {
    pub routes: Vec<ArchiveRoute>,
    /// The routes are parallel lists (Agerpres sections): one page of each in turn.
    pub is_interleaved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub page: u32,
    pub is_done: bool,
    /// Stories this route gave so far.
    pub found: usize,
    /// The page where the period starts was already looked up.
    pub is_seeked: bool,
    /// Which of the route's alternative addresses answers.
    pub endpoint: Option<usize>,
}

impl Default for Position {
    fn default() -> Position {
        Position { page: 1, is_done: false, found: 0, is_seeked: false, endpoint: None }
    }
}

/// Which page of which route comes next. Handing it back continues exactly there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cursor {
    pub positions: Vec<Position>,
}

impl Cursor {
    /// The route to read next, None when there is none (at this depth).
    pub fn next(&self, plan: &Plan, deep: bool) -> Option<usize> {
        let position = |i: usize| self.positions.get(i).cloned().unwrap_or_default();
        let open: Vec<usize> = (0..plan.routes.len())
            .filter(|&i| {
                let group = plan.routes[i].group;
                !position(i).is_done
                    && (group.is_none() || !(0..plan.routes.len()).any(|o| o != i && plan.routes[o].group == group && position(o).found > 0))
            })
            .collect();
        let quick: Vec<usize> = open.iter().copied().filter(|&i| !plan.routes[i].is_deep).collect();
        let found_quickly = (0..plan.routes.len()).any(|i| !plan.routes[i].is_deep && position(i).found > 0);
        let candidates = if !quick.is_empty() {
            quick
        } else if deep || !found_quickly {
            open
        } else {
            Vec::new()
        };
        if plan.is_interleaved { candidates.into_iter().min_by_key(|&i| (position(i).page, i)) } else { candidates.first().copied() }
    }
}

/// What had to be looked up online before the plan could be written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lookups {
    /// HotNews's `autori` term.
    pub hotnews_author: Option<i64>,
    pub wordpress_author: Option<i64>,
    /// `https://observatornews.ro/autori/<nume>-id<N>.html`
    pub observator_page: Option<String>,
    /// Author slugs of the outlet's own list that fit the name.
    pub known_slugs: Vec<String>,
}

const QUERY: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const HOTNEWS_FIELDS: &str = "date,date_gmt,link,title,excerpt,jetpack_featured_media_url,parsely";
const WORDPRESS_FIELDS: &str = "id,date,date_gmt,modified_gmt,link,title,excerpt,jetpack_featured_media_url,parsely,_links,_embedded&_embed=author,wp:featuredmedia";
const AGERPRES_SECTIONS: [(&str, f64); 3] = [("politic", 1.4), ("social", 2.0), ("economic", 1.6)];

pub fn encode(text: &str) -> String {
    utf8_percent_encode(text, QUERY).to_string()
}

/// `&after=…&before=…` in the site's local time, padded by three hours; results are then cut to
/// the exact days.
pub fn window(period: Period) -> String {
    const PAD: i64 = 3 * 3_600_000;
    let mut out = String::new();
    if let Some(start) = period.start() {
        out += &format!("&after={}", CalendarDay::local_stamp(start - PAD));
    }
    if let Some(end) = period.end() {
        out += &format!("&before={}", CalendarDay::local_stamp(end + PAD));
    }
    out
}

fn numbered(url: &str, separator: &str, page: u32) -> String {
    if page > 1 { format!("{url}{separator}={page}") } else { url.to_string() }
}

fn html(url: impl Fn(u32) -> String + Send + Sync + 'static) -> Pages {
    Arc::new(move |page| vec![Endpoint::new(Format::Html, url(page))])
}

fn listing(endpoints: Pages, pager: Option<(&'static str, &str)>, full_page: usize) -> Listing {
    Listing {
        endpoints,
        pager: pager.map(|(parameter, path)| (parameter, path.to_string())),
        full_page,
        pages_per_day: None,
        agerpres_section: None,
        checks_heading: false,
        is_search: false,
        subject: String::new(),
    }
}

fn route(kind: Kind) -> ArchiveRoute {
    ArchiveRoute { kind, author: None, words: Vec::new(), is_deep: false, group: None, pause: None }
}

/// The outlet answers a live search; others are searched in the local index only, never reported
/// as failing.
pub fn has_archive(source: Source) -> bool {
    !matches!(source, Source::Custom(_) | Source::Web(_)) || source.is_wordpress()
}

pub fn plan(source: Source, query: &Query, lookups: &Lookups, now: i64) -> Plan {
    let text = query.text.trim().to_string();
    let words = terms(&text);
    let mut plan = Plan::default();
    if words.is_empty() || !has_archive(source) {
        return plan;
    }
    let is_author = query.mode == MatchMode::Author;
    let subject = if is_author { String::new() } else { text.clone() };
    if is_author {
        plan.routes = author_pages(source, &text, query.period, lookups);
    }
    // In an author search the outlet's search finds stories that mention the name; their pages
    // then say who signed them.
    let search = |endpoints: Pages, pager: Option<(&'static str, &str)>, full_page: usize| ArchiveRoute {
        is_deep: is_author,
        ..route(Kind::Listing(Listing { is_search: true, subject: subject.clone(), ..listing(endpoints, pager, full_page) }))
    };
    // A search by relevance would scatter the years over the pages.
    let order = if !query.period.is_all() || query.sort != Sort::Relevance { "date" } else { "relevance" };
    let e = encode(&text);
    let range = window(query.period);
    match source {
        Source::Digi24 => {
            let first = format!("https://www.digi24.ro/cautare?q={e}");
            plan.routes.push(search(html(move |page| numbered(&first, "&p", page)), Some(("p", "cautare")), 8));
        }
        Source::Hotnews => {
            let endpoints: Pages = Arc::new(move |page| {
                let folder = if page > 1 { format!("page/{page}/") } else { String::new() };
                vec![
                    Endpoint::new(Format::Json, format!("https://hotnews.ro/wp-json/wp/v2/posts?search={e}&page={page}&per_page=100&orderby={order}{range}&_fields={HOTNEWS_FIELDS}")),
                    // WordPress HTML search, when the REST API is blocked.
                    Endpoint::new(Format::Html, format!("https://hotnews.ro/{folder}?s={e}")),
                ]
            });
            plan.routes.push(search(endpoints, None, 100));
        }
        Source::Protv => {
            let slug = words.join("-");
            let topic = slug.clone();
            let kind = Kind::Listing(Listing { subject, ..listing(html(move |page| protv::topic_url(&topic, page)), Some(("page", &slug)), 40) });
            plan.routes.push(ArchiveRoute { is_deep: is_author, ..route(kind) });
            // Headlines never carry the reporter's name, so sitemaps only serve subjects.
            if !is_author {
                let kind = Kind::Sitemaps { volumes: protv::sitemap_volumes(query.period, now), per_page: 4 };
                plan.routes.push(ArchiveRoute { words, is_deep: true, ..route(kind) });
            }
        }
        Source::Observator => {
            let slug = words.join("+");
            let first = format!("https://observatornews.ro/articole-despre/{slug}/");
            let kind = Kind::Listing(Listing { subject, ..listing(html(move |page| numbered(&first, "?p", page)), Some(("p", &slug)), 40) });
            plan.routes.push(ArchiveRoute { is_deep: is_author, ..route(kind) });
            if !is_author {
                plan.routes.push(ArchiveRoute { words, is_deep: true, ..route(Kind::ObservatorSitemaps) });
            }
        }
        Source::Kanald if !is_author => {
            let (past, current): (Vec<Volume>, Vec<Volume>) = kanald_volumes(query.period, now).into_iter().partition(|v| v.closed_since(now).is_some());
            if !current.is_empty() {
                plan.routes.push(ArchiveRoute { words: words.clone(), ..route(Kind::Sitemaps { volumes: current, per_page: 1 }) });
            }
            plan.routes.push(ArchiveRoute { words, is_deep: true, ..route(Kind::Sitemaps { volumes: past, per_page: 1 }) });
        }
        // Bylines are printed only inside Agerpres's stories: author searches stay local.
        Source::Agerpres if !is_author => {
            plan.is_interleaved = true;
            plan.routes = AGERPRES_SECTIONS
                .iter()
                .map(|&(section, pace)| {
                    let pages = html(move |page| format!("https://agerpres.ro/{section}/{page}"));
                    let kind = Kind::Listing(Listing { pages_per_day: Some(pace), agerpres_section: Some(section), ..listing(pages, None, 5) });
                    ArchiveRoute { words: words.clone(), ..route(kind) }
                })
                .collect();
        }
        Source::Kanald | Source::Agerpres => {}
        Source::Custom(_) | Source::Web(_) => {
            let home = source.home().trim_end_matches('/').to_string();
            let endpoints: Pages = Arc::new(move |page| {
                vec![
                    Endpoint::new(Format::Json, format!("{home}/wp-json/wp/v2/posts?search={e}&per_page=100&page={page}&orderby={order}{range}&_fields={WORDPRESS_FIELDS}")),
                    // Works where the REST search is closed (G4Media answers it with 403).
                    Endpoint::new(Format::Rss, numbered(&format!("{home}/?s={e}&feed=rss2"), "&paged", page)),
                ]
            });
            plan.routes.push(search(endpoints, None, 90));
        }
    }
    plan
}

fn author_pages(source: Source, name: &str, period: Period, lookups: &Lookups) -> Vec<ArchiveRoute> {
    let typed = resolver::slugs(name);
    let by = |kind: Listing, group: Option<u32>| ArchiveRoute { author: Some(name.to_string()), group, ..route(Kind::Listing(kind)) };
    let range = window(period);
    match source {
        Source::Digi24 => typed
            .into_iter()
            .map(|slug| {
                let first = format!("https://www.digi24.ro/autor/{slug}");
                by(listing(html(move |page| numbered(&first, "?p", page)), Some(("p", &slug)), 8), Some(1))
            })
            .collect(),
        Source::Protv => {
            let fresh = typed.iter().filter(|s| !lookups.known_slugs.contains(s)).map(|s| (s.clone(), Some(1)));
            let known = lookups.known_slugs.iter().map(|s| (s.clone(), typed.contains(s).then_some(1)));
            known
                .chain(fresh)
                .map(|(slug, group)| {
                    let own = slug.clone();
                    by(listing(html(move |page| protv::author_url(&own, page)), Some(("page", &slug)), 40), group)
                })
                .collect()
        }
        Source::Kanald => typed
            .into_iter()
            .map(|slug| {
                let first = format!("https://www.kanald.ro/autor/{slug}/");
                let pages = Listing { checks_heading: true, ..listing(html(move |page| numbered(&first, "?page", page)), Some(("page", &slug)), 9) };
                ArchiveRoute { pause: Some(Duration::from_secs(10)), ..by(pages, Some(1)) }
            })
            .collect(),
        Source::Observator => lookups
            .observator_page
            .iter()
            .map(|page| {
                let slug = page.rsplit('/').next().unwrap_or_default().trim_end_matches(".html").to_string();
                let first = page.clone();
                by(Listing { checks_heading: true, ..listing(html(move |page| numbered(&first, "?p", page)), Some(("p", &slug)), 40) }, Some(1))
            })
            .collect(),
        Source::Hotnews => lookups
            .hotnews_author
            .iter()
            .map(|&id| {
                let range = range.clone();
                let pages: Pages = Arc::new(move |page| {
                    vec![Endpoint::new(Format::Json, format!("https://hotnews.ro/wp-json/wp/v2/posts?autori={id}&per_page=100&page={page}{range}&_fields=id,{HOTNEWS_FIELDS}"))]
                });
                by(listing(pages, None, 100), None)
            })
            .collect(),
        Source::Agerpres => Vec::new(),
        Source::Custom(_) | Source::Web(_) => {
            let home = source.home().trim_end_matches('/').to_string();
            if let Some(id) = lookups.wordpress_author {
                let pages: Pages = Arc::new(move |page| {
                    vec![Endpoint::new(Format::Json, format!("{home}/wp-json/wp/v2/posts?author={id}&per_page=100&page={page}&orderby=date&order=desc{range}&_fields={WORDPRESS_FIELDS}"))]
                });
                return vec![by(listing(pages, None, 90), None)];
            }
            // The author list is often closed; the author's own feed usually is not.
            typed
                .into_iter()
                .map(|slug| {
                    let first = format!("{home}/author/{slug}/feed/");
                    let pages: Pages = Arc::new(move |page| vec![Endpoint::new(Format::Rss, numbered(&first, "?paged", page))]);
                    by(listing(pages, None, 8), Some(1))
                })
                .collect()
        }
    }
}

/// This year's section files, then one file per past year, newest first.
pub fn kanald_volumes(period: Period, now: i64) -> Vec<Volume> {
    let today = CalendarDay::containing(now);
    (2017..=today.year.max(2017))
        .rev()
        .filter_map(|year| {
            let (first, last) = (CalendarDay::new(year, 1, 1)?, CalendarDay::new(year, 12, 31)?);
            let day = if year == today.year { today } else { last };
            period.overlaps(first, last).then(|| Volume { urls: kanald_sitemap_urls(day, now), first, last })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_113_600_000; // 24 Dec 2026, 14:00 in Bucharest

    fn query(text: &str, mode: MatchMode, period: Period) -> Query {
        Query { text: text.into(), mode, period, ..Default::default() }
    }

    fn first_urls(source: Source, q: &Query, lookups: &Lookups) -> Vec<String> {
        let first = |r: &ArchiveRoute| match &r.kind {
            Kind::Listing(l) => (l.endpoints)(2).remove(0).url,
            Kind::Sitemaps { volumes, .. } => volumes[0].urls[0].clone(),
            Kind::ObservatorSitemaps => "observator".into(),
        };
        plan(source, q, lookups, NOW).routes.iter().map(first).collect()
    }

    #[test]
    fn no_route_uses_an_address_closed_to_programs() {
        let closed = ["stirileprotv.ro/cautare", "agerpres.ro/search", "kanald.ro/?s=", "kanald.ro/cauta", "observatornews.ro/cautare", "protv.md"];
        for source in Source::ALL {
            for mode in [MatchMode::All, MatchMode::Title, MatchMode::Author] {
                for url in first_urls(source, &query("Klaus Iohannis", mode, Period::All), &Lookups { known_slugs: vec!["klaus-iohannis".into()], ..Default::default() }) {
                    assert!(!closed.iter().any(|c| url.contains(c)), "{url}");
                }
            }
        }
    }

    #[test]
    fn protv_reads_the_topic_then_the_sitemaps_and_author_pages_in_both_name_orders() {
        let topic = first_urls(Source::Protv, &query("Știri Iași", MatchMode::All, Period::Year { year: 2019 }), &Lookups::default());
        assert_eq!(topic, ["https://stirileprotv.ro/stiri-despre/stiri-iasi/?page=2", "https://stirileprotv.ro/sitemap/2019.12.xml"]);
        let author = first_urls(Source::Protv, &query("NĂSTASE Rareș", MatchMode::Author, Period::All), &Lookups::default());
        assert_eq!(author[..2], ["https://stirileprotv.ro/autor/nastase-rares/?page=2", "https://stirileprotv.ro/autor/rares-nastase/?page=2"]);
    }

    #[test]
    fn a_year_becomes_a_window_and_orders_by_date() {
        let urls = first_urls(Source::Hotnews, &query("buget", MatchMode::All, Period::Year { year: 2019 }), &Lookups::default());
        assert!(urls[0].contains("&after=2018-12-31T21:00:00&before=2020-01-01T03:00:00"), "{}", urls[0]);
        assert!(urls[0].contains("orderby=date"));
        assert!(first_urls(Source::Hotnews, &query("buget", MatchMode::All, Period::All), &Lookups::default())[0].contains("orderby=relevance&_fields"));
    }

    #[test]
    fn kanal_d_reads_one_file_per_past_year() {
        let volumes = kanald_volumes(Period::Range { from: CalendarDay::new(2021, 5, 1).unwrap(), to: CalendarDay::new(2022, 2, 1).unwrap() }, NOW);
        assert_eq!(volumes.iter().map(|v| v.first.year).collect::<Vec<_>>(), [2022, 2021]);
        assert!(volumes[0].urls[0].ends_with("sitemap_2022.xml.gz"));
        assert!(volumes.iter().all(|v| v.closed_since(NOW).is_some()));
    }

    #[test]
    fn deep_routes_wait_unless_nothing_quick_found_anything() {
        let p = plan(Source::Protv, &query("buget", MatchMode::All, Period::All), &Lookups::default(), NOW);
        let mut cursor = Cursor::default();
        assert_eq!(cursor.next(&p, false), Some(0));
        cursor.positions = vec![Position { is_done: true, found: 12, ..Default::default() }];
        assert_eq!(cursor.next(&p, false), None);
        assert_eq!(cursor.next(&p, true), Some(1));
        cursor.positions[0].found = 0;
        assert_eq!(cursor.next(&p, false), Some(1), "an unknown topic goes on to the sitemaps");
        // One spelling of a name found the page: the other is not asked for.
        let p = plan(Source::Digi24, &query("Pop Ana", MatchMode::Author, Period::All), &Lookups::default(), NOW);
        cursor.positions = vec![Position { is_done: true, ..Default::default() }, Position { found: 3, is_done: true, ..Default::default() }];
        assert_eq!(cursor.next(&p, false), None);
    }
}
