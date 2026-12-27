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

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

use crate::archive::kanald_sitemap_urls;
use crate::dates::CalendarDay;
use crate::model::Source;
use crate::period::Period;
use crate::protv::{self, Volume};
use crate::protv_list;
use crate::resolver;
use crate::search::{terms, MatchMode, Sort};
use crate::subsites::{self, ProTvSubsite};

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
    /// Parts of the Știrile ProTV site (ids of [`crate::subsites`]); empty means all of it. Other
    /// outlets are not affected.
    pub subsites: BTreeSet<String>,
    /// No word was typed on purpose: everything the period and the parts of the site hold is wanted
    /// ("decembrie 2014"). Without it an empty text finds nothing.
    pub is_browsing: bool,
}

impl Query {
    /// Whether a story is about the query, whatever the filters.
    pub fn matches(&self, a: &crate::model::Article) -> bool {
        if self.is_browsing { true } else { crate::search::matches(a, &self.text, self.mode) }
    }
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
    pub(crate) fn new(format: Format, url: String) -> Endpoint {
        Endpoint { url, format, is_date_filtered: format == Format::Json }
    }
}

/// Alternative addresses of page N, best first. The one that answers for the first page is kept.
pub type Pages = Arc<dyn Fn(u32) -> Vec<Endpoint> + Send + Sync>;

/// About the page where an instant is, as things stand now: `(at, now)`.
pub type Estimate = Arc<dyn Fn(i64, i64) -> u32 + Send + Sync>;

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
    /// A closer first guess of the page where a day is, for listings measured beforehand.
    pub estimate: Option<Estimate>,
    /// Agerpres section, read by its own parser.
    pub agerpres_section: Option<&'static str>,
    /// Știrile ProTV's video archive, read by its own parser.
    pub is_video_archive: bool,
    /// Pages read in one step (listings whose pages rarely hold a match).
    pub pages_per_step: u32,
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
    /// Named in the progress line when it is no plain page ("arhiva video").
    pub label: Cow<'static, str>,
    pub kind: Kind,
    /// The listing is this journalist's own page: its stories carry their name.
    pub author: Option<String>,
    /// Words a story's headline must have (listings of everything: sections, sitemaps).
    pub words: Vec<String>,
    /// Only read during "Cercetare profundă", or when nothing before it found anything.
    pub is_deep: bool,
    /// Different spellings of the same address: once one finds stories, the others are skipped.
    pub group: Option<u32>,
    /// Index of the route this one replaces: read only when that one does not exist.
    pub stands_in_for: Option<usize>,
    /// Pause between two pages (Kanal D's robots.txt asks for 10 seconds between requests).
    pub pause: Option<Duration>,
    /// Starts at this instant even when no period was chosen (the older part of a long listing).
    pub before: Option<i64>,
    /// Steps this route gets for every one of the others, when routes take turns.
    pub turns: u32,
    /// The route is this person's topic page (see [`crate::model::Article::tagged_person`]).
    pub tagged_person: Option<String>,
}

/// Every route of one outlet for one search.
#[derive(Clone, Default)]
pub struct Plan {
    pub routes: Vec<ArchiveRoute>,
    /// The routes are parallel lists (Agerpres sections; Știrile ProTV's topics, sitemaps and
    /// videos): they are read in turns.
    pub is_interleaved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub page: u32,
    pub is_done: bool,
    /// Its address does not exist.
    pub is_missing: bool,
    /// Steps spent on this route.
    pub reads: u32,
    /// Stories this route gave so far.
    pub found: usize,
    /// The page where the period starts was already looked up.
    pub is_seeked: bool,
    /// Which of the route's alternative addresses answers.
    pub endpoint: Option<usize>,
    /// Sitemap files that did not answer: asked for again once the others are read.
    pub missed: Vec<usize>,
}

