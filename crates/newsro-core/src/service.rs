//! The engine behind the Tauri commands: feed, Latest wire, archive search, exact-day archives,
//! Reader View, Observator streams, thumbnails and throttled author enrichment. Every outlet is
//! fetched concurrently under a strict per-source budget; one slow outlet never blocks the rest.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::{IpAddr, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::join_all;
use futures::StreamExt;
use serde::Serialize;
use tokio::sync::Semaphore;

use crate::archive::{self, ArchiveStatus, SitemapEntry};
use crate::dates::{now_ms, parse_date_query, CalendarDay, DateQuery};
use crate::custom::{self, CustomSource};
use crate::external;
use crate::extract::{extract_article, extract_page_meta, PageMeta};
use crate::feed::{feed_articles, parse_feed, Feed};
use crate::gate::asks_for_crawl_delay;
use crate::health::{Channel, Route, Tracker};
use crate::hygiene::{self, Wanted};
use crate::images::{self, DiskCache, MemoryCache};
use crate::model::{Article, ExtractedArticle, ExtractionMethod, Precision, RankedStory, Source};
use crate::net::{Http, NetError, MAX_TEXT};
use crate::parse::{article_from_listing, article_spans, articles_from_items, edit_stamped, homepage_articles, homepage_images, ordered_slugs, search_listing_items, wordpress_articles};
use crate::pictures::{is_refusal, Pictures};
use crate::quality::{self, Comparison, Density};
use crate::ranking::{rank, RankingConfig};
use crate::rss::parse_rss;
use crate::search::{self, latest_endpoint, merge_results, merge_wire, search_endpoints, Format, MatchMode, Sort};
use crate::store::{Shelf, Store};
use crate::text::{canonical, slug, truncate};
use crate::trends::{self, BreakingSpike, TrendingTopic};
use crate::video::observator;
use crate::wayback::{self, Snapshot};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedResult {
    pub generated_at: i64,
    pub failed: Vec<Source>,
    /// Failed outlets whose site asks for a check only a person can pass in a browser.
    pub needs_check: Vec<Source>,
    pub stories: Vec<RankedStory>,
    /// "Breaking acum".
    pub spikes: Vec<BreakingSpike>,
    /// "Subiectele zilei".
    pub topics: Vec<TrendingTopic>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestResult {
    pub generated_at: i64,
    pub failed: Vec<Source>,
    pub needs_check: Vec<Source>,
    pub items: Vec<Article>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub query: String,
    pub page: u32,
    pub failed: Vec<Source>,
    pub with_more: Vec<Source>,
    /// Exact result count per outlet on this page (shown on every filter chip).
    pub counts: HashMap<Source, usize>,
    pub articles: Vec<Article>,
}

/// Live progress of "Scanează profund arhiva (toate paginile)".
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub page: u32,
    pub max_pages: u32,
    pub found: usize,
    pub done: bool,
    pub cancelled: bool,
}

/// A hydrated article pushed live to the UI; `evicted` = the post-hydration relevance filter
/// found it does not match the searched journalist / topic.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HydrationUpdate {
    pub article: Article,
    pub evicted: bool,
}

/// Opened article: the readable content plus the archive row it updated (author + exact date).
pub struct OpenedArticle {
    pub content: Arc<ExtractedArticle>,
    pub updated: Option<Article>,
    /// The page did not answer: this is the copy kept on this computer.
    pub offline: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DateArchiveResult {
    pub day: String,
    /// Same ranking + clustering pipeline as `Astăzi`, with the chosen day as the reference
    /// timestamp (not `now`, so scores do not decay to zero for historical dates).
    pub stories: Vec<RankedStory>,
    pub reference_time: i64,
    pub title: String,
    pub query_text: String,
    pub previous_query: String,
    pub next_query: Option<String>,
    pub keywords: String,
    pub articles: Vec<Article>,
    pub statuses: HashMap<Source, ArchiveStatus>,
}

pub struct EngineConfig {
    /// Per-request and per-source budget (5–8 s).
    pub source_budget: Duration,
    pub enrichment_concurrency: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { source_budget: Duration::from_secs(8), enrichment_concurrency: 4 }
    }
}

/// Pages fetched per outlet by the first keyword / author search pass.
pub const INITIAL_PAGES: u32 = 3;
/// Deepest page of the "Scanează profund arhiva" scan (per outlet).
pub const DEEP_MAX_PAGES: u32 = 15;

type SitemapCache = Vec<(String, Instant, Arc<Vec<SitemapEntry>>)>;

pub struct Engine {
    http: Http,
    store: Arc<Store>,
    budget: Duration,
    /// At most 4 concurrent page / feed / sitemap fetches (battery- and socket-friendly).
    net: Arc<Semaphore>,
    /// Hydration (authors + exact dates): batches of 4 concurrent page fetches.
    hydrate_net: Arc<Semaphore>,
    /// Thumbnails have their own places so images never queue behind feeds.
    pictures: Pictures,
    /// Pictures just ahead of the reader use only a few of those places.
    prefetch_wait: Semaphore,
    prefetch_round: AtomicU64,
    decode: Arc<Semaphore>,
    generation: AtomicU64,
    /// Bumped on every new query / view: cancels in-flight priority-1 hydration of the old one.
    hydration_epoch: AtomicU64,
    /// Names are being read from the archive.
    indexing: AtomicBool,
    /// Number of priority-1 hydrations running (the background sweep yields to them).
    priority_active: AtomicUsize,
    paused: AtomicBool,
    sitemaps: tokio::sync::Mutex<SitemapCache>,
    observator_files: tokio::sync::Mutex<Vec<(u32, String)>>,
    observator_starts: Mutex<HashMap<String, i64>>,
    /// The last opened articles, the current one last.
    articles: Mutex<Vec<(String, Instant, Arc<ExtractedArticle>)>>,
    /// When each page was last read, for [`Engine::check_edits`].
    last_read: Mutex<HashMap<String, i64>>,
    /// The PC's address on the network it is on, to notice when it joins another one.
    network: Mutex<Option<IpAddr>>,
    /// The ranked stories of the last feed load (the briefing for today is built from them).
    last_stories: Mutex<Vec<RankedStory>>,
    /// How each outlet answered last, for Settings.
    health: Tracker,
    memory: MemoryCache,
    disk: Option<DiskCache>,
}

async fn within<T>(budget: Duration, work: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(budget, work).await.ok()
}

/// The address Windows would send from. Connecting a UDP socket only looks the route up: nothing
/// is sent (192.0.2.1 is reserved for documentation).
fn local_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified())
}

/// An opened article is read again from the outlet after this long.
const ARTICLE_FRESH: Duration = Duration::from_secs(10 * 60);
/// How long a page's edit time is trusted, and how old a story may be to still be checked.
const EDIT_CHECK_MS: i64 = 15 * 60_000;
const EDIT_CHECK_AGE_MS: i64 = 24 * 3_600_000;

impl Engine {
    pub fn new(store: Arc<Store>, cache_dir: Option<&Path>, config: EngineConfig) -> Engine {
        Engine {
            http: Http::new(config.source_budget),
            store,
            budget: config.source_budget,
            net: Arc::new(Semaphore::new(config.enrichment_concurrency.max(1))),
            hydrate_net: Arc::new(Semaphore::new(4)),
            pictures: Pictures::default(),
            prefetch_wait: Semaphore::new(3),
            prefetch_round: AtomicU64::new(0),
            decode: Arc::new(Semaphore::new(2)),
            generation: AtomicU64::new(0),
            hydration_epoch: AtomicU64::new(0),
            indexing: AtomicBool::new(false),
            priority_active: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
            sitemaps: tokio::sync::Mutex::new(Vec::new()),
            observator_files: tokio::sync::Mutex::new(Vec::new()),
            observator_starts: Mutex::new(HashMap::new()),
            articles: Mutex::new(Vec::new()),
            last_read: Mutex::new(HashMap::new()),
            network: Mutex::new(local_address()),
            last_stories: Mutex::new(Vec::new()),
            health: Tracker::default(),
            memory: MemoryCache::new(images::MEMORY_BUDGET),
            disk: cache_dir.and_then(|d| DiskCache::new(d, images::DISK_BUDGET).ok()),
        }
    }

    /// One bounded fetch: waits for its turn on polite sites and for one of the 4 permits, then
    /// applies the per-request timeout.
    async fn net_text(&self, url: &str, force: bool) -> Option<String> {
        self.http.wait_turn(url).await;
        let _permit = self.net.acquire().await.ok()?;
        let answer = within(self.budget, self.http.get_text(url, force)).await;
        let error = match &answer {
            Some(Ok(_)) => None,
            Some(Err(e @ (NetError::Status(_) | NetError::BrowserCheck | NetError::TooLarge))) => Some(e.to_string()),
            Some(Err(_)) => Some("fără răspuns".into()),
            None => Some("timp de așteptare depășit".into()),
        };
        self.health.note_answer(url, error);
        answer.and_then(Result::ok)
    }

