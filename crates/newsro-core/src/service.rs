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

use crate::custom::{self, CustomSource};
use crate::dates::{now_ms, parse_date_query, DateQuery};
use crate::day_archive::DayArchive;
use crate::external;
use crate::extract::{extract_article, extract_page_meta, PageMeta};
use crate::feed::{feed_articles, parse_feed, Feed};
use crate::gate::{asks_for_crawl_delay, is_slow, COURTESY, PACED_BURST, VISIBLE_COURTESY};
use crate::health::{Channel, Route, Tracker};
use crate::images::{self, DiskCache, MemoryCache};
use crate::model::{Article, ExtractedArticle, ExtractionMethod, Precision, RankedStory, Source};
use crate::net::{Http, NetError, MAX_TEXT};
use crate::parse::{article_from_listing, article_spans, articles_from_items, edit_stamped, homepage_articles, homepage_images, ordered_slugs, wordpress_articles};
use crate::online::{self, Direct, OnlineSearch};
use crate::pictures::{is_refusal, Pictures};
use crate::plan::{Cursor, Query};
use crate::protv_archive::ProTvArchive;
use crate::protv_recovery::{is_elsewhere, Recovery};
use crate::quality::{self, Comparison, Density};
use crate::ranking::{rank, RankingConfig};
use crate::reader::{ArchiveReader, Fetch, Paced, State, Step};
use crate::rss::parse_rss;
use crate::search::{self, latest_endpoint, merge_wire, Format, MatchMode};
use crate::names::NameIndex;
use crate::side_index::INDEX_FOLDER;
use crate::store::{Shelf, Store};
use crate::text::{canonical, slug, truncate};
use crate::titles::TitleArchive;
use crate::trends::{self, BreakingSpike, TrendingTopic};
use crate::video::observator;
use crate::wayback::{self, Snapshot};
use crate::wayback_list::{ArchiveOrg, PATIENCE, YEAR_PATIENCE};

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

/// Opened article: the readable content plus the archive row it updated (author + exact date).
pub struct OpenedArticle {
    pub content: Arc<ExtractedArticle>,
    pub updated: Option<Article>,
    /// The page did not answer: this is the copy kept on this computer.
    pub offline: bool,
}

impl OpenedArticle {
    /// A text from web.archive.org says so itself, whether or not the site answers.
    fn kept(content: Arc<ExtractedArticle>) -> OpenedArticle {
        OpenedArticle { offline: content.archived_copy_url.is_none(), content, updated: None }
    }
}

pub struct EngineConfig {
    /// Per-request and per-source budget (5–8 s).
    pub source_budget: Duration,
    pub enrichment_concurrency: usize,
    /// The version of the browser behind the window (see [`crate::net::user_agent`]).
    pub browser_version: Option<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { source_budget: Duration::from_secs(8), enrichment_concurrency: 4, browser_version: None }
    }
}

/// Sub-folders of the app's cache folder.
pub const THUMBNAIL_FOLDER: &str = "thumbs";
pub const SITEMAP_FOLDER: &str = "sitemaps";

/// Longest side of the pictures kept, in pixels. The largest fills the Reader on a screen scaled to
/// 150% or more.
const SMALLEST_PICTURE: u32 = 160;
pub const LARGEST_PICTURE: u32 = 1440;

/// Time a page read in the background may take, and the most of one processor core that reading may
/// use on average.
const QUIET_BUDGET: Duration = Duration::from_secs(30);
const BACKGROUND_EFFORT: f64 = 0.1;

/// The ways an engine reads what it does not get from the feeds (tests answer without a network).
pub struct Fetchers {
    /// The outlets' archives.
    pub listings: Arc<dyn Fetch>,
    /// Pages of single stories.
    pub stories: Arc<dyn Fetch>,
    /// web.archive.org, for stories an outlet lost.
    pub copies: Arc<dyn Fetch>,
    /// The outlets' lists and pages read in the background, by the headline archive and the name
    /// index.
    pub quiet: Arc<dyn Fetch>,
    /// web.archive.org's lists of whole years.
    pub years: Arc<dyn Fetch>,
    /// Google News and GDELT, for "Căutare online".
    pub news: Arc<dyn Fetch>,
    pub texts: Arc<dyn Fetch>,
}

