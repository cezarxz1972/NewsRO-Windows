//! All-time search, "Cercetare profundă". Matches of the local index show at once; then every
//! outlet's archive is read page by page, each outlet with its own count, state and "Reîncearcă".
//!
//! Research reads further (more pages, sitemaps of past years). It turns itself on for journalists
//! and past periods. "Încarcă articole mai vechi" goes on from where each outlet stopped.
//!
//! Rows are then read from their own pages: real headline, exact date, byline, picture and video.
//! Stories only their page can place (no date in a period, no byline, "Doar video") stay hidden
//! until it is read. Hits whose page never mentions the query are dropped and never stored.
//!
//! One task owns a search ([`run`]) and everything it starts; dropping its command channel ends
//! it. A hidden window changes nothing for the archives asked for: they are read to the end, which
//! is never more than a set number of pages. Only pages that would complete rows nobody sees wait.
//! When the computer goes to sleep every request stops, and each outlet goes on from the same
//! place afterwards.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::future::join_all;
use serde::Serialize;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::author::is_desk;
use crate::dates::{now_ms, CalendarDay};
use crate::day_archive::waiting;
use crate::extract::{extract_article, extract_page_meta};
use crate::hygiene::main_content;
use crate::model::{Article, ExtractionMethod, Source};
use crate::gate::is_slow;
use crate::net::{telling_waits, OnWait};
use crate::plan::{Cursor, Query};
use crate::protv::is_video_page;
use crate::reader::{State, Step, NO_ANSWER};
use crate::resolver;
use crate::search::{sort_results, terms, MatchMode, Sort};
use crate::service::Engine;
use crate::store::{Filter, Hydrated};
use crate::subsites;
use crate::text::{counted, normalize, plain_text, slug};

/// Pages per outlet: a normal search, a deep one, one "Încarcă articole mai vechi".
const QUICK_PAGES: u32 = 3;
const DEEP_PAGES: u32 = 12;
const OLDER_PAGES: u32 = 3;
const LOCAL_PAGE: usize = 200;
/// Most matches taken from the headline archive, and from the name index.
const GATHERED: usize = 500;
/// Rows sent to the window at once.
pub const SHOWN_STEP: usize = 60;
/// Rows read as soon as results land; the rest follow as they scroll into view.
const READ_DEPTH: usize = 50;
const READ_BATCH: usize = 24;
/// The same for a site that allows few pages: the rows on screen may be others before long.
const SLOW_BATCH: usize = 4;
/// Pages read per search only to find out whether a hidden story belongs in it, and how many more
/// each "Încarcă articole mai vechi" allows.
const UNDECIDED_BUDGET: usize = 120;
const UNDECIDED_STEP: usize = 60;
/// A name searched in one month: every story of it is read (about 2 s each, so hours).
const CREDIT_BUDGET: usize = 6000;
const LOCAL_DELAY: Duration = Duration::from_millis(120);
const ARCHIVE_DELAY: Duration = Duration::from_millis(280);
/// Arriving pages are gathered before the window hears of them.
const GATHER: Duration = Duration::from_millis(350);

// ---------- Results ----------

/// What a search shows out of everything it found.
#[derive(Debug, Clone, Default)]
pub struct Results {
    pub articles: Vec<Article>,
    /// Per outlet, whatever outlet is selected.
    pub counts: HashMap<Source, usize>,
    pub total: usize,
    pub video_count: usize,
    /// Oldest and newest known day among `articles`.
    pub days: Option<(CalendarDay, CalendarDay)>,
    /// Left out only because a fact is missing (date in a period, video in "Doar video", byline in
    /// an author search), the likeliest first.
    pub undecided: Vec<Article>,
}

/// `local`: ids of matches of the local index (their words, also in the body, are known to match).
pub fn build<'a>(found: impl Iterator<Item = &'a Article>, local: &HashSet<String>, query: &Query) -> Results {
    let mut results = Results::default();
    let found: Vec<&Article> = found.collect();
    // A story and the page of its clip ("/video/play/…") share their headline: the story stays.
    let stories: HashSet<String> = if found.iter().any(|a| is_video_page(&a.url)) {
        found.iter().filter(|a| a.source == Source::Protv && !is_video_page(&a.url)).map(|a| slug(&a.url)).collect()
    } else {
        HashSet::new()
    };
    for a in found {
        if !stories.is_empty() && is_video_page(&a.url) && stories.contains(&slug(&a.url)) {
            continue;
        }
        if a.source == Source::Protv && !query.subsites.is_empty() && !subsites::contains(&a.url, &query.subsites) {
            continue;
        }
        let is_dated = a.has_verified_date();
        if is_dated && !query.period.contains(a.published_at) {
            continue;
        }
        let mut is_undecided = !is_dated && !query.period.is_all();
        // Outlets matched "Toate" themselves (often on the body); titles and bylines are ours to check.
        let is_tagged = query.mode == MatchMode::Author && resolver::matches(a.tagged_person.as_deref(), &query.text);
        if query.mode != MatchMode::All && !local.contains(&a.id) && !is_tagged && !query.matches(a) {
            if query.mode == MatchMode::Title || a.author.as_deref().is_some_and(|n| !is_desk(n)) {
                continue;
            }
            is_undecided = true;
        }
        if query.video_only && !a.shows_video() {
            if a.has_video.is_some() {
                continue;
            }
            is_undecided = true;
        }
        let is_selected = query.sources.is_empty() || query.sources.contains(&a.source);
        if is_undecided {
            if is_selected {
                results.undecided.push(a.clone());
            }
            continue;
        }
        *results.counts.entry(a.source).or_default() += 1;
        results.total += 1;
        if !is_selected {
            continue;
        }
        results.video_count += usize::from(a.shows_video());
        if is_dated {
            let day = CalendarDay::containing(a.published_at);
            results.days = Some(results.days.map_or((day, day), |(first, last)| (first.min(day), last.max(day))));
        }
        results.articles.push(a.clone());
    }
    results.articles = sort_results(std::mem::take(&mut results.articles), &query.text, query.sort);
    // An undated story carries the last moment it can have been published at: the closer to the
    // period, the likelier it belongs in it.
    let end = query.period.end();
    results.undecided.sort_by_cached_key(|a| match end {
        Some(end) if !a.has_verified_date() => (true, (a.published_at - end).abs(), a.id.clone()),
        _ => (false, -a.published_at, a.id.clone()),
    });
    results
}