    pub fn health(&self) -> &Tracker {
        &self.health
    }

    async fn net_bytes(&self, url: &str, force: bool, headers: &[(&str, &str)], max: usize) -> Option<Vec<u8>> {
        let _permit = self.net.acquire().await.ok()?;
        within(self.budget * 2, self.http.get_bytes(url, force, headers, max)).await?.ok()
    }

    /// Outlets of `failed` that wait for the person to pass a check in a browser.
    fn needing_check(&self, failed: &[Source]) -> Vec<Source> {
        failed.iter().copied().filter(|s| self.http.gate().is_blocked(s.home())).collect()
    }

    /// Sites judge the connection: after joining another network every site may be asked again.
    /// Returns whether that lifted a pause.
    pub fn notice_network(&self) -> bool {
        let Some(current) = local_address() else { return false };
        let mut known = self.network.lock().unwrap_or_else(|e| e.into_inner());
        let moved = known.is_some_and(|k| k != current);
        *known = Some(current);
        if moved {
            self.pictures.forget_refusals();
        }
        moved && self.http.gate().network_changed()
    }

    /// What the archive holds from outlets that did not answer, so their stories stay on screen.
    fn saved_stories(&self, failed: &[Source], now: i64, hours: i64) -> Vec<Article> {
        if failed.is_empty() {
            return Vec::new();
        }
        self.store.between(now - hours * 3_600_000, now + 1, failed).unwrap_or_default()
    }