impl Default for Position {
    fn default() -> Position {
        Position { page: 1, is_done: false, is_missing: false, reads: 0, found: 0, is_seeked: false, endpoint: None, missed: Vec::new() }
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
                let (group, other) = (plan.routes[i].group, plan.routes[i].stands_in_for);
                !position(i).is_done
                    && other.is_none_or(|o| position(o).is_missing)
                    && (group.is_none() || !(0..plan.routes.len()).any(|o| o != i && plan.routes[o].group == group && position(o).found > 0))
            })
            .collect();
        let quick: Vec<usize> = open.iter().copied().filter(|&i| !plan.routes[i].is_deep).collect();
        let found_quickly = (0..plan.routes.len()).any(|i| !plan.routes[i].is_deep && position(i).found > 0);
        let candidates = if plan.is_interleaved && deep {
            open
        } else if !quick.is_empty() {
            quick
        } else if deep || !found_quickly {
            open
        } else {
            Vec::new()
        };
        let turn = |i: usize| position(i).reads / plan.routes[i].turns.max(1);
        if plan.is_interleaved { candidates.into_iter().min_by_key(|&i| (turn(i), i)) } else { candidates.first().copied() }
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
    /// Știrile ProTV topics that answer the words; None when the list could not be read.
    pub topics: Option<protv::Topics>,
}

const QUERY: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const HOTNEWS_FIELDS: &str = "date,date_gmt,link,title,excerpt,jetpack_featured_media_url,parsely";
const WORDPRESS_FIELDS: &str = "id,date,date_gmt,modified_gmt,link,title,excerpt,jetpack_featured_media_url,parsely,_links,_embedded&_embed=author,wp:featuredmedia";
pub(crate) const AGERPRES_SECTIONS: [(&str, f64); 3] = [("politic", 1.4), ("social", 2.0), ("economic", 1.6)];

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

pub(crate) fn html(url: impl Fn(u32) -> String + Send + Sync + 'static) -> Pages {
    Arc::new(move |page| vec![Endpoint::new(Format::Html, url(page))])
}