impl Results {
    /// "96 de articole · 34 video · Apr 2020 – Dec 2026".
    pub fn summary(&self) -> String {
        let month = |d: CalendarDay| {
            let name = d.short_month();
            format!("{}{} {}", name[..1].to_uppercase(), &name[1..], d.year)
        };
        let mut parts = vec![counted(self.articles.len(), "articol", "articole")];
        if self.video_count > 0 {
            parts.push(format!("{} video", self.video_count));
        }
        if let Some((first, last)) = self.days {
            let (first, last) = (month(first), month(last));
            parts.push(if first == last { first } else { format!("{first} – {last}") });
        }
        parts.join(" · ")
    }
}

/// What one outlet gave so far.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub state: State,
    pub pages: u32,
    pub cursor: Cursor,
    /// What is being read now ("pagina 4", "arhiva mar – iun 2022").
    pub note: Option<String>,
}

/// "Cercetare profundă Știrile ProTV · pagina 4 · 64 de știri (28 video)".
pub fn progress_line(statuses: &HashMap<Source, Status>, order: &[Source], is_deep: bool, results: &Results) -> String {
    let busy: Vec<Source> = order.iter().copied().filter(|s| statuses.get(s).is_some_and(|s| s.state == State::Loading)).collect();
    let note = |s: &Source| statuses.get(s).and_then(|s| s.note.clone());
    let mut parts = vec![if is_deep { "Cercetare profundă" } else { "Se caută în arhive" }.to_string()];
    if let [only] = busy[..] {
        parts[0] += &format!(" {}", only.display_name());
        parts.extend(note(&only));
    } else {
        parts.extend(busy.iter().take(2).map(|s| note(s).map_or(s.display_name().to_string(), |n| format!("{} {n}", s.display_name()))));
        match busy.len() {
            0..=2 => {}
            3 => parts.push("încă o sursă".into()),
            n => parts.push(format!("încă {} surse", n - 2)),
        }
    }
    let count = counted(results.articles.len(), "știre", "știri");
    parts.push(if results.video_count > 0 { format!("{count} ({} video)", results.video_count) } else { count });
    parts.join(" · ")
}

/// The facts of a result's own page, and whether the story itself mentions the query.
pub(crate) fn judge(a: &Article, html: &str, query: &Query) -> (Hydrated, bool) {
    let meta = extract_page_meta(html, &a.url);
    let mut page = Hydrated {
        author: meta.author,
        published: meta.published,
        modified: meta.modified,
        title: meta.title,
        summary: meta.summary,
        image: meta.image,
        has_video: Some(meta.has_video),
        video_duration: meta.video_duration,
    };
    // Everything the period holds is wanted.
    if query.is_browsing {
        return (page, true);
    }
    if query.mode == MatchMode::Author {
        // An author page lists the story under this journalist: a page signed by someone else
        // (co-authors, the editor on duty) does not undo that.
        if let Some(known) = a.author.as_deref().filter(|k| resolver::matches(Some(k), &query.text) && !resolver::matches(page.author.as_deref(), &query.text)) {
            page.author = Some(match page.author.take().filter(|p| !is_desk(p)) {
                Some(other) => format!("{known}, {other}"),
                None => known.to_string(),
            });
        }
        let mentions = resolver::matches(page.author.as_deref().or(a.author.as_deref()), &query.text);
        return (page, mentions);
    }
    let title = page.title.as_deref().filter(|_| a.is_bare()).unwrap_or(&a.title).to_string();
    let read = Article { title, summary: format!("{} {}", a.summary, page.summary.as_deref().unwrap_or("")), author: page.author.clone(), ..a.clone() };
    if query.matches(&read) {
        return (page, true);
    }
    if query.mode == MatchMode::Title {
        return (page, false);
    }
    let mut text = plain_text(&main_content(html));
    let content = extract_article(html, &a.url, "", "");
    if content.method != ExtractionMethod::FeedSummary {
        content.blocks.iter().filter_map(|b| b.text()).for_each(|t| text += &format!(" {t}"));
    }
    let text = normalize(&format!("{} {} {text}", read.title, read.summary));
    let words: HashSet<&str> = text.split_whitespace().collect();
    let mentions = terms(&query.text).iter().all(|t| words.contains(t.as_str()) || words.iter().any(|w| w.starts_with(t.as_str())));
    (page, mentions)
}