    /// The publication times of an outlet whose feed only gives the last edit.
    async fn publication_times(&self, source: Source, force: bool) -> Option<HashMap<String, i64>> {
        let xml = self.net_text(edit_stamped::sitemap(source)?, force).await.unwrap_or_default();
        Some(edit_stamped::publication_times(&xml))
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn http(&self) -> &Http {
        &self.http
    }

    // ---------- Background control ----------

    /// Cancels in-flight non-essential work (author enrichment) and pauses new background work.
    pub fn suspend(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.memory.clear();
        // The article open in the Reader stays, so Ctrl+F still works in it afterwards.
        let mut articles = self.articles.lock().unwrap_or_else(|e| e.into_inner());
        let old = articles.len().saturating_sub(1);
        articles.drain(..old);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    // ---------- Feed ----------

    pub fn build_source(source: Source, rss: Option<&str>, home: Option<&str>, now: i64) -> (Vec<Article>, Vec<String>) {
        let slugs = home.map(|h| ordered_slugs(h, source, 40)).unwrap_or_default();
        let mut articles = Vec::new();
        if source.rss().is_some() {
            if let Some(items) = rss.and_then(|x| parse_rss(x).ok()) {
                articles = articles_from_items(&items, source, now);
                if let Some(h) = home {
                    let images = homepage_images(h, source, &article_spans(h, source));
                    for a in articles.iter_mut().filter(|a| a.image_url.is_none()) {
                        a.image_url = images.get(&slug(&a.url)).cloned();
                    }
                }
            }
        }
        // No feed, or one that does not answer now: the homepage lists the same stories.
        if articles.is_empty() {
            if let Some(h) = home {
                articles = homepage_articles(h, source, now);
            }
        }
        (articles, slugs)
    }

    /// A user-added site: its feed, or its newest WordPress posts when the feed does not answer.
    async fn custom_articles(&self, source: Source, force: bool, now: i64, channel: Channel) -> Vec<Article> {
        let feed = match source.rss() {
            Some(url) => self.net_text(url, force).await.and_then(|x| parse_feed(&x)),
            None => None,
        };
        let mut articles = feed.map(|f| feed_articles(&f, source, now)).unwrap_or_default();
        let mut route = Route::primary("RSS");
        if articles.is_empty() && source.is_wordpress() {
            let posts = search::wordpress_posts(source.home(), "per_page=30&orderby=date");
            articles = self.net_text(&posts.url, force).await.map(|t| wordpress_articles(&t, source, now)).unwrap_or_default();
            route = Route::fallback("WordPress REST");
        }
        self.note_health(source, channel, articles.len(), route, source.rss(), now);
        articles
    }

    /// `main` is the address that should have brought the news.
    fn note_health(&self, source: Source, channel: Channel, items: usize, route: Route, main: Option<&str>, now: i64) {
        let error = main.and_then(|url| self.health.failure(url)).or_else(|| (items == 0 || !route.is_primary).then(|| "nicio știre în răspuns".into()));
        self.health.record(source, channel, items, route, error, now);
    }

    pub async fn load_feed(&self, force: bool) -> FeedResult {
        self.notice_network();
        if force {
            self.pictures.forget_refusals();
        }
        let now = now_ms();
        let per_source = join_all(Source::active().into_iter().map(|source| async move {
            if let Source::Custom(_) = source {
                return (source, (self.custom_articles(source, force, now, Channel::Feed).await, Vec::new()));
            }
            let rss = async {
                match source.rss() {
                    Some(u) => self.net_text(u, force).await,
                    None => None,
                }
            };
            let home = async { self.net_text(source.home(), force).await };
            let (rss, home, times) = tokio::join!(rss, home, self.publication_times(source, force));
            let (mut list, slugs) = Self::build_source(source, rss.as_deref(), home.as_deref(), now);
            let from_feed = rss.as_deref().is_some_and(|x| parse_rss(x).is_ok_and(|items| !items.is_empty()));
            let route = match source.rss() {
                None => Route::primary("Pagina principală"),
                Some(_) if from_feed || list.is_empty() => Route::primary("RSS"),
                Some(_) => Route::fallback("Pagina principală"),
            };
            self.note_health(source, Channel::Feed, list.len(), route, source.rss().or(Some(source.home())), now);
            if let Some(times) = times {
                edit_stamped::corrected(&mut list, &times, now);
            }
            (source, (list, slugs))
        }))
        .await;
        let mut failed = Vec::new();
        let mut articles = Vec::new();
        let mut slugs = HashMap::new();
        for (source, (list, s)) in per_source {
            if list.is_empty() {
                failed.push(source);
            }
            if !s.is_empty() {
                slugs.insert(source, s);
            }
            articles.extend(list);
        }
        let _ = self.store.apply_authors(&mut articles);
        // Persists + detects "ACTUALIZAT" revisions + keeps verified dates; the slice is updated in place.
        let _ = self.store.upsert_articles_at(&mut articles, now);
        articles.extend(self.saved_stories(&failed, now, 36));
        let needs_check = self.needing_check(&failed);
        let mut stories = rank(&articles, &slugs, now, &RankingConfig::default());
        for st in &mut stories {
            st.lead.summary = truncate(&st.lead.summary, 320);
            for r in &mut st.related {
                r.summary = truncate(&r.summary, 320);
            }
        }
        *self.last_stories.lock().unwrap_or_else(|e| e.into_inner()) = stories.clone();
        let spikes = trends::breaking_spikes(&stories, now);
        let topics = trends::topics(stories.iter().flat_map(RankedStory::all_articles), now);
        FeedResult { generated_at: now, failed, needs_check, stories, spikes, topics }
    }

    // ---------- Briefing ----------

    /// The local daily digest for `day` (today: the last feed; any other day: that day's archive
    /// through the same ranking pipeline). No network beyond the feed / archive itself, no API.
    pub async fn briefing(&self, day: CalendarDay, period: crate::briefing::BriefingPeriod, sources: &[Source]) -> crate::briefing::DailyBriefing {
        let now = now_ms();
        let stories = if day == CalendarDay::containing(now) {
            let have = self.last_stories.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if have.is_empty() {
                self.load_feed(false).await.stories
            } else {
                have
            }
        } else {
            self.date_archive(&DateQuery { day, keywords: String::new() }, &[]).await.stories
        };
        crate::briefing::DailyBriefingBuilder::default().build(&stories, day, period, sources, now)
    }

    // ---------- Local index extension ----------

    /// "Extinde indexul local (ultimele pagini)": walks the last `days` days of every outlet's
    /// archive (sitemaps / REST, cached per month) and stores the headlines as lightweight
    /// metadata rows, so offline search reaches further back. Cancellable, with a progress callback
    /// `(day_index, days, rows_added)`.
    pub async fn extend_index<P>(&self, days: u32, cancel: &AtomicBool, mut on_progress: P) -> usize
    where
        P: FnMut(u32, u32, usize),
    {
        let now = now_ms();
        let today = CalendarDay::containing(now);
        let mut added = 0;
        for i in 0..days {
            if cancel.load(Ordering::SeqCst) || self.is_paused() {
                break;
            }
            let day = today.adding(-(i as i64));
            let budget = self.budget * 3;
            let outcomes = join_all(Source::active().into_iter().map(|source| async move { within(budget, self.fetch_day(source, day, now)).await })).await;
            let mut rows: Vec<Article> = outcomes.into_iter().flatten().filter_map(|o| o.0).flat_map(|l| archive::filter_to_day(l, day)).filter(|a| !a.is_noise).collect();
            let known = self.store.article_count().unwrap_or(0);
            let _ = self.store.upsert_articles_at(&mut rows, now);
            added += (self.store.article_count().unwrap_or(known) - known).max(0) as usize;
            on_progress(i + 1, days, added);
        }
        added
    }

    // ---------- Latest ----------

    pub fn latest_from_rss(source: Source, xml: &str, now: i64) -> Vec<Article> {
        parse_rss(xml).map(|items| articles_from_items(&items, source, now)).unwrap_or_default()
    }

    /// `undated`: keep stories the page gives no date for (when the outlet's feed did not answer).
    pub fn latest_from_listing(source: Source, text: &str, format: Format, undated: bool, now: i64) -> Vec<Article> {
        match format {
            Format::Json => wordpress_articles(text, source, now),
            Format::Html => crate::parse::listing_items(text, source)
                .into_iter()
                // Skip undated items and "dates" in the future (usually a date quoted in a headline).
                .filter(|i| i.published.map_or(undated, |p| p.0 <= now + 3_600_000))
                .map(|i| article_from_listing(&i, source, now))
                .collect(),
        }
    }

    /// True force-refresh: RSS + "latest" listings of all outlets concurrently, no caches.
    pub async fn load_latest(&self) -> LatestResult {
        self.notice_network();
        let now = now_ms();
        let results = join_all(Source::active().into_iter().map(|source| async move {
            let Some(endpoint) = latest_endpoint(source) else { return (source, self.custom_articles(source, true, now, Channel::Latest).await, Vec::new()) };
            let rss = async {
                match source.rss() {
                    Some(u) => self.net_text(u, true).await,
                    None => None,
                }
            };
            let listing = async { self.net_text(&endpoint.url, true).await };
            let (rss, listing, times) = tokio::join!(rss, listing, self.publication_times(source, true));
            let mut feed = rss.map(|x| Self::latest_from_rss(source, &x, now)).unwrap_or_default();
            if let Some(times) = times {
                edit_stamped::corrected(&mut feed, &times, now);
            }
            let page = listing.map(|l| Self::latest_from_listing(source, &l, endpoint.format, feed.is_empty(), now)).unwrap_or_default();
            let route = match (source.rss(), feed.is_empty(), page.is_empty()) {
                (Some(_), false, _) | (Some(_), true, true) => Route::primary("RSS"),
                (Some(_), true, false) => Route::fallback("Pagina cu ultimele știri"),
                (None, ..) => Route::primary("Pagina cu ultimele știri"),
            };
            self.note_health(source, Channel::Latest, feed.len().max(page.len()), route, source.rss().or(Some(&endpoint.url)), now);
            // A REST API gives the outlet's own times, exactly like a feed.
            if endpoint.format == Format::Json {
                feed.extend(page);
                return (source, feed, Vec::new());
            }
            (source, feed, page)
        }))
        .await;
        let failed: Vec<Source> = results.iter().filter(|r| r.1.is_empty() && r.2.is_empty()).map(|r| r.0).collect();
        let (mut feeds, mut pages) = (Vec::new(), Vec::new());
        for (_, feed, page) in results {
            feeds.extend(feed);
            pages.extend(page);
        }
        feeds.extend(self.saved_stories(&failed, now, 24));
        let mut items = merge_wire(feeds, pages, now);
        let _ = self.store.apply_authors(&mut items);
        let _ = self.store.upsert_articles_at(&mut items, now);
        // The archive may know better times: every row takes its place again.
        search::sort_wire(&mut items);
        let dated = items.iter().take_while(|a| !search::is_undated(a)).count();
        items.drain(dated.min(250)..dated);
        items.truncate(280);
        LatestResult { generated_at: now, needs_check: self.needing_check(&failed), failed, items }
    }

    /// Stories read from an outlet's homepage that the person opened (and passed the check on).
    /// Returns how many; they reach the lists through the archive.
    pub fn import_homepage(&self, source: Source, html: &str) -> usize {
        let now = now_ms();
        let mut found = homepage_articles(html, source, now);
        let _ = self.store.apply_authors(&mut found);
        match self.store.upsert_articles_at(&mut found, now) {
            Ok(_) => found.len(),
            Err(_) => 0,
        }
    }

    // ---------- Search ----------

    /// The local FTS5 archive (`LIMIT`/`OFFSET` paged in SQLite, never loaded whole into RAM).
    pub fn search_local(&self, query: &str, mode: MatchMode, sources: &[Source], sort: Sort, offset: usize) -> Vec<Article> {
        let found = self.store.search(query, mode, sources, 60, offset).unwrap_or_default();
        search::sort_results(found, query, sort)
    }

    /// One page of one outlet's results (None = the outlet did not answer).
    async fn search_one(&self, source: Source, query: &str, page: u32, now: i64, person: bool) -> Option<Vec<Article>> {
        let work = async {
            let mut endpoints: Vec<(String, Format)> = Vec::new();
            if person {
                // Real per-source author endpoints first: /autor/ archives, HotNews through the REST author term.
                endpoints.extend(hygiene::author_endpoints(source, query, page).into_iter().map(|u| (u, Format::Html)));
                if source.is_wordpress() {
                    if let Some(url) = self.wordpress_author_url(source, query, page).await {
                        endpoints.push((url, Format::Json));
                    }
                }
            }
            endpoints.extend(search_endpoints(source, query, page).into_iter().map(|e| (e.url, e.format)));
            // A site without a search of its own is covered by the local index: nothing failed.
            let mut ok = endpoints.is_empty();
            for (url, format) in endpoints {
                let Some(text) = self.net_text(&url, false).await else { continue };
                ok = true;
                let articles: Vec<Article> = match format {
                    Format::Json => wordpress_articles(&text, source, now),
                    // Sidebars, nav, footers and app banners are cut out before links are extracted.
                    Format::Html => search_listing_items(&text, source).iter().map(|i| article_from_listing(i, source, now)).collect(),
                };
                if !articles.is_empty() {
                    return Some(articles);
                }
            }
            ok.then(Vec::new)
        };
        within(self.budget * 3, work).await.flatten()
    }

    /// WordPress author archive: the REST author term (`/users`, or HotNews's `/autori`), then
    /// `posts?author=<id>`. None when the term cannot be resolved (plain search is used instead).
    async fn wordpress_author_url(&self, source: Source, name: &str, page: u32) -> Option<String> {
        let e = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC).to_string();
        let home = source.home();
        let routes: &[&str] = if source == Source::Hotnews { &["users", "autori"] } else { &["users"] };
        for &route in routes {
            let url = format!("{home}/wp-json/wp/v2/{route}?search={e}&per_page=5&_fields=id,name");
            let Some(text) = self.net_text(&url, false).await else { continue };
            let Ok(serde_json::Value::Array(list)) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            let found = list.iter().find(|u| hygiene::author_matches(u.get("name").and_then(|n| n.as_str()), name)).and_then(|u| u.get("id").and_then(|i| i.as_i64()));
            if let Some(id) = found {
                let param = if route == "users" { "author" } else { "autori" };
                return Some(search::wordpress_posts(home, &format!("{param}={id}&page={page}&per_page=20&orderby=date")).url);
            }
        }
        None
    }

    /// Pages `pages` of every selected outlet (outlets concurrent, pages of one outlet in order;
    /// an outlet stops at its first short page). Results are deduplicated and stored.
    async fn collect_pages(&self, query: &str, sources: &[Source], pages: std::ops::RangeInclusive<u32>, cancel: Option<&AtomicBool>) -> SearchResult {
        let now = now_ms();
        let person = hygiene::looks_like_person(query);
        let first = *pages.start();
        let results = join_all(sources.iter().map(|&source| {
            let pages = pages.clone();
            async move {
                let mut all: Vec<Article> = Vec::new();
                let mut more = false;
                let mut answered = false;
                for page in pages {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        break;
                    }
                    match self.search_one(source, query, page, now, person).await {
                        None => break,
                        Some(list) => {
                            answered = true;
                            more = list.len() >= 8;
                            all.extend(list);
                            if !more {
                                break;
                            }
                        }
                    }
                }
                (source, answered, more, all)
            }
        }))
        .await;
        let mut failed = Vec::new();
        let mut with_more = Vec::new();
        let mut all = Vec::new();
        let mut counts = HashMap::new();
        for (source, answered, more, list) in results {
            if !answered {
                failed.push(source);
            }
            let error = (!answered).then(|| "arhiva nu a răspuns".to_string());
            self.health.record(source, Channel::Archive, list.len(), Route::primary("Căutare în arhivă"), error, now);
            if more {
                with_more.push(source);
            }
            all.extend(list);
            counts.insert(source, 0);
        }
        let mut seen = HashSet::new();
        all.retain(|a| seen.insert(a.id.clone()));
        let _ = self.store.apply_authors(&mut all);
        let _ = self.store.upsert_articles_at(&mut all, now);
        for a in &all {
            *counts.entry(a.source).or_insert(0) += 1;
        }
        let articles = search::sort_results(all, query, Sort::Relevance);
        SearchResult { query: query.to_string(), page: first, failed, with_more, counts, articles }
    }