impl Fetchers {
    /// One way for everything (tests).
    pub fn only(fetch: Arc<dyn Fetch>) -> Fetchers {
        Fetchers { listings: fetch.clone(), stories: fetch.clone(), copies: fetch.clone(), quiet: fetch.clone(), years: fetch.clone(), news: fetch.clone(), texts: fetch }
    }
}

pub struct Engine {
    http: Http,
    /// The outlets' archives, listing by listing and sitemap by sitemap.
    reader: Arc<ArchiveReader>,
    /// Any single day, outlet by outlet.
    pub(crate) days: DayArchive,
    /// Pages of single search results.
    stories: Arc<dyn Fetch>,
    /// Saved copies of pages an outlet lost.
    copies: Arc<dyn Fetch>,
    /// The headlines of all years and the names in Știrile ProTV's stories, None without a folder to
    /// keep them in.
    titles: Option<Arc<TitleArchive>>,
    names: Option<Arc<NameIndex>>,
    online: OnlineSearch,
    pub(crate) store: Arc<Store>,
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
    /// The [`Engine::generation`] whose background sweep is running: one at a time is enough.
    sweeping: Mutex<Option<u64>>,
    /// Number of priority-1 hydrations running (the background sweep yields to them).
    priority_active: AtomicUsize,
    paused: AtomicBool,
    /// The last opened articles, the current one last.
    articles: Mutex<Vec<(String, Instant, Arc<ExtractedArticle>)>>,
    /// When each page was last read, for [`Engine::check_edits`].
    last_read: Mutex<HashMap<String, i64>>,
    /// The PC's address on the network it is on, to notice when it joins another one.
    network: Mutex<Option<IpAddr>>,
    /// The ranked stories of the last feed load (the briefing for today is built from them).
    pub(crate) last_stories: Mutex<Vec<RankedStory>>,
    /// How each outlet answered last, for Settings.
    health: Tracker,
    memory: MemoryCache,
    disk: Option<DiskCache>,
}

/// Counts one piece of work for as long as it lives.
struct Busy<'a>(&'a AtomicUsize);

impl<'a> Busy<'a> {
    fn new(counter: &'a AtomicUsize) -> Busy<'a> {
        counter.fetch_add(1, Ordering::SeqCst);
        Busy(counter)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One pass over the pages of a view, or one background sweep: it ends when the view changes or the
/// app is hidden.
#[derive(Clone, Copy)]
struct Round {
    epoch: u64,
    generation: u64,
}

/// Frees the place of the background sweep, unless a newer one has it.
struct Sweeping<'a>(&'a Mutex<Option<u64>>, u64);

impl Drop for Sweeping<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take_if(|generation| *generation == self.1);
    }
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
    /// `cache_dir`: the app's cache folder. Pictures go to its `thumbs`, the outlets' sitemaps to
    /// its `sitemaps`, the headline archive and the name index to its `index`; without one nothing
    /// is kept on disk.
    pub fn new(store: Arc<Store>, cache_dir: Option<&Path>, config: EngineConfig) -> Engine {
        let http = Http::as_browser(config.source_budget, config.browser_version.as_deref());
        let paced = |budget, spare, burst| Arc::new(Paced { http: http.clone(), budget, spare, burst });
        let fetch = Fetchers {
            listings: paced(config.source_budget, 0, PACED_BURST),
            stories: paced(config.source_budget, COURTESY, PACED_BURST),
            copies: Arc::new(ArchiveOrg { http: http.clone(), patience: PATIENCE }),
            quiet: paced(QUIET_BUDGET, COURTESY, 1),
            years: Arc::new(ArchiveOrg { http: http.clone(), patience: YEAR_PATIENCE }),
            news: Arc::new(Direct { http: http.clone(), patience: online::PATIENCE }),
            texts: Arc::new(Direct { http: http.clone(), patience: online::TEXTS_PATIENCE }),
        };
        Engine::with_fetch(store, cache_dir, config, http.clone(), fetch)
    }