// ---------- The search as the window sees it ----------

#[derive(Debug, Clone)]
pub enum Command {
    Filter { sort: Sort, sources: Vec<Source>, video_only: bool },
    /// The "Cercetare profundă" switch.
    Deep(bool),
    /// "Oprește": what was found stays, and every outlet can go on later.
    Stop,
    Retry(Source),
    /// "Încarcă articole mai vechi".
    Older,
    /// More of the rows already found.
    Show(usize),
    /// Rows scrolled into view.
    Appeared(Vec<String>),
    /// The window is hidden (true) or on screen again.
    Hidden(bool),
    /// The computer goes to sleep / is awake again.
    Pause,
    Resume,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutletStatus {
    pub source: Source,
    /// "idle", "loading", "hasMore", "complete", "failed"
    pub state: &'static str,
    /// The pages read, or why there are none.
    pub text: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// The first rows of the result, at most as many as asked for.
    pub articles: Vec<Article>,
    /// How many there are in all.
    pub found: usize,
    pub total: usize,
    pub video_count: usize,
    /// Hidden stories whose own page is still being read ("se verifică").
    pub checking: usize,
    pub summary: String,
    /// Set while archives are being read.
    pub progress: Option<String>,
    pub is_deep: bool,
    pub is_loading_older: bool,
    pub can_load_older: bool,
    pub outlets: Vec<OutletStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Search,
    Research,
    Older,
}

#[derive(Clone)]
struct Reading {
    sources: Vec<Source>,
    pages: u32,
    is_deep: bool,
    purpose: Purpose,
    stop: CancellationToken,
}

enum Event {
    /// `asked`: the filters it answers.
    Local { hits: Vec<Article>, asked: (bool, bool) },
    /// Matches of what was gathered beforehand. `is_sure`: they are about the query, whatever their
    /// headline says.
    Gathered { hits: Vec<Article>, is_sure: bool },
    /// The debounce is over: the archives may be asked.
    Begin,
    Page { run: u64, source: Source, step: Box<Step>, goes_on: bool },
    /// Why an outlet's next page takes a while.
    Note { run: u64, source: Source, note: String },
    RunDone(u64),
    /// None: the page did not load. false: the story does not mention the query.
    Row { id: String, read: Option<Box<(Article, bool)>> },
    LaneDone { lane: u64, source: Source, is_dead: bool },
}

struct Search {
    engine: Arc<Engine>,
    query: Query,
    choice: Option<bool>,
    outlets: Vec<Source>,
    events: UnboundedSender<Event>,
    /// Ends with the search.
    all: CancellationToken,

    pool: HashMap<String, Article>,
    local: HashSet<String>,
    local_offset: usize,
    local_has_more: bool,
    statuses: HashMap<Source, Status>,
    seen: HashMap<Source, HashSet<String>>,
    runs: HashMap<u64, Reading>,
    last_run: u64,
    /// Outlets already read in depth.
    researched: HashSet<Source>,
    is_starting: bool,
    starter: CancellationToken,

    /// The rows of each outlet are read apart, so one that asks for patience holds nobody up.
    lanes: HashMap<Source, (u64, CancellationToken)>,
    last_lane: u64,
    /// Outlets whose hidden stories are not read before "Încarcă articole mai vechi": nothing of
    /// theirs loads any more, or the site allows no more pages for a while.
    resting: HashSet<Source>,
    /// Rows sent to be read, and those read.
    queued: HashSet<String>,
    read: HashSet<String>,
    /// Hidden stories already compared with what earlier searches read.
    recalled: HashSet<String>,
    appeared: Vec<String>,
    undecided_left: usize,
    /// Hits whose page proved they do not mention the query, and those it confirmed.
    evicted: HashSet<String>,
    confirmed: HashSet<String>,

    is_hidden: bool,
    is_paused: bool,
    paused_runs: Vec<Reading>,
    must_start: bool,