    /// Live archive search on every selected outlet (no date cutoff), one page at a time.
    pub async fn search_archives(&self, query: &str, page: u32, sources: &[Source]) -> SearchResult {
        let sources: Vec<Source> = if sources.is_empty() { Source::active() } else { sources.to_vec() };
        let mut r = self.collect_pages(query, &sources, page..=page, None).await;
        r.page = page;
        r
    }

    /// First pass of an exhaustive keyword / author search: pages 1–3 of every outlet.
    pub async fn search_initial(&self, query: &str, sources: &[Source]) -> SearchResult {
        let sources: Vec<Source> = if sources.is_empty() { Source::active() } else { sources.to_vec() };
        let mut r = self.collect_pages(query, &sources, 1..=INITIAL_PAGES, None).await;
        r.page = INITIAL_PAGES;
        r
    }

    /// "Scanează profund arhiva (toate paginile)": pages 4–15 of the outlets that still have more,
    /// round by round with a live counter, until `cancel` is set ("Oprește scanarea").
    pub async fn deep_scan<P>(&self, query: &str, sources: &[Source], cancel: &AtomicBool, mut on_progress: P) -> SearchResult
    where
        P: FnMut(ScanProgress),
    {
        let mut active: Vec<Source> = if sources.is_empty() { Source::active() } else { sources.to_vec() };
        let mut merged = SearchResult { query: query.to_string(), page: INITIAL_PAGES, failed: Vec::new(), with_more: Vec::new(), counts: HashMap::new(), articles: Vec::new() };
        let mut seen: HashSet<String> = HashSet::new();
        let mut cancelled = false;
        for page in (INITIAL_PAGES + 1)..=DEEP_MAX_PAGES {
            if cancel.load(Ordering::SeqCst) || self.is_paused() {
                cancelled = true;
                break;
            }
            if active.is_empty() {
                break;
            }
            let round = self.collect_pages(query, &active, page..=page, Some(cancel)).await;
            for a in round.articles {
                if seen.insert(a.id.clone()) {
                    *merged.counts.entry(a.source).or_insert(0) += 1;
                    merged.articles.push(a);
                }
            }
            merged.page = page;
            active = round.with_more;
            on_progress(ScanProgress { page, max_pages: DEEP_MAX_PAGES, found: merged.articles.len(), done: false, cancelled: false });
        }
        merged.with_more = active;
        on_progress(ScanProgress { page: merged.page, max_pages: DEEP_MAX_PAGES, found: merged.articles.len(), done: true, cancelled });
        merged
    }

    pub fn detect_date(query: &str) -> Option<DateQuery> {
        parse_date_query(query, now_ms())
    }

    // ---------- Exact-day archives ----------

    pub async fn date_archive(&self, query: &DateQuery, sources: &[Source]) -> DateArchiveResult {
        let now = now_ms();
        let day = query.day;
        let today = CalendarDay::containing(now);
        let sources: Vec<Source> = if sources.is_empty() { Source::active() } else { sources.to_vec() };
        let mut statuses = HashMap::new();
        let mut articles = Vec::new();
        if day > today {
            for s in &sources {
                statuses.insert(*s, ArchiveStatus::Unavailable { reason: "data este în viitor".into() });
            }
        } else {
            let budget = self.budget * 3;
            let outcomes = join_all(sources.iter().map(|&source| async move {
                match within(budget, self.fetch_day(source, day, now)).await {
                    Some(o) => (source, o),
                    None => (source, (None, Some(ArchiveStatus::Failed))),
                }
            }))
            .await;
            for (source, (list, note)) in outcomes {
                let Some(list) = list else {
                    statuses.insert(source, note.unwrap_or(ArchiveStatus::Failed));
                    continue;
                };
                let strict = archive::filter_to_day(list, day);
                statuses.insert(source, if strict.is_empty() { note.unwrap_or(ArchiveStatus::Empty) } else { ArchiveStatus::Found { count: strict.len() } });
                articles.extend(strict);
            }
        }
        // Articles already cached locally for that day fill in titles, images and authors.
        let local = archive::filter_to_day(self.store.between(day.start(), day.next_start(), &sources).unwrap_or_default(), day);
        let mut merged = merge_results(local, articles);
        if !query.keywords.is_empty() {
            // Sitemap items carry only slug titles: keep candidates that match now or still await
            // hydration (the post-hydration relevance filter evicts false positives later).
            merged.retain(|a| search::matches(a, &query.keywords, MatchMode::All) || !self.store.needs_hydration(std::slice::from_ref(a)).is_empty());
        }
        merged.retain(|a| !a.is_noise);
        merged.sort_by(|a, b| b.published_at.cmp(&a.published_at).then_with(|| b.id.cmp(&a.id)));
        let _ = self.store.apply_authors(&mut merged);
        let _ = self.store.upsert_articles_at(&mut merged, now);
        // The same RankingEngine + clustering as `Astăzi`, ranked against the end of the chosen
        // day (not `now`), so historical scores do not decay to zero.
        let reference_time = if day == today { now } else { day.end() };
        let mut stories = rank(&merged, &HashMap::new(), reference_time, &RankingConfig::default());
        for st in &mut stories {
            st.lead.summary = truncate(&st.lead.summary, 320);
        }
        let next = day.adding(1);
        DateArchiveResult {
            day: day.iso(),
            stories,
            reference_time,
            title: day.title(),
            query_text: query.text_for(day),
            previous_query: query.text_for(day.adding(-1)),
            next_query: (next <= today).then(|| query.text_for(next)),
            keywords: query.keywords.clone(),
            articles: merged,
            statuses,
        }
    }

    async fn fetch_day(&self, source: Source, day: CalendarDay, now: i64) -> (Option<Vec<Article>>, Option<ArchiveStatus>) {
        match source {
            Source::Hotnews => self.wordpress_day(source, day, now).await,
            Source::Custom(_) if source.is_wordpress() => self.wordpress_day(source, day, now).await,
            // No public archive: the caller adds what the local index holds for that day.
            Source::Custom(_) | Source::Web(_) => (Some(Vec::new()), Some(ArchiveStatus::Unavailable { reason: "doar știrile deja adunate".into() })),
            Source::Digi24 => self.sitemap_day(&[archive::digi24_sitemap_url(day)], day, source, CalendarDay::new(2012, 6, 1).unwrap()).await,
            Source::Protv => self.sitemap_day(&[archive::protv_sitemap_url(day)], day, source, CalendarDay::new(2017, 1, 1).unwrap()).await,
            Source::Kanald => self.sitemap_day(&archive::kanald_sitemap_urls(day, now), day, source, CalendarDay::new(2017, 1, 1).unwrap()).await,
            Source::Observator => self.observator_day(day).await,
            Source::Agerpres => self.agerpres_day(day).await,
        }
    }

    async fn wordpress_day(&self, source: Source, day: CalendarDay, now: i64) -> (Option<Vec<Article>>, Option<ArchiveStatus>) {
        let mut out = Vec::new();
        for page in 1..=4 {
            let Some(text) = self.net_text(&archive::wordpress_day_url(source.home(), day, page, 50), false).await else {
                // WordPress answers 400 past the last page; earlier pages already count.
                return if page == 1 { (None, Some(ArchiveStatus::Failed)) } else { (Some(out), None) };
            };
            let batch = wordpress_articles(&text, source, now);
            let n = batch.len();
            out.extend(batch);
            if n < 50 {
                break;
            }
        }
        (Some(out), None)
    }