    /// With other ways to read archives and results (tests answer them without a network).
    pub fn with_fetch(store: Arc<Store>, cache_dir: Option<&Path>, config: EngineConfig, http: Http, fetch: Fetchers) -> Engine {
        let Fetchers { listings, stories, copies, quiet, years, news, texts } = fetch;
        let index = cache_dir.map(|d| d.join(INDEX_FOLDER));
        let reader = Arc::new(ArchiveReader::new(listings.clone(), cache_dir.map(|d| d.join(SITEMAP_FOLDER))));
        let protv = ProTvArchive::new(listings.clone(), reader.clone(), Some(store.clone()), Some(Recovery::new(listings.clone(), copies.clone())));
        Engine {
            http,
            days: DayArchive::new(listings, store.clone(), protv, config.source_budget * 3),
            reader,
            stories,
            copies,
            titles: index.as_ref().map(|d| Arc::new(TitleArchive::new(&d.join("titles.sqlite"), quiet.clone(), years, BACKGROUND_EFFORT))),
            names: index.map(|d| Arc::new(NameIndex::new(&d.join("names.sqlite"), quiet))),
            online: OnlineSearch::new(news, texts),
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
            sweeping: Mutex::default(),
            priority_active: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
            articles: Mutex::new(Vec::new()),
            last_read: Mutex::new(HashMap::new()),
            network: Mutex::new(local_address()),
            last_stories: Mutex::new(Vec::new()),
            health: Tracker::default(),
            memory: MemoryCache::new(images::MEMORY_BUDGET),
            disk: cache_dir.and_then(|d| DiskCache::new(&d.join(THUMBNAIL_FOLDER), images::DISK_BUDGET).ok()),
        }
    }

    /// The headlines of all years.
    pub fn titles(&self) -> Option<&Arc<TitleArchive>> {
        self.titles.as_ref()
    }

    /// "Căutare online".
    pub fn online(&self) -> &OnlineSearch {
        &self.online
    }

    /// What this computer has about a subject, for the page of the online search: stories it knows,
    /// then headlines gathered from the outlets' lists.
    pub fn online_local(&self, text: &str, source: Option<Source>) -> Vec<Article> {
        let sources: Vec<Source> = source.into_iter().collect();
        let mut found = self.store.search(text, MatchMode::All, &sources, online::LOCAL_LIMIT, 0).unwrap_or_default();
        if let Some(titles) = &self.titles {
            let known: HashSet<String> = found.iter().map(|a| a.id.clone()).collect();
            let query = Query { text: text.to_string(), sources, ..Default::default() };
            found.extend(titles.search(&query, online::LOCAL_LIMIT).into_iter().filter(|a| !known.contains(&a.id)));
        }
        found
    }

    /// The names in Știrile ProTV's stories.
    pub fn names(&self) -> Option<&Arc<NameIndex>> {
        self.names.as_ref()
    }

    /// One bounded fetch: waits for its turn on polite sites and for one of the 4 permits, then
    /// applies the per-request timeout. A dropped connection or a server briefly out of breath is
    /// asked once more within that time; an address that keeps failing is left alone for a while
    /// (see [`crate::breaker`]), unless the person asks for a refresh.
    async fn net_text(&self, url: &str, force: bool) -> Option<String> {
        const SECOND_TRY: Duration = Duration::from_millis(700);
        if !self.http.breaker().admits(url, force, now_ms()) {
            let minutes = self.http.breaker().remaining(url, now_ms()).map_or(1, |p| p.as_secs().div_ceil(60).max(1));
            self.health.note_answer(url, Some(format!("nu a răspuns de mai multe ori, se reîncearcă peste {minutes} min")));
            return None;
        }
        self.http.wait_turn(url).await;
        let _permit = self.net.acquire().await.ok()?;
        let answer = within(self.budget, async {
            match self.http.get_current(url, force).await {
                Err(e) if e.is_passing() => {
                    tokio::time::sleep(SECOND_TRY).await;
                    self.http.get_current(url, force).await
                }
                answer => answer,
            }
        })
        .await;
        let error = match &answer {
            Some(Ok(_)) => None,
            Some(Err(NetError::Request(_))) => Some("fără răspuns".into()),
            Some(Err(e)) => Some(e.to_string()),
            None => Some("timp de așteptare depășit".into()),
        };
        // A check or a named pause has its own rule, and "no such page" is an answer.
        let is_failure = match &answer {
            Some(Ok(_)) => false,
            Some(Err(NetError::BrowserCheck | NetError::Paused)) => false,
            Some(Err(e)) => is_refusal(e),
            None => true,
        };
        if !is_failure {
            self.http.breaker().answered(url);
        } else if local_address().is_some() {
            // Without a network nobody failed.
            self.http.breaker().failed(url, now_ms());
        }
        self.health.note_answer(url, error);
        answer.and_then(Result::ok)
    }