    results: Results,
    shown: usize,
    is_stale: bool,
}

/// A journalist looked for in one month: every story of it is read for their name.
fn reads_credits(query: &Query) -> bool {
    query.mode == MatchMode::Author && !query.is_browsing && query.period.is_about_a_month()
}

/// Runs one search until `commands` is closed; `show` hears of every change.
pub async fn run(engine: Arc<Engine>, query: Query, deep: Option<bool>, mut commands: UnboundedReceiver<Command>, mut show: impl FnMut(Snapshot) + Send) {
    let (events, mut inbox) = unbounded_channel();
    let all = CancellationToken::new();
    let _stop_everything = all.clone().drop_guard();
    let outlets = Source::active();
    let mut search = Search {
        choice: deep,
        statuses: outlets.iter().map(|s| (*s, Status::default())).collect(),
        outlets,
        events,
        starter: all.child_token(),
        all,
        pool: HashMap::new(),
        local: HashSet::new(),
        local_offset: 0,
        local_has_more: false,
        seen: HashMap::new(),
        runs: HashMap::new(),
        last_run: 0,
        researched: HashSet::new(),
        is_starting: false,
        lanes: HashMap::new(),
        last_lane: 0,
        resting: HashSet::new(),
        queued: HashSet::new(),
        read: HashSet::new(),
        recalled: HashSet::new(),
        appeared: Vec::new(),
        undecided_left: if reads_credits(&query) { CREDIT_BUDGET } else { UNDECIDED_BUDGET },
        evicted: HashSet::new(),
        confirmed: HashSet::new(),
        is_hidden: engine.is_paused(),
        is_paused: false,
        paused_runs: Vec::new(),
        must_start: false,
        results: Results::default(),
        shown: SHOWN_STEP,
        is_stale: true,
        engine,
        query,
    };
    search.start();
    let mut due = Some(Instant::now());
    loop {
        let wake = async {
            match due {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            command = commands.recv() => {
                let Some(command) = command else { return };
                if let Command::Appeared(ids) = command {
                    // Rows that scroll by together are read together.
                    search.appeared.extend(ids);
                    due.get_or_insert(Instant::now() + GATHER);
                } else {
                    // What the person clicked shows at once.
                    search.obey(command);
                    due = Some(Instant::now());
                }
            }
            () = wake => {
                due = None;
                let is_stale = std::mem::take(&mut search.is_stale);
                if is_stale {
                    search.results = build(search.pool.values(), &search.local, &search.query);
                }
                search.read_rows();
                if is_stale {
                    show(search.snapshot());
                }
                // Names already known from an earlier reading changed the result.
                if search.is_stale {
                    due = Some(Instant::now());
                }
            }
            Some(event) = inbox.recv() => {
                if search.take(event) {
                    due.get_or_insert(Instant::now() + GATHER);
                }
            }
        }
    }
}

impl Search {
    /// "Cercetare profundă": what the person chose, else on for journalists and past periods.
    fn is_deep(&self) -> bool {
        self.choice.unwrap_or(self.query.mode == MatchMode::Author || self.query.period.is_past(now_ms()))
    }

    /// The outlets research and "mai vechi" read: the selected ones, or all.
    fn targets(&self) -> Vec<Source> {
        if self.query.sources.is_empty() { self.asked() } else { self.query.sources.clone() }
    }

    /// The outlets a search asks at all: parts of one site are asked of that site alone.
    fn asked(&self) -> Vec<Source> {
        if self.query.subsites.is_empty() { self.outlets.clone() } else { vec![Source::Protv] }
    }

    fn status(&mut self, source: Source) -> &mut Status {
        self.statuses.entry(source).or_default()
    }

    // ---------- Start, pause, commands ----------

    fn start(&mut self) {
        if self.is_paused {
            self.must_start = true;
            return;
        }
        self.is_starting = true;
        self.starter = self.all.child_token();
        let (engine, query, events, stop) = (self.engine.clone(), self.query.clone(), self.events.clone(), self.starter.clone());
        tokio::spawn(async move {
            // Typing fast would otherwise queue one search per letter.
            let work = async {
                tokio::time::sleep(LOCAL_DELAY).await;
                let hits = local_page(&engine, &query, 0).await;
                let _ = events.send(Event::Local { hits, asked: local_filters(&query) });
                gathered(&engine, &query, &events).await;
                tokio::time::sleep(ARCHIVE_DELAY).await;
                let _ = events.send(Event::Begin);
            };
            stop.run_until_cancelled(work).await;
        });
    }

    fn ask_local(&mut self) {
        let (engine, query, offset, events, stop) = (self.engine.clone(), self.query.clone(), self.local_offset, self.events.clone(), self.all.clone());
        tokio::spawn(async move {
            let work = async {
                let hits = local_page(&engine, &query, offset).await;
                let _ = events.send(Event::Local { hits, asked: local_filters(&query) });
                if offset == 0 {
                    gathered(&engine, &query, &events).await;
                }
            };
            stop.run_until_cancelled(work).await;
        });
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Filter { sort, sources, video_only } => {
                if sources != self.query.sources {
                    self.shown = SHOWN_STEP;
                }
                let asked = local_filters(&self.query);
                self.query.sort = sort;
                self.query.sources = sources;
                self.query.video_only = video_only;
                if asked != local_filters(&self.query) {
                    // The local index is asked again: its next matches are others under this filter.
                    self.local_offset = 0;
                    self.ask_local();
                }
                // Every outlet was searched already; the ones in front are also read in depth.
                self.go_deeper();
            }
            Command::Deep(is_on) => {
                if is_on != self.is_deep() {
                    self.choice = Some(is_on);
                    if is_on {
                        self.researched.clear();
                        self.go_deeper();
                    } else {
                        self.stop_runs(|r| r.is_deep);
                    }
                }
            }
            Command::Stop => {
                self.starter.cancel();
                self.is_starting = false;
                self.stop_runs(|_| true);
                self.paused_runs.clear();
                if self.is_deep() {
                    self.choice = Some(false);
                }
            }
            Command::Retry(source) => {
                let is_deep = self.is_deep();
                let (pages, purpose) = if is_deep { (DEEP_PAGES, Purpose::Research) } else { (QUICK_PAGES, Purpose::Search) };
                self.resting.remove(&source);
                self.read(vec![source], pages, is_deep, purpose);
            }
            Command::Older => {
                self.undecided_left += if reads_credits(&self.query) { CREDIT_BUDGET } else { UNDECIDED_STEP };
                self.resting.clear();
                if std::mem::take(&mut self.local_has_more) {
                    self.ask_local();
                }
                self.shown += SHOWN_STEP;
                self.read(self.targets(), OLDER_PAGES, true, Purpose::Older);
            }
            Command::Show(count) => self.shown = self.shown.max(count),
            Command::Appeared(_) => {}
            Command::Hidden(is_hidden) => {
                self.is_hidden = is_hidden;
                if !self.may_read_rows() {
                    self.stop_rows();
                }
            }
            Command::Pause => self.pause(),
            Command::Resume => self.resume(),
        }
        self.is_stale = true;
    }

    fn pause(&mut self) {
        if std::mem::replace(&mut self.is_paused, true) {
            return;
        }
        self.must_start |= std::mem::take(&mut self.is_starting);
        self.starter.cancel();
        self.paused_runs.extend(self.runs.values().cloned());
        self.stop_runs(|_| true);
        self.stop_rows();
    }

    fn stop_rows(&mut self) {
        for (_, stop) in std::mem::take(&mut self.lanes).into_values() {
            stop.cancel();
        }
        // Unfinished rows may be asked for again.
        self.queued.retain(|id| self.read.contains(id));
    }

    /// Reading a journalist's month is itself the search; other pages only complete rows on screen.
    fn may_read_rows(&self) -> bool {
        !self.is_paused && (!self.is_hidden || reads_credits(&self.query))
    }

    fn resume(&mut self) {
        if !std::mem::take(&mut self.is_paused) {
            return;
        }
        if std::mem::take(&mut self.must_start) {
            self.start();
        }
        for run in std::mem::take(&mut self.paused_runs) {
            self.read(run.sources, run.pages, run.is_deep, run.purpose);
        }
    }

    // ---------- Reading the archives ----------

    /// Reads up to `pages` more pages of each outlet from where it stopped.
    fn read(&mut self, wanted: Vec<Source>, pages: u32, is_deep: bool, purpose: Purpose) {
        let busy: HashSet<Source> = self.runs.values().flat_map(|r| r.sources.clone()).collect();
        let sources: Vec<Source> = wanted
            .into_iter()
            .filter(|s| !busy.contains(s) && matches!(self.status(*s).state, State::HasMore | State::Idle | State::Failed(_)))
            .collect();
        if sources.is_empty() {
            return;
        }
        let stop = self.all.child_token();
        let run = Reading { sources: sources.clone(), pages, is_deep, purpose, stop: stop.clone() };
        if self.is_paused {
            self.paused_runs.push(run);
            return;
        }
        if purpose == Purpose::Research {
            self.researched.extend(&sources);
        }
        // A whole month takes one step per section before the other routes get theirs.
        let pages = if reads_credits(&self.query) { pages.max(DEEP_PAGES) } else { pages };
        self.last_run += 1;
        let id = self.last_run;
        self.runs.insert(id, run);
        // Filters only change what is shown; every outlet is asked for everything.
        let query = Query { sources: Vec::new(), video_only: false, ..self.query.clone() };
        let starts: Vec<(Source, Cursor)> = sources
            .into_iter()
            .map(|source| {
                let status = self.status(source);
                status.state = State::Loading;
                (source, status.cursor.clone())
            })
            .collect();
        let (engine, events) = (self.engine.clone(), self.events.clone());
        tokio::spawn(async move {
            let mut outlets = Vec::new();
            for (source, cursor) in starts {
                outlets.push(harvest(&engine, &query, source, cursor, pages, is_deep, id, &events));
            }
            let work = async {
                join_all(outlets).await;
                let _ = events.send(Event::RunDone(id));
            };
            stop.run_until_cancelled(work).await;
        });
    }

    fn go_deeper(&mut self) {
        if self.is_deep() && !self.is_starting && !self.must_start {
            let fresh = self.targets().into_iter().filter(|s| !self.researched.contains(s)).collect();
            self.read(fresh, DEEP_PAGES, true, Purpose::Research);
        }
    }

    fn stop_runs(&mut self, which: impl Fn(&Reading) -> bool) {
        let stopped: Vec<u64> = self.runs.iter().filter(|(_, r)| which(r)).map(|(id, _)| *id).collect();
        for id in stopped {
            let Some(run) = self.runs.remove(&id) else { continue };
            run.stop.cancel();
            for source in run.sources {
                let status = self.status(source);
                if status.state == State::Loading {
                    status.state = if status.pages > 0 { State::HasMore } else { State::Idle };
                }
            }
        }
    }

    /// Whether the window should hear of it.
    fn take(&mut self, event: Event) -> bool {
        match event {
            Event::Local { hits, asked } => {
                if asked != local_filters(&self.query) {
                    return false;
                }
                self.local_offset += hits.len();
                self.local_has_more = hits.len() >= LOCAL_PAGE;
                for a in hits {
                    self.local.insert(a.id.clone());
                    self.merge(a);
                }
            }
            Event::Gathered { hits, is_sure } => {
                for a in hits {
                    if self.evicted.contains(&a.id) {
                        continue;
                    }
                    if is_sure {
                        self.local.insert(a.id.clone());
                    }
                    self.merge(a);
                }
            }
            Event::Begin => {
                self.is_starting = false;
                self.go_deeper();
                // Those not read in depth get their first pages.
                self.read(self.asked(), QUICK_PAGES, false, Purpose::Search);
            }
            Event::Page { run, source, step, goes_on } => {
                if !self.runs.contains_key(&run) {
                    return false;
                }
                self.take_page(source, *step, goes_on);
            }
            Event::Note { run, source, note } => {
                if !self.runs.contains_key(&run) {
                    return false;
                }
                self.status(source).note = Some(note);
            }
            Event::RunDone(id) => {
                if self.runs.remove(&id).is_none() {
                    return false;
                }
                self.go_deeper();
            }
            Event::Row { id, read } => {
                self.read.insert(id.clone());
                match read.map(|r| *r) {
                    Some((mut a, true)) => {
                        self.confirmed.insert(id.clone());
                        if let Some(known) = self.pool.get(&id) {
                            a.merge(known);
                        }
                        self.pool.insert(id, a);
                    }
                    // The outlet itself files the story under this person.
                    Some((_, false)) if self.query.mode == MatchMode::Author && self.pool.get(&id).is_some_and(|a| a.tagged_person.is_some()) => {}
                    Some((_, false)) => {
                        self.pool.remove(&id);
                        self.evicted.insert(id);
                    }
                    None => return false,
                }
            }
            Event::LaneDone { lane, source, is_dead } => {
                if self.lanes.get(&source).is_none_or(|(id, _)| *id != lane) {
                    return false;
                }
                self.lanes.remove(&source);
                // Nothing loads any more (offline, or the site wants a pause): no point in going on.
                if is_dead {
                    self.resting.insert(source);
                }
            }
        }
        self.is_stale = true;
        true
    }

    fn take_page(&mut self, source: Source, step: Step, goes_on: bool) {
        let status = self.status(source);
        status.cursor = step.cursor;
        status.note = step.note;
        status.state = if goes_on { State::Loading } else { step.state };
        let Some(articles) = step.articles.filter(|_| step.did_read) else { return };
        status.pages += 1;
        let seen = self.seen.entry(source).or_default();
        let mut fresh: Vec<Article> = articles.into_iter().filter(|a| seen.insert(a.id.clone()) && !self.evicted.contains(&a.id) && !a.is_noise).collect();
        let _ = self.engine.store().apply_known(&mut fresh);
        // Hits that name the query in their own headline, summary or byline are indexed at once;
        // the rest only once their page confirms them.
        let (mut sure, rest): (Vec<Article>, Vec<Article>) = fresh.into_iter().partition(|a| self.query.matches(a));
        let _ = self.engine.store().upsert_articles_at(&mut sure, now_ms());
        self.confirmed.extend(sure.iter().map(|a| a.id.clone()));
        sure.into_iter().chain(rest).for_each(|a| self.merge(a));
    }

    fn merge(&mut self, a: Article) {
        match self.pool.get_mut(&a.id) {
            Some(known) => known.merge(&a),
            None => {
                self.pool.insert(a.id.clone(), a);
            }
        }
    }

    // ---------- Rows read from their own pages ----------

    fn needs_page(&self, a: &Article) -> bool {
        if self.queued.contains(&a.id) {
            return false;
        }
        let is_confirmed = self.local.contains(&a.id) || self.confirmed.contains(&a.id) || self.query.matches(a);
        !is_confirmed || !a.has_verified_date() || a.is_bare() || (a.author.is_none() && !self.engine.store().needs_hydration(std::slice::from_ref(a)).is_empty())
    }

    /// Reading a month takes hours: pages read in an earlier search are not read again. The name
    /// found on them was kept.
    fn skip_read(&mut self) {
        if !reads_credits(&self.query) {
            return;
        }
        let waiting: Vec<String> = self.results.undecided.iter().map(|a| &a.id).filter(|id| !self.queued.contains(*id) && !self.recalled.contains(*id)).cloned().collect();
        self.recalled.extend(waiting.iter().cloned());
        for (id, author) in self.engine.store().known_authors(&waiting).unwrap_or_default() {
            if let (Some(name), Some(a)) = (author, self.pool.get_mut(&id)) {
                if a.author.as_deref().is_none_or(is_desk) {
                    a.author = Some(name);
                    self.is_stale = true;
                }
            }
            self.queued.insert(id.clone());
            self.read.insert(id);
        }
    }

    /// Rows just scrolled to, then the first rows, then hidden stories only their page can place.
    fn read_rows(&mut self) {
        if !self.may_read_rows() {
            return;
        }
        self.skip_read();
        let is_patient = reads_credits(&self.query);
        let most = |a: &Article| if is_slow(&a.url) { SLOW_BATCH } else { READ_BATCH };
        let (mut appeared, mut taken) = (std::mem::take(&mut self.appeared), HashSet::new());
        let mut lanes: HashMap<Source, Vec<(Article, bool)>> = HashMap::new();
        let shown = appeared.iter().filter_map(|id| self.pool.get(id)).chain(self.results.articles.iter().take(READ_DEPTH));
        for a in shown.filter(|a| !self.lanes.contains_key(&a.source) && self.needs_page(a)) {
            let rows = lanes.entry(a.source).or_default();
            if rows.len() < most(a) && taken.insert(a.id.clone()) {
                rows.push((a.clone(), self.local.contains(&a.id)));
            }
        }
        // Rows of an outlet that is still busy are asked for once it is done.
        appeared.retain(|id| !taken.contains(id) && self.pool.get(id).is_some_and(|a| self.needs_page(a)));
        for a in &self.results.undecided {
            if self.undecided_left == 0 {
                break;
            }
            if self.lanes.contains_key(&a.source) || self.resting.contains(&a.source) || self.queued.contains(&a.id) || taken.contains(&a.id) {
                continue;
            }
            let rows = lanes.entry(a.source).or_default();
            // Only a journalist's month is worth waiting for a site that allows few pages.
            if !is_patient && self.engine.room_for_results(a) <= rows.len() {
                self.resting.insert(a.source);
            } else if rows.len() < most(a) {
                taken.insert(a.id.clone());
                rows.push((a.clone(), self.local.contains(&a.id)));
                self.undecided_left -= 1;
            }
        }
        self.appeared = appeared;
        self.queued.extend(taken);
        for (source, rows) in lanes.into_iter().filter(|(_, rows)| !rows.is_empty()) {
            self.last_lane += 1;
            let (lane, stop) = (self.last_lane, self.all.child_token());
            self.lanes.insert(source, (lane, stop.clone()));
            let (engine, query, events) = (self.engine.clone(), self.query.clone(), self.events.clone());
            tokio::spawn(async move {
                let work = async {
                    let is_alive = read_lane(&engine, &query, rows, &events).await;
                    let _ = events.send(Event::LaneDone { lane, source, is_dead: !is_alive });
                };
                stop.run_until_cancelled(work).await;
            });
        }
    }

    // ---------- What is shown ----------

    fn snapshot(&self) -> Snapshot {
        let targets = self.targets();
        let unread = self.results.undecided.iter().filter(|a| !self.read.contains(&a.id)).count();
        let checking = self.results.undecided.iter().filter(|a| !self.read.contains(&a.id) && self.lanes.contains_key(&a.source)).count();
        let order: Vec<Source> = targets.iter().copied().chain(self.outlets.iter().copied().filter(|s| !targets.contains(s))).collect();
        let is_running = self.is_starting || !self.runs.is_empty();
        let is_deep_now = self.runs.values().any(|r| r.is_deep);
        Snapshot {
            articles: self.results.articles.iter().take(self.shown).cloned().collect(),
            found: self.results.articles.len(),
            total: self.results.total,
            video_count: self.results.video_count,
            checking,
            summary: self.results.summary(),
            progress: is_running.then(|| progress_line(&self.statuses, &order, is_deep_now, &self.results)),
            is_deep: self.is_deep(),
            is_loading_older: self.runs.values().any(|r| r.purpose == Purpose::Older),
            // "Oprește" during the start leaves outlets unread: they can be read from here too.
            can_load_older: self.local_has_more
                || unread > 0
                || targets.iter().any(|s| self.statuses.get(s).is_some_and(|s| s.state == State::HasMore || (s.state == State::Idle && !is_running))),
            outlets: self
                .outlets
                .iter()
                .map(|source| {
                    let status = self.statuses.get(source).cloned().unwrap_or_default();
                    let note = status.note.clone();
                    let (state, text) = match status.state {
                        State::Idle => ("idle", "încă necitită".to_string()),
                        State::Loading => ("loading", note.map_or("se citește".into(), |n| format!("se citește: {n}"))),
                        State::HasMore => ("hasMore", note.map_or("mai are arhivă".into(), |n| format!("{n}, mai are arhivă"))),
                        State::Complete => ("complete", "citită până la capăt".into()),
                        State::Failed(reason) => ("failed", reason),
                    };
                    OutletStatus { source: *source, state, text, count: self.results.counts.get(source).copied().unwrap_or(0) }
                })
                .collect(),
        }
    }
}

/// The filters that decide which matches of the local index come first.
fn local_filters(query: &Query) -> (bool, bool) {
    (query.video_only, query.sort == Sort::Oldest)
}

async fn local_page(engine: &Arc<Engine>, query: &Query, offset: usize) -> Vec<Article> {
    let (store, query) = (engine.store().clone(), query.clone());
    let work = move || {
        let filter = Filter { mode: query.mode, sources: &[], period: query.period, video_only: query.video_only, subsites: query.subsites.clone(), is_browsing: query.is_browsing, oldest_first: query.sort == Sort::Oldest };
        store.search_filtered(&query.text, &filter, LOCAL_PAGE, offset).unwrap_or_default()
    };
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

/// The headlines of all years and the names in Știrile ProTV's stories, as far as they were
/// gathered. Headlines never carry the reporter's name.
async fn gathered(engine: &Arc<Engine>, query: &Query, events: &UnboundedSender<Event>) {
    if query.is_browsing {
        return;
    }
    if let Some(titles) = engine.titles().filter(|_| query.mode != MatchMode::Author).cloned() {
        let query = Query { sources: Vec::new(), ..query.clone() };
        let hits = tokio::task::spawn_blocking(move || titles.search(&query, GATHERED)).await.unwrap_or_default();
        let _ = events.send(Event::Gathered { hits, is_sure: true });
    }
    if let Some(names) = engine.names().filter(|_| query.mode != MatchMode::Title).cloned() {
        let (text, period) = (query.text.clone(), query.period);
        let hits = tokio::task::spawn_blocking(move || names.search(&text, period, GATHERED)).await.unwrap_or_default();
        // A story that names a journalist is not signed by them.
        let _ = events.send(Event::Gathered { hits, is_sure: query.mode != MatchMode::Author });
    }
}

/// Reads the pages of one outlet's rows, two at a time; false when none of them loaded.
async fn read_lane(engine: &Arc<Engine>, query: &Query, rows: Vec<(Article, bool)>, events: &UnboundedSender<Event>) -> bool {
    let rows = tokio::sync::Mutex::new(rows.into_iter());
    let worker = || async {
        let mut any = false;
        loop {
            let Some((a, is_known)) = rows.lock().await.next() else { return any };
            let read = engine.read_result(&a, query, is_known).await.map(Box::new);
            any |= read.is_some();
            let _ = events.send(Event::Row { id: a.id, read });
        }
    };
    let (first, second) = futures::join!(worker(), worker());
    first || second
}

/// Reads an outlet's archive page by page, reporting each one as it lands.
#[allow(clippy::too_many_arguments)]
async fn harvest(engine: &Arc<Engine>, query: &Query, source: Source, mut cursor: Cursor, pages: u32, is_deep: bool, run: u64, events: &UnboundedSender<Event>) {
    // The page of an Observator author who is not on its list yet is reached from a story they signed.
    let signed: Vec<String> = if query.mode == MatchMode::Author && source == Source::Observator {
        let filter = Filter { mode: MatchMode::Author, sources: &[source], ..Default::default() };
        engine.store().search_filtered(&query.text, &filter, 3, 0).unwrap_or_default().into_iter().map(|a| a.url).collect()
    } else {
        Vec::new()
    };
    let waits: OnWait = {
        let events = events.clone();
        Arc::new(move |until| drop(events.send(Event::Note { run, source, note: waiting(until) })))
    };
    for count in 1..=pages {
        let mut step = telling_waits(waits.clone(), engine.archive_step(source, query, &cursor, is_deep, &signed)).await;
        // One slow answer does not end a long reading.
        if count > 1 && step.state == State::Failed(NO_ANSWER.into()) {
            tokio::time::sleep(Duration::from_secs(2)).await;
            step = telling_waits(waits.clone(), engine.archive_step(source, query, &cursor, is_deep, &signed)).await;
        }
        cursor = step.cursor.clone();
        let goes_on = step.state == State::HasMore && step.did_read && count < pages;
        if events.send(Event::Page { run, source, step: Box::new(step), goes_on }).is_err() || !goes_on {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use futures::future::BoxFuture;

    use super::*;
    use crate::dates::CalendarDay;
    use crate::model::Precision;
    use crate::net::Http;
    use crate::reader::{Fetch, Refusal};
    use crate::service::{EngineConfig, Fetchers};
    use crate::store::Store;
    use crate::titles;

    struct Nobody;

    impl Fetch for Nobody {
        fn page<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
            Box::pin(async { Err(Refusal::NoAnswer) })
        }
    }

    /// With every outlet silent, what was gathered over time still answers.
    #[tokio::test(flavor = "multi_thread")]
    async fn gathered_headlines_and_names_answer_a_search() {
        let folder = std::env::temp_dir().join(format!("newsro-gathered-{}", std::process::id()));
        let config = EngineConfig::default();
        let http = Http::new(config.source_budget);
        let engine = Arc::new(Engine::with_fetch(Arc::new(Store::in_memory().unwrap()), Some(&folder), config, http, Fetchers::only(Arc::new(Nobody))));
        let galati = titles::Story {
            url: "https://www.digi24.ro/stiri/actualitate/inundatii-la-galati-sute-de-case-sub-apa-101010".into(),
            title: Some("Inundații la Galați: sute de case sub apă".into()),
            published: CalendarDay::new(2013, 9, 13).unwrap().start(),
            precision: Precision::Day,
        };
        engine.titles().unwrap().add(&[galati], Source::Digi24, None).unwrap();
        let page = format!(
            r#"<html><head><meta property="og:title" content="Un reportaj despre spitale"><meta property="article:published_time" content="2012-05-14T10:00:00+03:00"></head>
            <body><article><h1>Un reportaj despre spitale</h1><div class="article--text"><p>La Iași, medicul Ion Popescu spune că lipsesc paturile.</p><p>{}</p></div></article></body></html>"#,
            "Un al doilea paragraf, destul de lung cât să fie citit ca text al unei știri obișnuite. ".repeat(4)
        );
        engine.names().unwrap().keep(&page, "https://stirileprotv.ro/stiri/social/un-reportaj-despre-spitale.html");

        let search = |text: &str, mode: MatchMode| {
            let (engine, query) = (engine.clone(), Query { text: text.into(), mode, ..Default::default() });
            async move {
                let (_commands, inbox) = unbounded_channel();
                let (out, mut shown) = unbounded_channel();
                let running = tokio::spawn(run(engine, query, None, inbox, move |s| drop(out.send(s))));
                let mut found = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(4), async {
                    while found.is_empty() {
                        found = shown.recv().await.unwrap().articles;
                    }
                })
                .await;
                running.abort();
                found.into_iter().map(|a| (a.title, CalendarDay::containing(a.published_at).year)).collect::<Vec<_>>()
            }
        };
        assert_eq!(search("inundatii galati", MatchMode::All).await, [("Inundații la Galați: sute de case sub apă".to_string(), 2013)]);
        assert_eq!(search("Ion Popescu", MatchMode::All).await, [("Un reportaj despre spitale".to_string(), 2012)], "only its text names him");
        assert!(search("Ion Popescu", MatchMode::Author).await.is_empty(), "the doctor signed nothing");
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }
}