    async fn sitemap(&self, url: &str) -> Option<Arc<Vec<SitemapEntry>>> {
        {
            let mut cache = self.sitemaps.lock().await;
            cache.retain(|c| c.1.elapsed() < Duration::from_secs(600));
            if let Some(c) = cache.iter().find(|c| c.0 == url) {
                return Some(c.2.clone());
            }
        }
        let mut data = self.net_bytes(url, false, &[], 40 << 20).await?;
        if archive::is_gzip(&data) {
            data = archive::gunzip(&data, 80 << 20)?;
        }
        let entries = tokio::task::spawn_blocking(move || archive::sitemap_entries(&data)).await.ok()?;
        if entries.is_empty() {
            return None;
        }
        let entries = Arc::new(entries);
        let mut cache = self.sitemaps.lock().await;
        cache.retain(|c| c.0 != url);
        cache.push((url.to_string(), Instant::now(), entries.clone()));
        // At most three parsed sitemaps in memory (day-by-day stepping reuses the month).
        while cache.len() > 3 {
            cache.remove(0);
        }
        Some(entries)
    }

    async fn sitemap_day(&self, urls: &[String], day: CalendarDay, source: Source, earliest: CalendarDay) -> (Option<Vec<Article>>, Option<ArchiveStatus>) {
        if day < earliest {
            return (Some(Vec::new()), Some(ArchiveStatus::Unavailable { reason: format!("arhiva publică începe în {}", earliest.year) }));
        }
        let mut out = Vec::new();
        let mut loaded = false;
        for url in urls {
            if let Some(entries) = self.sitemap(url).await {
                loaded = true;
                out.extend(archive::articles_from_entries(&entries, day, source));
            }
        }
        if loaded {
            (Some(out), None)
        } else {
            (None, Some(ArchiveStatus::Failed))
        }
    }

    async fn observator_start(&self, url: &str) -> Option<i64> {
        if let Some(s) = self.observator_starts.lock().unwrap_or_else(|e| e.into_inner()).get(url) {
            return Some(*s);
        }
        let data = self.net_bytes(url, false, &[("Range", "bytes=0-8191")], 1 << 20).await?;
        let head = &data[..data.len().min(8192)];
        let start = archive::representative_start(&archive::sitemap_entries(head))?;
        self.observator_starts.lock().unwrap_or_else(|e| e.into_inner()).insert(url.to_string(), start);
        Some(start)
    }

    async fn observator_day(&self, day: CalendarDay) -> (Option<Vec<Article>>, Option<ArchiveStatus>) {
        if day < archive::observator_first_day() {
            return (Some(Vec::new()), Some(ArchiveStatus::Unavailable { reason: "arhiva publică începe în 2020".into() }));
        }
        let files = {
            let mut files = self.observator_files.lock().await;
            if files.is_empty() {
                let Some(index) = self.net_bytes(archive::OBSERVATOR_INDEX, false, &[], 4 << 20).await else {
                    return (None, Some(ArchiveStatus::Failed));
                };
                *files = archive::observator_article_sitemaps(&index);
            }
            files.clone()
        };
        if files.is_empty() {
            return (None, Some(ArchiveStatus::Failed));
        }
        // Binary search with cheap Range probes of each file's first entries.
        let (mut low, mut high, mut chosen) = (0i64, files.len() as i64 - 1, 0usize);
        while low <= high {
            let mid = ((low + high) / 2) as usize;
            let Some(start) = self.observator_start(&files[mid].1).await else { return (None, Some(ArchiveStatus::Failed)) };
            if start < day.next_start() {
                chosen = mid;
                low = mid as i64 + 1;
            } else {
                high = mid as i64 - 1;
            }
        }
        let mut candidates = vec![chosen];
        let chosen_start = self.observator_starts.lock().unwrap_or_else(|e| e.into_inner()).get(&files[chosen].1).copied();
        if chosen_start.is_some_and(|s| s > day.start()) && chosen > 0 {
            candidates.insert(0, chosen - 1);
        }
        let mut out = Vec::new();
        let mut loaded = false;
        for i in candidates {
            if let Some(entries) = self.sitemap(&files[i].1).await {
                loaded = true;
                out.extend(archive::articles_from_entries(&entries, day, Source::Observator));
            }
        }
        if loaded {
            (Some(out), None)
        } else {
            (None, Some(ArchiveStatus::Failed))
        }
    }

    async fn agerpres_day(&self, day: CalendarDay) -> (Option<Vec<Article>>, Option<ArchiveStatus>) {
        let none = || (Some(Vec::new()), Some(ArchiveStatus::Unavailable { reason: "nu a publicat rezumatul acestei zile".into() }));
        if day.is_weekend() {
            return (Some(Vec::new()), Some(ArchiveStatus::Unavailable { reason: "rezumatul zilei apare doar în zilele lucrătoare".into() }));
        }
        let mut number = archive::agerpres_estimate(day);
        let mut tried = HashSet::new();
        for _ in 0..5 {
            if !tried.insert(number) {
                break;
            }
            let Some(html) = self.net_text(&archive::agerpres_digest_url(number), false).await else { return (None, Some(ArchiveStatus::Failed)) };
            let Some(covered) = archive::agerpres_digest_day(&html) else { return (None, Some(ArchiveStatus::Failed)) };
            if covered == day {
                return (Some(archive::agerpres_articles(&html, day)), None);
            }
            let correction = archive::weekdays_between(covered, day);
            // Holidays have no digest: neighbours on both sides mean there is none for this day.
            if correction == 0 || tried.contains(&(number + correction)) {
                return none();
            }
            number = (number + correction).max(1);
        }
        none()
    }

    // ---------- Reader View ----------

    /// Ad-free article (only the known sources and articles they listed are fetched). The last 12 are kept for instant
    /// re-open. Opening an article immediately writes BOTH its byline and its verified publish
    /// time back to SQLite (`articles`, `enriched_authors`, `articles_fts`) and stores its text
    /// (permanent for saved articles, a bounded rolling cache otherwise).
    pub async fn article(&self, url: &str, fallback_title: &str, fallback_summary: &str) -> Result<OpenedArticle, String> {
        // A user-added feed may link to another host: the article must then be one it listed.
        let web = url.starts_with("https://") || url.starts_with("http://");
        let id = self.id_of(url);
        if !web || (Source::of_url(url).is_none() && self.store.get(&id).ok().flatten().is_none()) {
            return Err("Adresă nepermisă.".into());
        }
        let copy = || self.store.offline_copy(&id).ok().flatten();
        let hit = {
            let mut open = self.articles.lock().unwrap_or_else(|e| e.into_inner());
            open.iter().position(|a| a.0 == url).map(|i| {
                let hit = open.remove(i);
                open.push(hit.clone());
                (hit.1, hit.2)
            })
        };
        if let Some((_, content)) = hit.as_ref().filter(|h| h.0.elapsed() < ARTICLE_FRESH) {
            return Ok(OpenedArticle { content: content.clone(), updated: None, offline: false });
        }
        self.http.wait_turn(url).await;
        let answer = within(self.budget + Duration::from_secs(1), self.http.get_text(url, false))
            .await
            .ok_or_else(|| "Articolul nu a putut fi încărcat (timp depășit).".to_string())
            .and_then(|r| r.map_err(|e| format!("Articolul nu a putut fi încărcat: {e}")));
        let html = match (answer, hit) {
            (Ok(html), _) => html,
            // The outlet does not answer now: the copy read earlier is still good.
            (Err(_), Some((_, content))) => return Ok(OpenedArticle { content, updated: None, offline: true }),
            // Neither now nor in this session: the copy kept on this computer, if there is one.
            (Err(e), None) => match copy() {
                Some(content) => {
                    let content = Arc::new(content);
                    self.keep_open(url, content.clone(), true);
                    return Ok(OpenedArticle { content, updated: None, offline: true });
                }
                None => return Err(e),
            },
        };
        let (content, meta) = Self::extract(html, url, fallback_title, fallback_summary).await?;
        let page = Self::page_facts(&content, &meta);
        let updated = self.store.record_page(&id, &page, now_ms()).ok().flatten();
        self.keep_text(&id, &content);
        let content = Arc::new(content);
        self.keep_open(url, content.clone(), false);
        Ok(OpenedArticle { content, updated, offline: false })
    }

    /// The archive row of an address; other sites may tell their articles apart by the query.
    fn id_of(&self, url: &str) -> String {
        let id = canonical(url);
        let full = external::article_id(url);
        if full != id && self.store.get(&full).ok().flatten().is_some() { full } else { id }
    }

    async fn extract(html: String, url: &str, title: &str, summary: &str) -> Result<(ExtractedArticle, PageMeta), String> {
        let (u, t, s) = (url.to_string(), title.to_string(), summary.to_string());
        tokio::task::spawn_blocking(move || (extract_article(&html, &u, &t, &s), extract_page_meta(&html, &u))).await.map_err(|e| e.to_string())
    }