    pub fn health(&self) -> &Tracker {
        &self.health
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
            self.http.breaker().forget();
        }
        moved && self.http.gate().network_changed()
    }

    /// Online again after a break, or awake again: what failed meanwhile says nothing about the
    /// outlets, so they and their pictures may be asked at once.
    pub fn network_returned(&self) {
        self.notice_network();
        self.pictures.forget_refusals();
        self.http.breaker().forget();
        self.days.forget_failures();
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
        self.days.release_memory();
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

    /// One more page of an outlet's archive for this search.
    pub async fn archive_step(&self, source: Source, query: &Query, cursor: &Cursor, deep: bool, signed: &[String]) -> Step {
        let step = self.reader.step(source, query, cursor, deep, signed, now_ms()).await;
        let error = match &step.state {
            State::Failed(reason) => Some(reason.clone()),
            _ => None,
        };
        let count = step.articles.as_ref().map_or(0, Vec::len);
        self.health.record(source, Channel::Archive, count, Route::primary("Căutare în arhivă"), error, now_ms());
        step
    }

    /// Reads the page of a search result: the row with the page's own facts, and whether the story
    /// itself (never its sidebars) mentions what was searched for. Only a story that does, or one
    /// `known` to match, is stored. None: the page did not load.
    pub async fn read_result(&self, a: &Article, query: &Query, known: bool) -> Option<(Article, bool)> {
        let html = self.stories.page(&a.url).await.ok()?;
        let (row, wanted) = (a.clone(), query.clone());
        let (mut page, mentions) = tokio::task::spawn_blocking(move || crate::research::judge(&row, &String::from_utf8_lossy(&html), &wanted)).await.ok()?;
        if !mentions && !known {
            return Some((a.clone(), false));
        }
        page.author = page.author.as_deref().and_then(crate::author::normalize_author);
        let mut rows = [a.clone()];
        let now = now_ms();
        let _ = self.store.upsert_articles_at(&mut rows, now);
        let stored = self.store.record_page(&a.id, &page, now).ok().flatten();
        let [row] = rows;
        Some((stored.unwrap_or(row), true))
    }

    /// How many pages of search results the site of this one allows now.
    pub fn room_for_results(&self, a: &Article) -> usize {
        self.stories.room(&a.url)
    }

    pub fn detect_date(query: &str) -> Option<DateQuery> {
        parse_date_query(query, now_ms())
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
        let answer = match within(self.budget + Duration::from_secs(1), self.http.hurried().get_text(url, false)).await {
            // A story the site dropped is answered with its homepage or a section.
            Some(Ok(html)) if Source::of_url(url) == Some(Source::Protv) && is_elsewhere(&html) => Err((true, "pagina nu mai există pe site".to_string())),
            Some(Ok(html)) => Ok(html),
            Some(Err(e)) => Err((matches!(e, NetError::Status(404 | 410)), e.to_string())),
            None => Err((false, "timp depășit".to_string())),
        };
        let html = match (answer, hit) {
            (Ok(html), _) => html,
            // The outlet does not answer now: the copy read earlier is still good.
            (Err(_), Some((_, content))) => return Ok(OpenedArticle::kept(content)),
            // Neither now nor in this session: the copy kept on this computer, else the one the
            // story was found by.
            (Err((is_gone, reason)), None) => {
                if let Some(content) = copy() {
                    let content = Arc::new(content);
                    self.keep_open(url, content.clone(), true);
                    return Ok(OpenedArticle::kept(content));
                }
                return match if is_gone { self.saved_copy(&id).await } else { None } {
                    Some(content) => Ok(OpenedArticle::kept(content)),
                    None => Err(format!("Articolul nu a putut fi încărcat: {reason}")),
                };
            }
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

    /// The text of a story its site lost, from the copy on web.archive.org it was found by. The
    /// facts of the story are known since then.
    pub async fn saved_copy(&self, id: &str) -> Option<Arc<ExtractedArticle>> {
        let story = self.store.get(id).ok().flatten()?;
        let copy = story.archived_copy_url.as_deref().filter(|copy| wayback::from_copy_url(copy).is_some())?;
        let page = self.copies.page(copy).await.ok()?;
        let (mut content, _) = Self::extract(String::from_utf8_lossy(&page).into_owned(), &story.url, &story.title, &story.summary).await.ok()?;
        if content.method == ExtractionMethod::FeedSummary {
            return None;
        }
        content.archived_copy_url = Some(copy.to_string());
        self.keep_text(id, &content);
        let content = Arc::new(content);
        self.keep_open(&story.url, content.clone(), false);
        Some(content)
    }

    async fn extract(html: String, url: &str, title: &str, summary: &str) -> Result<(ExtractedArticle, PageMeta), String> {
        let (u, t, s) = (url.to_string(), title.to_string(), summary.to_string());
        tokio::task::spawn_blocking(move || (extract_article(&html, &u, &t, &s), extract_page_meta(&html, &u))).await.map_err(|e| e.to_string())
    }

    fn page_facts(content: &ExtractedArticle, meta: &PageMeta) -> crate::store::Hydrated {
        crate::store::Hydrated {
            author: content.author.clone().or(meta.author.clone()),
            published: meta.published.or_else(|| content.published_at.map(|p| (p, content.published_precision.unwrap_or(Precision::Minute)))),
            modified: meta.modified,
            title: meta.title.clone(),
            summary: meta.summary.clone(),
            image: meta.image.clone(),
            has_video: Some(content.video.is_some()),
            video_duration: meta.video_duration,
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
        let max_edge = max_edge.clamp(SMALLEST_PICTURE, LARGEST_PICTURE);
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
            let edge = (*edge).clamp(SMALLEST_PICTURE, LARGEST_PICTURE);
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

    /// Starts a new priority-1 hydration round: a query / view change cancels the previous one.
    pub fn begin_hydration(&self) -> u64 {
        self.hydration_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn round(&self, epoch: u64) -> Round {
        Round { epoch, generation: self.generation() }
    }

    fn is_over(&self, round: Round) -> bool {
        self.is_paused() || self.generation() != round.generation || (round.epoch != 0 && self.hydration_epoch.load(Ordering::SeqCst) != round.epoch)
    }

    /// Reads one article page (6 s timeout): byline + exact publish time are written back to
    /// SQLite immediately. A failed / timed-out fetch records nothing, so it is retried later; a
    /// successful fetch with no byline is a negative cache entry (each URL fetched at most once).
    async fn hydrate_one(&self, a: &Article) -> Option<Article> {
        let html = within(Duration::from_secs(6), self.http.get_text(&a.url, false)).await.and_then(Result::ok)?;
        self.last_read.lock().unwrap_or_else(|e| e.into_inner()).insert(a.id.clone(), now_ms());
        let url = a.url.clone();
        let meta = tokio::task::spawn_blocking(move || extract_page_meta(&html, &url)).await.ok()?;
        let author = meta.author.as_deref().and_then(crate::author::normalize_author);
        let page = crate::store::Hydrated { author, published: meta.published, modified: meta.modified, title: meta.title, summary: meta.summary, image: meta.image, has_video: Some(meta.has_video), video_duration: meta.video_duration };
        let updated = self.store.record_page(&a.id, &page, now_ms()).ok().flatten();
        Some(updated.unwrap_or_else(|| a.clone()))
    }

    /// Reads a page for the window; false when nobody waits for it any more.
    async fn hydrate_and_tell(&self, a: &Article, round: Round, on_update: &(impl Fn(Article) + Sync)) -> bool {
        let read = self.hydrate_one(a).await;
        if self.is_over(round) {
            return false;
        }
        if let Some(article) = read {
            on_update(article);
        }
        true
    }

    /// Waits until the site has room for one more page, `spare` pages left to others; false when
    /// the page is not wanted any more or the site refuses.
    async fn waits_for_room(&self, url: &str, spare: usize, round: Round) -> bool {
        const LOOK: Duration = Duration::from_secs(5);
        let is_wanted = || !self.is_over(round) && !self.http.gate().is_blocked(url);
        while is_wanted() {
            if self.http.wait_paced_briefly(url, spare, LOOK).await {
                return is_wanted();
            }
            // A page nobody waits for any more is given up within seconds.
            tokio::time::sleep(self.http.gate().pause(url, spare, now_ms()).clamp(Duration::from_secs(1), LOOK * 3)).await;
        }
        false
    }

    /// PRIORITY 1: on-demand hydration of the visible cards and of the loaded results of a day
    /// missing an author, a verified date or a picture. At most 4 pages at once, 6 s each,
    /// cancellable (`begin_hydration` on a view change; pause on hide / minimize). `on_update` runs
    /// for every page read.
    ///
    /// Sites that ask for a pause between pages, or allow only so many in a few minutes, hold
    /// nobody up: their pages are read on their own, one by one.
    pub async fn hydrate<F>(self: Arc<Self>, articles: Vec<Article>, epoch: u64, on_update: F)
    where
        F: Fn(Article) + Send + Sync + 'static,
    {
        /// Pages of a slow site read for one view (about what fits on two screens), and how many
        /// of them may use a larger part of its allowance.
        const SLOW_DEPTH: usize = 40;
        const SLOW_FIRST: usize = 8;
        let round = self.round(epoch);
        let on_update = Arc::new(on_update);
        let pending: HashSet<String> = self.store.needs_hydration(&articles).into_iter().collect();
        let todo: Vec<Article> = articles.into_iter().filter(|a| pending.contains(&a.id)).collect();
        if todo.is_empty() {
            return;
        }
        // Given back however this ends: the caller may drop the whole call half-way.
        let busy = Busy::new(&self.priority_active);
        let (slow, todo): (Vec<Article>, Vec<Article>) = todo.into_iter().partition(|a| is_slow(&a.url));
        let (polite, todo): (Vec<Article>, Vec<Article>) = todo.into_iter().partition(|a| asks_for_crawl_delay(&a.url));
        let mut tasks = Vec::new();
        if !polite.is_empty() {
            let (engine, on_update) = (self.clone(), on_update.clone());
            tasks.push(tokio::spawn(async move {
                for a in polite {
                    if engine.is_over(round) || engine.http.gate().is_blocked(&a.url) {
                        return;
                    }
                    engine.http.wait_turn(&a.url).await;
                    if !engine.hydrate_and_tell(&a, round, &*on_update).await {
                        return;
                    }
                }
            }));
        }
        let unhurried = {
            let (engine, on_update) = (self.clone(), on_update.clone());
            tokio::spawn(async move {
                for (i, a) in slow.iter().take(SLOW_DEPTH).enumerate() {
                    let spare = if i < SLOW_FIRST { VISIBLE_COURTESY } else { COURTESY };
                    if !engine.waits_for_room(&a.url, spare, round).await || !engine.hydrate_and_tell(a, round, &*on_update).await {
                        return;
                    }
                }
            })
        };
        for a in todo {
            let Ok(permit) = self.hydrate_net.clone().acquire_owned().await else { break };
            if self.is_over(round) {
                break;
            }
            let (engine, on_update) = (self.clone(), on_update.clone());
            tasks.push(tokio::spawn(async move {
                let _permit = permit;
                engine.hydrate_and_tell(&a, round, &*on_update).await;
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        // What is left waits for room most of the time: the background sweep need not.
        drop(busy);
        let _ = unhurried.await;
    }

    /// Latest rows on screen: when did the outlet last edit them? Read from the article page for the
    /// outlets whose feed does not say, each page at most once in 15 minutes.
    pub async fn check_edits<F>(self: Arc<Self>, articles: Vec<Article>, on_update: F)
    where
        F: Fn(Article),
    {
        let round = self.round(0);
        for a in self.due_edit_checks(articles, now_ms()) {
            if is_slow(&a.url) && !self.http.wait_paced_briefly(&a.url, COURTESY, Duration::from_secs(5)).await {
                // Checked another time.
                self.last_read.lock().unwrap_or_else(|e| e.into_inner()).remove(&a.id);
                continue;
            }
            let Ok(_permit) = self.hydrate_net.acquire().await else { return };
            if self.is_over(round) {
                return;
            }
            let Some(article) = self.hydrate_one(&a).await else { continue };
            if article != a {
                on_update(article);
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
    /// when the app is hidden, minimized or in Battery Saver (pause / generation bump). One runs at
    /// a time. Pages a site has no room for now are read later, while the others go on.
    /// `allowed` is asked before every batch (Battery Saver may start meanwhile).
    pub async fn sweep_authors<F>(self: Arc<Self>, max: usize, allowed: impl Fn() -> bool, on_update: F)
    where
        F: Fn(Article) + Send + Sync + 'static,
    {
        /// Pages that fail one after another: the network is gone or the outlets are down.
        const GIVE_UP: usize = 6;
        /// Read a few at a time, not one per wake-up.
        const REST: Duration = Duration::from_secs(60);
        let round = self.round(0);
        {
            let mut sweeping = self.sweeping.lock().unwrap_or_else(|e| e.into_inner());
            if *sweeping == Some(round.generation) {
                return;
            }
            *sweeping = Some(round.generation);
        }
        let _done = Sweeping(&self.sweeping, round.generation);
        let failures = Arc::new(AtomicUsize::new(0));
        // Pages that did not load wait for the next sweep; their stories stay unchecked.
        let failed: Arc<Mutex<HashSet<String>>> = Arc::default();
        let mut done = 0;
        while done < max && failures.load(Ordering::SeqCst) < GIVE_UP && allowed() {
            let skip: Vec<Source> = Source::active().into_iter().filter(|s| asks_for_crawl_delay(s.home()) || self.http.gate().is_blocked(s.home())).collect();
            let missed = failed.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let gate = self.http.gate();
            let mut batch: Vec<Article> = self.store.unchecked_articles(200 + missed.len(), &skip).unwrap_or_default();
            batch.retain(|a| !missed.contains(&a.id));
            let is_waiting = batch.iter().any(|a| is_slow(&a.url));
            // As many pages of a slow site as it has room for.
            let mut room = HashMap::new();
            batch.retain(|a| {
                if is_slow(&a.url) {
                    let room = room.entry(a.source).or_insert_with(|| gate.room(&a.url, COURTESY, now_ms()));
                    let fits = *room > 0;
                    *room = room.saturating_sub(1);
                    return fits;
                }
                gate.takes_background_turn(&a.url, now_ms())
            });
            batch.truncate(24);
            if batch.is_empty() {
                if !is_waiting {
                    break;
                }
                tokio::time::sleep(REST).await;
                if self.is_over(round) {
                    return;
                }
                continue;
            }
            let mut tasks = Vec::new();
            for a in batch {
                while self.priority_active.load(Ordering::SeqCst) > 0 {
                    if self.is_over(round) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                if is_slow(&a.url) && !self.http.wait_paced_briefly(&a.url, COURTESY, Duration::from_secs(1)).await {
                    continue;
                }
                let Ok(permit) = self.hydrate_net.clone().acquire_owned().await else { return };
                if self.is_over(round) {
                    return;
                }
                if failures.load(Ordering::SeqCst) >= GIVE_UP {
                    break;
                }
                let (engine, failures, failed) = (self.clone(), failures.clone(), failed.clone());
                tasks.push(tokio::spawn(async move {
                    let _permit = permit;
                    let found = engine.hydrate_one(&a).await;
                    if found.is_some() {
                        failures.store(0, Ordering::SeqCst);
                    } else {
                        failures.fetch_add(1, Ordering::SeqCst);
                        failed.lock().unwrap_or_else(|e| e.into_inner()).insert(a.id);
                    }
                    found
                }));
                done += 1;
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            for t in tasks {
                if let Ok(Some(article)) = t.await {
                    on_update(article);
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

    async fn find_logo(&self, source: &mut CustomSource, page: &custom::PageFacts, channel: &crate::feed::Channel) {
        for icon in custom::icon_candidates(page, channel, &source.site_url) {
            let bytes = within(Duration::from_secs(6), self.http.get_bytes(&icon, false, &[], 2 << 20)).await.and_then(Result::ok);
            if let Some((logo, light)) = bytes.and_then(|b| custom::encode_logo(&b)) {
                (source.logo, source.logo_is_light) = (Some(logo), light);
                return;
            }
        }
    }

    /// Sites that came from a backup, an OPML list or another computer arrive without a logo.
    /// true when one was found.
    pub async fn fetch_missing_logos(&self) -> bool {
        let mut found = false;
        for mut source in self.store.custom_sources().unwrap_or_default().into_iter().filter(|c| c.logo.is_none() && c.is_enabled) {
            let Ok(text) = self.probe(&source.site_url).await else { continue };
            let page = custom::page_facts(&text, &source.site_url);
            self.find_logo(&mut source, &page, &Default::default()).await;
            found |= source.logo.is_some() && self.store.set_logo(&source.id, source.logo.as_deref(), source.logo_is_light).is_ok();
        }
        if found {
            self.reload_sources();
        }
        found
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
        self.find_logo(&mut source, &page, &feed.channel).await;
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
    async fn without_a_connection_the_sweep_stops_and_marks_nothing_as_read() {
        let store = Arc::new(Store::in_memory().unwrap());
        // Nothing listens there: every page fails at once.
        let mut list: Vec<Article> = (0..40).map(|i| Article { url: format!("http://127.0.0.1:1/{i}"), ..crate::model::sample(&format!("Știrea {i}"), Source::Hotnews, i) }).collect();
        for (i, a) in list.iter_mut().enumerate() {
            a.id = format!("x{i}");
        }
        store.upsert_articles(&mut list).unwrap();
        let engine = Arc::new(Engine::new(store.clone(), None, EngineConfig::default()));
        engine.clone().sweep_authors(400, || true, |_| panic!("nothing was read")).await;
        assert_eq!(store.unchecked_articles(100, &[]).unwrap().len(), 40, "the next sweep tries them again");
        assert_eq!(engine.priority_active.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_dropped_hydration_gives_its_place_back() {
        let store = Arc::new(Store::in_memory().unwrap());
        let engine = Arc::new(Engine::new(store, None, EngineConfig::default()));
        let story = Article { url: "http://127.0.0.1:1/a".into(), precision: Some(Precision::Unknown), ..crate::model::sample("O știre", Source::Hotnews, 1) };
        {
            let work = engine.clone().hydrate(vec![story], 0, |_| {});
            futures::pin_mut!(work);
            let _ = futures::poll!(&mut work);
            assert_eq!(engine.priority_active.load(Ordering::SeqCst), 1);
        }
        assert_eq!(engine.priority_active.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn reader_refuses_urls_no_source_listed() {
        let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
        assert_eq!(engine.find_in_article("https://x.ro/a", "buget", false, "Bugetul pe 2027", "Despre buget").len(), 2, "feed text only");
        assert_eq!(engine.article("https://example.com/a", "", "").await.err().as_deref(), Some("Adresă nepermisă."));
        assert_eq!(engine.article("file:///c:/a", "", "").await.err().as_deref(), Some("Adresă nepermisă."));
        assert!(engine.thumbnail("file:///c:/a.jpg", 640).await.is_none());
    }

    /// One picture, served to whoever asks.
    async fn picture_server(width: u32, height: u32) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut picture = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, height).write_to(&mut picture, image::ImageFormat::Jpeg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0; 4096]).await;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", picture.get_ref().len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(picture.get_ref()).await;
            }
        });
        address
    }

    #[tokio::test]
    async fn a_scaled_screen_gets_the_larger_picture() {
        let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
        let url = format!("{}/mare.jpg", picture_server(3000, 1500).await);
        for (asked, width) in [(240, 240), (960, 960), (LARGEST_PICTURE, 1440), (9000, 1440)] {
            let small = engine.thumbnail(&url, asked).await.expect("a picture");
            assert_eq!(image::load_from_memory(&small).unwrap().width(), width, "{asked}");
        }
    }
}