pub(crate) fn listing(endpoints: Pages, pager: Option<(&'static str, &str)>, full_page: usize) -> Listing {
    Listing {
        endpoints,
        pager: pager.map(|(parameter, path)| (parameter, path.to_string())),
        full_page,
        pages_per_day: None,
        estimate: None,
        agerpres_section: None,
        is_video_archive: false,
        pages_per_step: 1,
        checks_heading: false,
        is_search: false,
        subject: String::new(),
    }
}

pub(crate) fn route(kind: Kind) -> ArchiveRoute {
    ArchiveRoute { label: "pagina".into(), kind, author: None, words: Vec::new(), is_deep: false, group: None, stands_in_for: None, pause: None, before: None, turns: 1, tagged_person: None }
}

/// "Ultimele știri" of Știrile ProTV: every story, back to July 2008.
fn protv_everything(words: Vec<String>, per_step: u32) -> ArchiveRoute {
    ArchiveRoute {
        label: "Ultimele știri, pagina".into(),
        words,
        ..route(Kind::Listing(Listing { estimate: Some(Arc::new(protv_list::estimate)), pages_per_step: per_step, ..listing(html(protv_list::url), Some(("page", protv_list::PATH)), 40) }))
    }
}

/// The list of one part of the Știrile ProTV site, None when it has none.
fn protv_part(part: &'static ProTvSubsite, words: Vec<String>) -> Option<ArchiveRoute> {
    let pattern = part.archive_path_pattern.as_deref().filter(|_| !part.is_video_vertical)?;
    let last = pattern.split('?').next()?.trim_end_matches('/').rsplit('/').next()?;
    let pages = listing(html(move |page| part.archive_url(page).unwrap_or_default()), Some(("page", last)), 40);
    Some(ArchiveRoute { label: format!("{}, pagina", part.display_name).into(), words, turns: 3, ..route(Kind::Listing(Listing { pages_per_step: 3, ..pages })) })
}

/// The routes of Știrile ProTV, read in turns. `routes` holds the author pages already found.
fn protv_routes(mut routes: Vec<ArchiveRoute>, words: Vec<String>, is_author: bool, query: &Query, lookups: &Lookups, now: i64) -> Vec<ArchiveRoute> {
    let period = query.period;
    routes.iter_mut().for_each(|r| r.turns = 3);
    let turn = protv::first_sitemap_day().start();
    let is_old = period.start().is_some_and(|s| s < turn);
    // The words as typed stay when the topic list could not be read.
    let topics = lookups.topics.clone().unwrap_or(protv::Topics { whole: vec![words.join("-")], is_listed: true, partial: Vec::new() });
    let topic = |slug: &String| {
        let own = slug.clone();
        listing(html(move |page| protv::topic_url(&own, page)), Some(("page", slug)), 40)
    };
    for (index, slug) in topics.whole.iter().enumerate() {
        routes.push(ArchiveRoute {
            is_deep: is_author || index > 0,
            turns: if index == 0 { 3 } else { 1 },
            // Stories from before the author pages, filed by the site under the reporter's name.
            tagged_person: is_author.then(|| resolver::name_from_slug(slug)).flatten(),
            ..route(Kind::Listing(topic(slug)))
        });
    }
    if !is_author {
        routes.extend(topics.partial.iter().map(|slug| ArchiveRoute {
            words: words.clone(),
            is_deep: topics.is_listed,
            turns: 3,
            ..route(Kind::Listing(Listing { pages_per_step: 2, ..topic(slug) }))
        }));
        // The sitemaps begin in 2017; before that "Ultimele știri" holds every headline, 700 to 1,000
        // pages a year. A few days of it are read at once, a longer period with "Cercetare
        // profundă". With no period it is left for words that no topic covers.
        if is_old {
            routes.push(ArchiveRoute { is_deep: !period.spans_at_most(4), turns: 2, ..protv_everything(words.clone(), 4) });
        } else if period.is_all() && !topics.is_listed && topics.partial.is_empty() {
            routes.push(ArchiveRoute { is_deep: true, before: Some(turn), ..protv_everything(words.clone(), 4) });
        }
        // The chosen parts of the site have lists of their own, back to their first story.
        let parts: Vec<ArchiveRoute> = chosen(query).filter_map(|p| protv_part(p, words.clone())).collect();
        routes.splice(0..0, parts);
    }
    let volumes = protv::sitemap_volumes(period, now);
    // A reporter or presenter is often named only inside the story. With a period chosen, every
    // story of it is listed and its page read for the credit (`signoff`). A year is some 35,000
    // pages, so this is done for a month at most.
    if is_author && period.is_about_a_month() {
        let mut everything = Vec::new();
        if !volumes.is_empty() {
            everything.push(route(Kind::Sitemaps { volumes: volumes.clone(), per_page: 1 }));
        }
        if is_old {
            // Before the sitemaps a month is some 80 pages of the list.
            everything.insert(0, protv_everything(Vec::new(), 12));
        }
        routes.splice(0..0, everything);
    }
    // Headlines never carry the reporter's name, so sitemaps only serve subjects.
    if !is_author && !volumes.is_empty() {
        // One small file holds a month of headlines, so a year is read in one step, early.
        routes.push(ArchiveRoute { words: words.clone(), ..route(Kind::Sitemaps { volumes, per_page: 12 }) });
    }
    // Every clip since 2008, matched by its headline. With no period chosen it is read from both
    // ends of what the sitemaps cover: today's clips, and those from before 2017.
    let videos = ArchiveRoute {
        label: "arhiva video, pagina".into(),
        words,
        ..route(Kind::Listing(Listing {
            estimate: Some(Arc::new(protv::video_archive_page)),
            is_video_archive: true,
            pages_per_step: 3,
            ..listing(html(protv::video_archive_url), Some(("page", "arhiva")), 20)
        }))
    };
    routes.push(videos.clone());
    if period.is_all() {
        routes.push(ArchiveRoute { before: Some(turn), is_deep: true, ..videos });
    }
    routes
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
    if !has_archive(source) || (words.is_empty() && !query.is_browsing) {
        return plan;
    }
    if words.is_empty() {
        return browse_plan(source, query, now);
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
            plan.is_interleaved = true;
            plan.routes = protv_routes(std::mem::take(&mut plan.routes), words, is_author, query, lookups, now);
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
            plan.routes = agerpres_sections(&words);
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

fn agerpres_sections(words: &[String]) -> Vec<ArchiveRoute> {
    let section = |&(section, pace): &(&'static str, f64)| {
        let pages = html(move |page| format!("https://agerpres.ro/{section}/{page}"));
        let kind = Kind::Listing(Listing { pages_per_day: Some(pace), agerpres_section: Some(section), ..listing(pages, None, 5) });
        ArchiveRoute { label: format!("{section}, pagina").into(), words: words.to_vec(), ..route(kind) }
    };
    AGERPRES_SECTIONS.iter().map(section).collect()
}

fn chosen(query: &Query) -> impl Iterator<Item = &'static ProTvSubsite> + '_ {
    query.subsites.iter().filter_map(|id| subsites::by_id(id))
}

/// Every story of a period, or of a part of the Știrile ProTV site, when no word was typed
/// ("decembrie 2014").
fn browse_plan(source: Source, query: &Query, now: i64) -> Plan {
    let period = query.period;
    let mut plan = Plan::default();
    match source {
        Source::Protv => {
            // In turns: with several parts chosen, each shows its first stories.
            plan.is_interleaved = true;
            let parts = chosen(query).count();
            plan.routes = chosen(query).filter_map(|p| protv_part(p, Vec::new())).collect();
            if !period.is_all() {
                // Some parts lost their lists; their stories are among all the others.
                if parts == 0 || plan.routes.len() < parts {
                    plan.routes.push(protv_everything(Vec::new(), 3));
                } else if parts == 1 {
                    // The same, should the list not answer.
                    plan.routes.push(ArchiveRoute { stands_in_for: Some(0), ..protv_everything(Vec::new(), 3) });
                }
            }
        }
        Source::Digi24 => {
            let volumes = protv::months(crate::archive::digi24_first_day(), period, now, crate::archive::digi24_sitemap_url);
            plan.routes.push(route(Kind::Sitemaps { volumes, per_page: 1 }));
        }
        Source::Observator => plan.routes.push(route(Kind::ObservatorSitemaps)),
        Source::Kanald => plan.routes.push(route(Kind::Sitemaps { volumes: kanald_volumes(period, now), per_page: 1 })),
        Source::Agerpres => {
            plan.is_interleaved = true;
            plan.routes = agerpres_sections(&[]);
        }
        Source::Hotnews | Source::Custom(_) | Source::Web(_) => {
            let home = source.home().trim_end_matches('/').to_string();
            let fields = if source == Source::Hotnews { HOTNEWS_FIELDS } else { WORDPRESS_FIELDS };
            let range = window(period);
            let pages: Pages =
                Arc::new(move |page| vec![Endpoint::new(Format::Json, format!("{home}/wp-json/wp/v2/posts?per_page=100&page={page}&orderby=date&order=desc{range}&_fields={fields}"))]);
            plan.routes.push(route(Kind::Listing(listing(pages, None, 90))));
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
            Kind::Sitemaps { volumes, .. } => volumes.first().map_or("none", |v| v.urls[0].as_str()).to_string(),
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
        assert_eq!(topic, ["https://stirileprotv.ro/stiri-despre/stiri-iasi/?page=2", "https://stirileprotv.ro/sitemap/2019.12.xml", "https://stirileprotv.ro/video/arhiva/?page=2"]);
        let author = first_urls(Source::Protv, &query("NĂSTASE Rareș", MatchMode::Author, Period::All), &Lookups::default());
        assert_eq!(author[..2], ["https://stirileprotv.ro/autor/nastase-rares/?page=2", "https://stirileprotv.ro/autor/rares-nastase/?page=2"]);
    }

    #[test]
    fn protv_routes_take_turns_and_reach_the_years_before_the_sitemaps() {
        let known = |whole: &[&str], is_listed, partial: &[&str]| {
            let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
            Lookups { topics: Some(protv::Topics { whole: list(whole), is_listed, partial: list(partial) }), ..Default::default() }
        };
        // Words the site has a topic for: the topic three times for every turn of the others.
        let p = plan(Source::Protv, &query("cutremur", MatchMode::All, Period::All), &known(&["cutremur", "cutremur-vrancea"], true, &[]), NOW);
        assert_eq!(p.routes.len(), 5, "two topics, the sitemaps, today's clips and those from before 2017");
        let mut cursor = Cursor { positions: vec![Position::default(); 5] };
        let mut order = Vec::new();
        for _ in 0..7 {
            let next = cursor.next(&p, true).unwrap();
            cursor.positions[next].reads += 1;
            order.push(next);
        }
        assert_eq!(order, [0, 0, 0, 1, 2, 3, 4]);
        // A year without sitemaps: "Ultimele știri" holds every headline, read in depth.
        let q = query("ghiozdan furat", MatchMode::Title, Period::Year { year: 2012 });
        let old = first_urls(Source::Protv, &q, &known(&["ghiozdan-furat"], false, &[]));
        assert_eq!(old, ["stiri-despre/ghiozdan-furat", "ultimele-stiri", "video/arhiva"].map(|p| format!("https://stirileprotv.ro/{p}/?page=2")));
        let p = plan(Source::Protv, &q, &known(&["ghiozdan-furat"], false, &[]), NOW);
        assert!(p.routes[1].is_deep && p.routes[1].words == ["ghiozdan", "furat"]);
        let few_days = Period::Range { from: CalendarDay::new(2012, 5, 14).unwrap(), to: CalendarDay::new(2012, 5, 16).unwrap() };
        assert!(!plan(Source::Protv, &query("buget", MatchMode::All, few_days), &known(&["buget"], true, &[]), NOW).routes[1].is_deep);
        // With no period it is left for words that no topic covers, from 2017 back.
        let rare = plan(Source::Protv, &query("ghiozdan furat", MatchMode::All, Period::All), &known(&["ghiozdan-furat"], false, &[]), NOW);
        assert_eq!(rare.routes[1].before, Some(protv::first_sitemap_day().start()));
        // A reporter in one month: every story of that month is listed first.
        let month = Period::Range { from: CalendarDay::new(2012, 5, 1).unwrap(), to: CalendarDay::new(2012, 5, 31).unwrap() };
        let credits = first_urls(Source::Protv, &query("Paula Herlo", MatchMode::Author, month), &Lookups::default());
        assert_eq!(credits[0], "https://stirileprotv.ro/ultimele-stiri/?page=2");
        assert!(credits.contains(&"https://stirileprotv.ro/autor/paula-herlo/?page=2".to_string()) && !credits.iter().any(|u| u.contains("sitemap")));
    }

    #[test]
    fn a_chosen_part_of_the_site_is_read_from_its_own_list() {
        let parts = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let q = Query { subsites: parts(&["inspectorul-pro"]), ..query("spital", MatchMode::All, Period::All) };
        assert_eq!(first_urls(Source::Protv, &q, &Lookups::default())[0], "https://stirileprotv.ro/stiri/inspectorul-pro/?page=2");
        // No words: everything of a period or of a part.
        let may = Period::Range { from: CalendarDay::new(2014, 5, 1).unwrap(), to: CalendarDay::new(2014, 5, 31).unwrap() };
        let browse = |period, ids: &[&str]| Query { is_browsing: true, subsites: parts(ids), ..query("", MatchMode::All, period) };
        assert!(plan(Source::Protv, &query("", MatchMode::All, may), &Lookups::default(), NOW).routes.is_empty(), "an empty text finds nothing");
        assert_eq!(first_urls(Source::Protv, &browse(may, &[]), &Lookups::default()), ["https://stirileprotv.ro/ultimele-stiri/?page=2"]);
        assert_eq!(first_urls(Source::Protv, &browse(Period::All, &["ibani"]), &Lookups::default()), ["https://stirileprotv.ro/stiri/ibani/?page=2"]);
        // A part without a list of its own is found among all the others.
        assert_eq!(first_urls(Source::Protv, &browse(may, &["economie"]), &Lookups::default()), ["https://stirileprotv.ro/ultimele-stiri/?page=2"]);
        let one = plan(Source::Protv, &browse(may, &["ibani"]), &Lookups::default(), NOW);
        assert_eq!(one.routes[1].stands_in_for, Some(0));
        let mut cursor = Cursor { positions: vec![Position { is_done: true, ..Default::default() }] };
        assert_eq!(cursor.next(&one, true), None, "its own list was read to the end");
        cursor.positions[0].is_missing = true;
        assert_eq!(cursor.next(&one, true), Some(1), "it has no list any more");
        for source in Source::ALL {
            let urls = first_urls(source, &browse(may, &[]), &Lookups::default());
            assert!(!urls.is_empty(), "{source:?}");
        }
        assert_eq!(first_urls(Source::Digi24, &browse(may, &[]), &Lookups::default()), ["https://www.digi24.ro/sitemaps/sitemap-articles-2014-05.xml"]);
        assert!(first_urls(Source::Hotnews, &browse(may, &[]), &Lookups::default())[0].contains("after=2014-04-30T21:00:00&before=2014-06-01T03:00:00"));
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
        let p = plan(Source::Observator, &query("buget", MatchMode::All, Period::All), &Lookups::default(), NOW);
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