    fn page_facts(content: &ExtractedArticle, meta: &PageMeta) -> crate::store::Hydrated {
        crate::store::Hydrated {
            author: content.author.clone().or(meta.author.clone()),
            published: meta.published.or_else(|| content.published_at.map(|p| (p, Precision::Minute))),
            modified: meta.modified,
            title: meta.title.clone(),
            summary: meta.summary.clone(),
            image: meta.image.clone(),
        }
    }

    /// The text goes to the archive (searchable), and with its pictures to a saved article.
    fn keep_text(&self, id: &str, content: &ExtractedArticle) {
        if content.method == ExtractionMethod::FeedSummary {
            return;
        }
        if content.word_count() > 30 {
            let text = content.blocks.iter().filter_map(|b| b.text()).collect::<Vec<_>>().join("\n");
            let _ = self.store.store_body(id, &text, now_ms());
        }
        let _ = self.store.save_content(id, content);
    }

    /// The text of an article that was just saved, so it opens without a connection.
    pub async fn keep_offline(&self, article: &Article) {
        match self.cached_article(&article.url) {
            Some(content) => self.keep_text(&article.id, &content),
            None => drop(self.article(&article.url, &article.title, &article.summary).await),
        }
    }

    /// A `stale` text is asked again from the outlet the next time it is opened.
    fn keep_open(&self, url: &str, content: Arc<ExtractedArticle>, stale: bool) {
        let read_at = if stale { Instant::now().checked_sub(ARTICLE_FRESH) } else { Some(Instant::now()) };
        let mut cache = self.articles.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|a| a.0 != url);
        cache.push((url.to_string(), read_at.unwrap_or_else(Instant::now), content));
        if cache.len() > 12 {
            cache.remove(0);
        }
    }

    /// "Deschide link în Reader": any page on the web, as an article of the archive.
    pub async fn open_link(&self, input: &str) -> Result<Article, String> {
        let url = external::normalize(input).ok_or("Introdu o adresă http:// sau https://")?;
        self.http.wait_turn(&url).await;
        let html = within(self.budget + Duration::from_secs(2), self.http.get_text(&url, false))
            .await
            .ok_or("Pagina nu a răspuns la timp.")?
            .map_err(|e| match e {
                NetError::Request(_) => "Pagina nu a putut fi deschisă. Verifică adresa și conexiunea.".to_string(),
                other => format!("Pagina nu a putut fi deschisă ({other})."),
            })?;
        let (content, meta) = Self::extract(html, &url, "", "").await?;
        if !external::is_readable(&content) {
            return Err("Pagina nu conține un text de articol care poate fi citit în Reader.".into());
        }
        let facts = Self::page_facts(&content, &meta);
        let mut list = [external::article(&url, &content, facts.published, now_ms())];
        list[0].author = facts.author.as_deref().and_then(crate::author::normalize_author);
        list[0].image_url = list[0].image_url.take().or(meta.image.clone());
        // An outlet NewsRO follows may already have this story: its headline and category stay.
        let known = self.store.get(&list[0].id).map_err(|e| e.to_string())?;
        if known.is_none() {
            self.store.upsert_articles(&mut list).map_err(|e| e.to_string())?;
        }
        let [article] = list;
        let article = self.store.record_page(&article.id, &facts, now_ms()).ok().flatten().unwrap_or(article);
        self.keep_text(&article.id, &content);
        self.keep_open(&article.url, Arc::new(content), false);
        Ok(article)
    }

    // ---------- Wayback Machine (only from a button) ----------

    async fn archive_org(&self, url: &str) -> Result<String, String> {
        let request = self.http.get_bytes(url, false, &[("user-agent", wayback::USER_AGENT)], MAX_TEXT);
        match within(Duration::from_secs(wayback::TIMEOUT_SECS), request).await {
            Some(Ok(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Some(Err(NetError::Status(code))) => Err(format!("Wayback Machine a răspuns cu codul {code}.")),
            Some(Err(_)) => Err("Wayback Machine nu a putut fi contactat.".into()),
            None => Err(format!("Wayback Machine nu a răspuns în {} secunde.", wayback::TIMEOUT_SECS)),
        }
    }

    /// The closest archived copy of a page; None when there is none.
    pub async fn find_archived(&self, url: &str) -> Result<Option<Snapshot>, String> {
        wayback::parse(&self.archive_org(&wayback::lookup_url(url)).await?)
    }

    /// The text of an archived copy. It never replaces the article's own text in the archive.
    pub async fn read_archived(&self, url: &str, snapshot_url: &str, timestamp: &str, title: &str) -> Result<Arc<ExtractedArticle>, String> {
        if !wayback::is_timestamp(timestamp) || !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err("Adresă nepermisă.".into());
        }
        let html = self.archive_org(&wayback::raw_url(timestamp, url)).await?;
        let (content, _) = Self::extract(html, url, title, "").await?;
        if !external::is_readable(&content) {
            return Err("Copia arhivată nu conține un text de articol care poate fi citit în Reader.".into());
        }
        let content = Arc::new(content);
        self.keep_open(snapshot_url, content.clone(), false);
        Ok(content)
    }

    /// The extracted article currently kept in memory (what `Ctrl+F` searches).
    pub fn cached_article(&self, url: &str) -> Option<Arc<ExtractedArticle>> {
        self.articles.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|a| a.0 == url).map(|a| a.2.clone())
    }

    /// How an article is written, from its text read already (never the network).
    fn known_density(&self, a: &Article) -> Option<Density> {
        if let Some(content) = self.cached_article(&a.url) {
            return (content.method != ExtractionMethod::FeedSummary).then(|| quality::density(&content));
        }
        let body = self.store.body(&a.id).ok().flatten()?;
        Some(quality::stored_density(&body))
    }

    /// „Cine a dat primul & ce unghi are". With `load`, texts not read yet are fetched (at most
    /// eight, two at a time); a page that fails simply has no numbers.
    pub async fn compare_story(&self, articles: &[Article], load: bool) -> Comparison {
        let mut densities: HashMap<String, Density> = articles.iter().filter_map(|a| Some((a.id.clone(), self.known_density(a)?))).collect();
        if load {
            let missing: Vec<Article> = articles.iter().filter(|a| !densities.contains_key(&a.id)).take(8).cloned().collect();
            let read = futures::stream::iter(missing).map(|a| async move {
                let content = self.article(&a.url, &a.title, &a.summary).await.ok()?.content;
                (content.method != ExtractionMethod::FeedSummary).then(|| (a.id, quality::density(&content)))
            });
            densities.extend(read.buffer_unordered(2).filter_map(|d| async move { d }).collect::<Vec<_>>().await);
        }
        quality::compare(articles, &densities)
    }

    /// Reads the names in new and edited articles (the first time, in the whole archive): small
    /// batches with a pause between them, only while the app is active. Ends when nothing is left.
    pub async fn index_entities(self: Arc<Self>) {
        if self.indexing.swap(true, Ordering::SeqCst) {
            return;
        }
        while !self.is_paused() {
            let store = self.store.clone();
            if !matches!(tokio::task::spawn_blocking(move || store.index_entities()).await, Ok(Ok(1..))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        self.indexing.store(false, Ordering::SeqCst);
    }

    /// `Ctrl+F` in the Reader: headline + every readable block of the open article. When only the
    /// feed's headline and summary are on screen, those are searched.
    pub fn find_in_article(&self, url: &str, query: &str, exact: bool, title: &str, summary: &str) -> Vec<crate::finder::Match> {
        let Some(article) = self.cached_article(url) else {
            return crate::finder::find(query, &crate::finder::segments(title, Some(summary), &[]), exact);
        };
        crate::finder::find(query, &crate::finder::article_segments(&article, None), exact)
    }

    /// Observator's signed HLS/MP4 stream, fetched with Observator's Referer/Origin only when the
    /// user presses play (it expires, so it is never cached).
    pub async fn resolve_observator(&self, guid: &str) -> Option<String> {
        let script = observator::player_script_url(guid)?;
        let headers = [("Referer", observator::REFERER), ("Origin", observator::ORIGIN)];
        let body = within(self.budget, self.http.get_bytes(&script, true, &headers, 2 << 20)).await?.ok()?;
        observator::stream_url(&String::from_utf8_lossy(&body))
    }

    // ---------- Thumbnails ----------

    /// Downsampled JPEG thumbnail (memory LRU → disk LRU → network + decode).
    pub async fn thumbnail(&self, url: &str, max_edge: u32) -> Option<Arc<Vec<u8>>> {
        let max_edge = max_edge.clamp(160, 960);
        let key = Self::thumbnail_key(url, max_edge)?;
        if let Some(hit) = self.cached_thumbnail(&key) {
            return Some(hit);
        }
        let turn = self.pictures.turn(&key);
        let _turn = turn.lock().await;
        if let Some(hit) = self.cached_thumbnail(&key) {
            return Some(hit);
        }
        let small = self.make_thumbnail(url, &key, max_edge).await?;
        Some(self.memory.insert(key, small))
    }

    fn thumbnail_key(url: &str, max_edge: u32) -> Option<String> {
        let parsed = url::Url::parse(url).ok()?;
        matches!(parsed.scheme(), "http" | "https").then(|| images::cache_key(&format!("{max_edge}:{url}")))
    }

    fn cached_thumbnail(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.memory.get(key).or_else(|| Some(self.memory.insert(key.to_string(), self.disk.as_ref()?.get(key)?)))
    }

    /// Downloads, shrinks and stores one picture on disk.
    async fn make_thumbnail(&self, url: &str, key: &str, max_edge: u32) -> Option<Vec<u8>> {
        if self.pictures.is_missing(url) {
            return None;
        }
        let referer = Source::of_url(url).map(|s| format!("{}/", s.home()));
        let original = {
            let _place = self.pictures.place(url).await?;
            match within(self.budget, self.http.get_image(url, referer.as_deref(), images::MAX_SOURCE_BYTES)).await {
                Some(Ok(bytes)) => {
                    self.pictures.answered(url);
                    bytes
                }
                Some(Err(e)) if !is_refusal(&e) => {
                    self.pictures.answered(url);
                    self.pictures.set_missing(url);
                    return None;
                }
                _ => {
                    // Without a network nobody refused anything.
                    if local_address().is_some() {
                        self.pictures.refused(url);
                    }
                    return None;
                }
            }
        };
        let _permit = self.decode.acquire().await.ok()?;
        let Ok(small) = tokio::task::spawn_blocking(move || images::downsample(&original, max_edge)).await.ok()? else {
            self.pictures.set_missing(url);
            return None;
        };
        if let Some(disk) = &self.disk {
            disk.put(key, &small);
        }
        Some(small)
    }

    /// Puts the pictures just ahead of the reader on disk, so they are ready when their rows
    /// arrive. A new call replaces the pictures still waiting from the one before.
    pub async fn prefetch_thumbnails(&self, pictures: &[(String, u32)]) {
        let Some(disk) = &self.disk else { return };
        let round = self.prefetch_round.fetch_add(1, Ordering::SeqCst) + 1;
        join_all(pictures.iter().map(|(url, edge)| async move {
            let edge = (*edge).clamp(160, 960);
            let Some(key) = Self::thumbnail_key(url, edge) else { return };
            let _wait = self.prefetch_wait.acquire().await;
            if self.is_paused() || self.prefetch_round.load(Ordering::SeqCst) != round || disk.contains(&key) {
                return;
            }
            let turn = self.pictures.turn(&key);
            // On screen already: that request brings it.
            let Ok(_turn) = turn.try_lock() else { return };
            self.make_thumbnail(url, &key, edge).await;
        }))
        .await;
    }

    // ---------- Hydration (authors + exact dates) ----------

    /// Starts a new priority-1 hydration generation: a query / view change cancels the previous one.
    pub fn begin_hydration(&self) -> u64 {
        self.hydration_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn hydration_cancelled(&self, epoch: u64, generation: u64) -> bool {
        self.is_paused() || self.generation() != generation || (epoch != 0 && self.hydration_epoch.load(Ordering::SeqCst) != epoch)
    }

    /// Reads one article page (6 s timeout): byline + exact publish time are written back to
    /// SQLite immediately. A failed / timed-out fetch records nothing, so it is retried later; a
    /// successful fetch with no byline is a negative cache entry (each URL fetched at most once).
    async fn hydrate_one(&self, a: &Article, with_text: bool) -> Option<(Article, Option<String>)> {
        let html = within(Duration::from_secs(6), self.http.get_text(&a.url, false)).await.and_then(Result::ok)?;
        self.last_read.lock().unwrap_or_else(|e| e.into_inner()).insert(a.id.clone(), now_ms());
        let url = a.url.clone();
        let (meta, text) = tokio::task::spawn_blocking(move || {
            let meta = extract_page_meta(&html, &url);
            let text = with_text.then(|| {
                let article = extract_article(&html, &url, "", "");
                if article.method == ExtractionMethod::FeedSummary {
                    return String::new();
                }
                article.blocks.iter().filter_map(|b| b.text()).collect::<Vec<_>>().join("\n")
            });
            (meta, text)
        })
        .await
        .ok()?;
        let author = meta.author.as_deref().and_then(crate::author::normalize_author);
        let page = crate::store::Hydrated { author, published: meta.published, modified: meta.modified, title: meta.title.clone(), summary: meta.summary.clone(), image: meta.image.clone() };
        let updated = self.store.record_page(&a.id, &page, now_ms()).ok().flatten();
        if let Some(t) = text.as_deref().filter(|t| t.split_whitespace().count() > 30) {
            let _ = self.store.store_body(&a.id, t, now_ms());
        }
        Some((updated.unwrap_or_else(|| a.clone()), text))
    }

    /// PRIORITY 1: on-demand hydration of the visible cards and ALL loaded search / date-edition
    /// results missing an author or a verified date. Batches of 4 concurrent fetches, 6 s each,
    /// cancellable (`begin_hydration` on query change; pause on hide / minimize / Battery Saver).
    /// With `wanted`, hydrated candidates that do not match the searched journalist / topic are
    /// reported as `evicted`. `on_update` runs for every article that gained information.
    pub async fn hydrate<F>(self: Arc<Self>, articles: Vec<Article>, wanted: Option<Wanted>, epoch: u64, on_update: F)
    where
        F: Fn(HydrationUpdate) + Send + Sync + 'static,
    {
        let generation = self.generation();
        let on_update = Arc::new(on_update);
        let pending: HashSet<String> = self.store.needs_hydration(&articles).into_iter().collect();
        let todo: Vec<Article> = articles.into_iter().filter(|a| pending.contains(&a.id)).collect();
        if todo.is_empty() {
            return;
        }
        self.priority_active.fetch_add(1, Ordering::SeqCst);
        let with_text = matches!(wanted, Some(Wanted::Topic(_)));
        let mut tasks = Vec::new();
        // Sites that ask for a pause between pages are read one page at a time, beside the rest.
        let (polite, todo): (Vec<Article>, Vec<Article>) = todo.into_iter().partition(|a| asks_for_crawl_delay(&a.url));
        if !polite.is_empty() {
            let (engine, on_update, wanted) = (self.clone(), on_update.clone(), wanted.clone());
            tasks.push(tokio::spawn(async move {
                for a in polite {
                    if engine.hydration_cancelled(epoch, generation) || engine.http.gate().is_blocked(&a.url) {
                        return;
                    }
                    engine.http.wait_turn(&a.url).await;
                    let Some((article, text)) = engine.hydrate_one(&a, with_text).await else { continue };
                    if engine.hydration_cancelled(epoch, generation) {
                        return;
                    }
                    let evicted = wanted.as_ref().is_some_and(|w| !hygiene::is_relevant(&article, true, w, text.as_deref()));
                    on_update(HydrationUpdate { article, evicted });
                }
            }));
        }
        for a in todo {
            if self.hydration_cancelled(epoch, generation) {
                break;
            }
            let Ok(permit) = self.hydrate_net.clone().acquire_owned().await else { break };
            if self.hydration_cancelled(epoch, generation) {
                break;
            }
            let (engine, on_update, wanted) = (self.clone(), on_update.clone(), wanted.clone());
            tasks.push(tokio::spawn(async move {
                let _permit = permit;
                let Some((article, text)) = engine.hydrate_one(&a, with_text).await else { return };
                if engine.hydration_cancelled(epoch, generation) {
                    return;
                }
                let evicted = wanted.as_ref().is_some_and(|w| !hygiene::is_relevant(&article, true, w, text.as_deref()));
                on_update(HydrationUpdate { article, evicted });
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        self.priority_active.fetch_sub(1, Ordering::SeqCst);
    }

    /// Latest rows on screen: when did the outlet last edit them? Read from the article page for the
    /// outlets whose feed does not say, each page at most once in 15 minutes.
    pub async fn check_edits<F>(self: Arc<Self>, articles: Vec<Article>, on_update: F)
    where
        F: Fn(HydrationUpdate),
    {
        let generation = self.generation();
        for a in self.due_edit_checks(articles, now_ms()) {
            let Ok(_permit) = self.hydrate_net.acquire().await else { return };
            if self.hydration_cancelled(0, generation) {
                return;
            }
            let Some((article, _)) = self.hydrate_one(&a, false).await else { continue };
            if article != a {
                on_update(HydrationUpdate { article, evicted: false });
            }
        }
    }

    /// The articles whose page may be read for an edit now; they count as read from here on.
    fn due_edit_checks(&self, articles: Vec<Article>, now: i64) -> Vec<Article> {
        let mut last = self.last_read.lock().unwrap_or_else(|e| e.into_inner());
        last.retain(|_, at| now - *at < EDIT_CHECK_AGE_MS);
        articles
            .into_iter()
            .filter(|a| {
                let due = matches!(a.source, Source::Protv | Source::Observator | Source::Kanald)
                    && now - a.published_at < EDIT_CHECK_AGE_MS
                    && last.get(&a.id).is_none_or(|at| now - at >= EDIT_CHECK_MS);
                if due {
                    last.insert(a.id.clone(), now);
                }
                due
            })
            .collect()
    }

    /// PRIORITY 2: background sweep over everything stored (all six outlets, every category, no
    /// 20–30 item blind spot) that still has no byline check. Yields to priority-1 work and stops
    /// immediately when the app is hidden, minimized or in Battery Saver (pause / generation bump).
    pub async fn sweep_authors<F>(self: Arc<Self>, max: usize, on_update: F)
    where
        F: Fn(HydrationUpdate) + Send + Sync + 'static,
    {
        let generation = self.generation();
        let mut done = 0;
        while done < max {
            let skip: Vec<Source> = Source::active().into_iter().filter(|s| asks_for_crawl_delay(s.home()) || self.http.gate().is_blocked(s.home())).collect();
            let batch = self.store.unchecked_articles(24, &skip).unwrap_or_default();
            if batch.is_empty() {
                break;
            }
            let mut tasks = Vec::new();
            for a in batch {
                while self.priority_active.load(Ordering::SeqCst) > 0 {
                    if self.hydration_cancelled(0, generation) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                if self.hydration_cancelled(0, generation) {
                    return;
                }
                let Ok(permit) = self.hydrate_net.clone().acquire_owned().await else { return };
                let engine = self.clone();
                tasks.push(tokio::spawn(async move {
                    let _permit = permit;
                    // Mark the row checked even when the fetch fails once, so a dead URL cannot
                    // block the sweep forever.
                    match engine.hydrate_one(&a, false).await {
                        Some((article, _)) => Some(article),
                        None => {
                            let _ = engine.store.set_author(&a.id, None, now_ms());
                            None
                        }
                    }
                }));
                done += 1;
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            for t in tasks {
                if let Ok(Some(article)) = t.await {
                    on_update(HydrationUpdate { article, evicted: false });
                }
            }
        }
    }

    // ---------- User-added sites ----------

    /// Fills the registry behind [`Source`] from the database (at launch and after every change).
    pub fn reload_sources(&self) -> Vec<CustomSource> {
        let all = self.store.custom_sources().unwrap_or_default();
        custom::set_registry(all.clone());
        all
    }

    async fn probe(&self, url: &str) -> Result<String, String> {
        match within(Duration::from_secs(6), self.http.get_text(url, false)).await {
            Some(Ok(text)) => Ok(text),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("timp de așteptare depășit".into()),
        }
    }

    async fn probe_feed(&self, url: &str) -> Option<Feed> {
        self.probe(url).await.ok().and_then(|t| parse_feed(&t))
    }

    /// "Adaugă site": finds the feed behind any address, its clean name, its icon and whether it is
    /// WordPress, then stores it. Errors are sentences for the user.
    pub async fn add_source(&self, address: &str) -> Result<CustomSource, String> {
        let url = custom::normalize_address(address).ok_or("Adresa nu este validă. Scrie ceva de tipul www.site.ro.")?;
        let first = self.probe(&url).await;
        let mut found = None;
        let mut page = None;
        match &first {
            Ok(text) => match parse_feed(text) {
                Some(feed) => found = Some((url.clone(), feed)),
                None => {
                    let facts = custom::page_facts(text, &url);
                    for link in facts.feeds.iter().take(4) {
                        if let Some(feed) = self.probe_feed(link).await {
                            found = Some((link.clone(), feed));
                            break;
                        }
                    }
                    page = Some(facts);
                }
            },
            // A site that refuses its homepage may still serve /feed; a direct address does not.
            Err(reason) if url::Url::parse(&url).is_ok_and(|u| u.path().len() > 1) => return Err(format!("Site-ul nu răspunde ({reason}).")),
            Err(_) => {}
        }
        let root = custom::site_root(&url).unwrap_or_else(|| url.clone());
        if found.is_none() {
            for path in custom::PROBE_PATHS {
                let candidate = format!("{}{path}", root.trim_end_matches('/'));
                if let Some(feed) = self.probe_feed(&candidate).await {
                    found = Some((candidate, feed));
                    break;
                }
            }
        }
        let Some((feed_url, feed)) = found else {
            return Err(match first {
                Err(reason) => format!("Site-ul nu răspunde ({reason})."),
                Ok(_) => "Site-ul nu oferă o listă de știri (RSS) pe care NewsRO s-o poată citi.".into(),
            });
        };
        let key = custom::feed_key(&feed_url);
        let existing = self.store.custom_sources().map_err(|e| e.to_string())?;
        let built_in = Source::ALL.into_iter().find(|s| Source::of_url(&feed_url) == Some(*s));
        if let Some(name) = existing.iter().find(|c| custom::feed_key(&c.feed_url) == key).map(|c| c.name.as_str()).or(built_in.map(Source::display_name)) {
            return Err(format!("„{name}” este deja în NewsRO."));
        }
        let site_url = custom::normalize_address(&feed.channel.link).and_then(|l| custom::site_root(&l)).or_else(|| custom::site_root(&feed_url)).unwrap_or(root.clone());
        if page.is_none() || site_url != root {
            page = self.probe(&site_url).await.ok().map(|t| custom::page_facts(&t, &site_url)).or(page);
        }
        let page = page.unwrap_or_default();
        let mut source = CustomSource {
            id: custom::make_id(&site_url, &existing),
            name: custom::clean_name(page.name.as_deref().unwrap_or(&feed.channel.title), &site_url),
            is_wordpress: page.is_wordpress || custom::feed_is_wordpress(&feed),
            feed_url,
            site_url,
            logo: None,
            logo_is_light: false,
            is_enabled: true,
            added_at: now_ms(),
        };
        if source.is_wordpress {
            // Many sites switch the REST API off: only trust it when it really answers.
            let posts = search::wordpress_posts(source.site_url.trim_end_matches('/'), "per_page=1");
            source.is_wordpress = self.probe(&posts.url).await.is_ok_and(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).is_ok());
        }
        for icon in custom::icon_candidates(&page, &feed.channel, &source.site_url) {
            let bytes = within(Duration::from_secs(6), self.http.get_bytes(&icon, false, &[], 2 << 20)).await.and_then(Result::ok);
            if let Some((logo, light)) = bytes.and_then(|b| custom::encode_logo(&b)) {
                source.logo = Some(logo);
                source.logo_is_light = light;
                break;
            }
        }
        self.store.put_custom_source(&source).map_err(|e| e.to_string())?;
        self.reload_sources();
        let mut articles = feed_articles(&feed, Source::Custom(custom::intern(&source.id)), now_ms());
        let _ = self.store.upsert_articles(&mut articles);
        Ok(source)
    }

    // ---------- Library ----------

    pub fn library(&self, shelf: Shelf) -> Vec<Article> {
        self.store.list(shelf).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn future_days_are_refused_without_network() {
        let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
        let q = DateQuery { day: CalendarDay::new(2099, 1, 1).unwrap(), keywords: String::new() };
        let r = engine.date_archive(&q, &Source::ALL).await;
        assert!(r.articles.is_empty());
        assert_eq!(r.statuses.len(), 6);
        assert!(r.statuses.values().all(|s| matches!(s, ArchiveStatus::Unavailable { .. })));
        assert_eq!(r.title, "1 Ianuarie 2099");
        assert_eq!(r.previous_query, "31 dec 2098");
        assert!(r.next_query.is_none());
    }

    #[tokio::test]
    async fn reader_refuses_urls_no_source_listed() {
        let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
        assert_eq!(engine.find_in_article("https://x.ro/a", "buget", false, "Bugetul pe 2027", "Despre buget").len(), 2, "feed text only");
        assert_eq!(engine.article("https://example.com/a", "", "").await.err().as_deref(), Some("Adresă nepermisă."));
        assert_eq!(engine.article("file:///c:/a", "", "").await.err().as_deref(), Some("Adresă nepermisă."));
        assert!(engine.thumbnail("file:///c:/a.jpg", 640).await.is_none());
    }
}
