//! The engine behind the Tauri commands: feed, Latest wire, archive search, exact-day archives,
//! Reader View, Observator streams, thumbnails and throttled author enrichment. Every outlet is
//! fetched concurrently under a strict per-source budget; one slow outlet never blocks the rest.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::join_all;
use serde::Serialize;
use tokio::sync::Semaphore;

use crate::archive::{self, ArchiveStatus, SitemapEntry};
use crate::dates::{feed_date_has_seconds, now_ms, parse_date_query, CalendarDay, DateQuery};
use crate::extract::{extract_article, extract_author};
use crate::images::{self, DiskCache, MemoryCache};
use crate::model::{Article, ExtractedArticle, Precision, RankedStory, Source};
use crate::net::Http;
use crate::parse::{article_from_listing, article_spans, articles_from_items, homepage_articles, homepage_images, ordered_slugs, wordpress_articles};
use crate::ranking::{rank, RankingConfig};
use crate::rss::parse_rss;
use crate::search::{self, latest_endpoint, merge_results, merge_wire, search_endpoints, Format, MatchMode, Sort};
use crate::store::{Shelf, Store};
use crate::text::{canonical, slug, truncate};
use crate::video::observator;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedResult {
    pub generated_at: i64,
    pub failed: Vec<Source>,
    pub stories: Vec<RankedStory>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestResult {
    pub generated_at: i64,
    pub failed: Vec<Source>,
    pub items: Vec<Article>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub query: String,
    pub page: u32,
    pub failed: Vec<Source>,
    pub with_more: Vec<Source>,
    pub articles: Vec<Article>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DateArchiveResult {
    pub day: String,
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
        EngineConfig { source_budget: Duration::from_secs(8), enrichment_concurrency: 3 }
    }
}

type SitemapCache = Vec<(String, Instant, Arc<Vec<SitemapEntry>>)>;

pub struct Engine {
    http: Http,
    store: Arc<Store>,
    budget: Duration,
    enrichment: Arc<Semaphore>,
    decode: Arc<Semaphore>,
    generation: AtomicU64,
    paused: AtomicBool,
    sitemaps: tokio::sync::Mutex<SitemapCache>,
    observator_files: tokio::sync::Mutex<Vec<(u32, String)>>,
    observator_starts: Mutex<HashMap<String, i64>>,
    articles: Mutex<Vec<(String, Arc<ExtractedArticle>)>>,
    memory: MemoryCache,
    disk: Option<DiskCache>,
}

async fn within<T>(budget: Duration, work: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(budget, work).await.ok()
}

impl Engine {
    pub fn new(store: Arc<Store>, cache_dir: Option<&Path>, config: EngineConfig) -> Engine {
        Engine {
            http: Http::new(config.source_budget),
            store,
            budget: config.source_budget,
            enrichment: Arc::new(Semaphore::new(config.enrichment_concurrency.max(1))),
            decode: Arc::new(Semaphore::new(2)),
            generation: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            sitemaps: tokio::sync::Mutex::new(Vec::new()),
            observator_files: tokio::sync::Mutex::new(Vec::new()),
            observator_starts: Mutex::new(HashMap::new()),
            articles: Mutex::new(Vec::new()),
            memory: MemoryCache::new(images::MEMORY_BUDGET),
            disk: cache_dir.and_then(|d| DiskCache::new(d, images::DISK_BUDGET).ok()),
        }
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
        self.articles.lock().unwrap_or_else(|e| e.into_inner()).clear();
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
        } else if let Some(h) = home {
            articles = homepage_articles(h, source, now);
        }
        (articles, slugs)
    }

    pub async fn load_feed(&self, force: bool) -> FeedResult {
        let now = now_ms();
        let budget = self.budget;
        let per_source = join_all(Source::ALL.iter().map(|&source| async move {
            let rss = async {
                match source.rss() {
                    Some(u) => within(budget, self.http.try_text(u, force)).await.flatten(),
                    None => None,
                }
            };
            let home = async { within(budget, self.http.try_text(source.home(), force)).await.flatten() };
            let (rss, home) = tokio::join!(rss, home);
            (source, Self::build_source(source, rss.as_deref(), home.as_deref(), now))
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
        let _ = self.store.upsert_articles(&articles);
        let mut stories = rank(&articles, &slugs, now, &RankingConfig::default());
        for st in &mut stories {
            st.lead.summary = truncate(&st.lead.summary, 320);
            for r in &mut st.related {
                r.summary = truncate(&r.summary, 320);
            }
        }
        FeedResult { generated_at: now, failed, stories }
    }

    // ---------- Latest ----------

    pub fn latest_from_rss(source: Source, xml: &str, now: i64) -> Vec<Article> {
        let Ok(items) = parse_rss(xml) else { return Vec::new() };
        let precision: HashMap<String, Precision> = items
            .iter()
            .map(|i| {
                let link = if i.link.is_empty() { &i.guid } else { &i.link };
                (canonical(link), if feed_date_has_seconds(&i.pub_date) { Precision::Second } else { Precision::Minute })
            })
            .collect();
        articles_from_items(&items, source, now)
            .into_iter()
            .map(|mut a| {
                a.precision = Some(*precision.get(&a.id).unwrap_or(&Precision::Minute));
                a
            })
            .collect()
    }

    pub fn latest_from_listing(source: Source, text: &str, format: Format, now: i64) -> Vec<Article> {
        match format {
            Format::Json => wordpress_articles(text, source, now),
            Format::Html => crate::parse::listing_items(text, source)
                .into_iter()
                // Skip undated items and "dates" in the future (usually a date quoted in a headline).
                .filter(|i| i.published.is_some_and(|p| p.0 <= now + 3_600_000))
                .map(|i| article_from_listing(&i, source, now))
                .collect(),
        }
    }

    /// True force-refresh: RSS + "latest" listings of all outlets concurrently, no caches.
    pub async fn load_latest(&self) -> LatestResult {
        let now = now_ms();
        let budget = self.budget.min(Duration::from_secs(6));
        let results = join_all(Source::ALL.iter().map(|&source| async move {
            let endpoint = latest_endpoint(source);
            let rss = async {
                match source.rss() {
                    Some(u) => within(budget, self.http.try_text(u, true)).await.flatten(),
                    None => None,
                }
            };
            let listing = async { within(budget, self.http.try_text(&endpoint.url, true)).await.flatten() };
            let (rss, listing) = tokio::join!(rss, listing);
            let mut out = Vec::new();
            if let Some(x) = rss {
                out.extend(Self::latest_from_rss(source, &x, now));
            }
            if let Some(l) = listing {
                out.extend(Self::latest_from_listing(source, &l, endpoint.format, now));
            }
            (source, out)
        }))
        .await;
        let failed = results.iter().filter(|r| r.1.is_empty()).map(|r| r.0).collect();
        let mut items = merge_wire(results.into_iter().flat_map(|r| r.1).collect(), now);
        items.truncate(250);
        let _ = self.store.apply_authors(&mut items);
        let _ = self.store.upsert_articles(&items);
        LatestResult { generated_at: now, failed, items }
    }

    // ---------- Search ----------

    pub fn search_local(&self, query: &str, mode: MatchMode, sources: &[Source], sort: Sort) -> Vec<Article> {
        let found = self.store.search(query, mode, sources, 60).unwrap_or_default();
        search::sort_results(found, query, sort)
    }

    /// Live archive search on every selected outlet (no date cutoff), one page at a time.
    pub async fn search_archives(&self, query: &str, page: u32, sources: &[Source]) -> SearchResult {
        let now = now_ms();
        let budget = self.budget;
        let sources: Vec<Source> = if sources.is_empty() { Source::ALL.to_vec() } else { sources.to_vec() };
        let results = join_all(sources.iter().map(|&source| async move {
            let work = async {
                let mut ok = false;
                for ep in search_endpoints(source, query, page) {
                    let Some(text) = self.http.try_text(&ep.url, false).await else { continue };
                    ok = true;
                    let articles = match ep.format {
                        Format::Json => wordpress_articles(&text, source, now),
                        Format::Html => crate::parse::listing_items(&text, source).iter().map(|i| article_from_listing(i, source, now)).collect(),
                    };
                    if !articles.is_empty() {
                        return Some(articles);
                    }
                }
                ok.then(Vec::new)
            };
            (source, within(budget, work).await.flatten())
        }))
        .await;
        let mut failed = Vec::new();
        let mut with_more = Vec::new();
        let mut all = Vec::new();
        for (source, r) in results {
            match r {
                None => failed.push(source),
                Some(list) => {
                    if list.len() >= 8 {
                        with_more.push(source);
                    }
                    all.extend(list);
                }
            }
        }
        let mut seen = HashSet::new();
        all.retain(|a| seen.insert(a.id.clone()));
        let _ = self.store.apply_authors(&mut all);
        let _ = self.store.upsert_articles(&all);
        let articles = search::sort_results(all, query, Sort::Relevance);
        SearchResult { query: query.to_string(), page, failed, with_more, articles }
    }

    pub fn detect_date(query: &str) -> Option<DateQuery> {
        parse_date_query(query, now_ms())
    }

    // ---------- Exact-day archives ----------

    pub async fn date_archive(&self, query: &DateQuery, sources: &[Source]) -> DateArchiveResult {
        let now = now_ms();
        let day = query.day;
        let today = CalendarDay::containing(now);
        let sources: Vec<Source> = if sources.is_empty() { Source::ALL.to_vec() } else { sources.to_vec() };
        let mut statuses = HashMap::new();
        let mut articles = Vec::new();
        if day > today {
            for s in &sources {
                statuses.insert(*s, ArchiveStatus::Unavailable { reason: "data este în viitor".into() });
            }
        } else {
            let budget = self.budget;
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
            merged.retain(|a| search::matches(a, &query.keywords, MatchMode::All));
        }
        merged.retain(|a| !a.is_noise);
        merged.sort_by(|a, b| b.published_at.cmp(&a.published_at).then_with(|| b.id.cmp(&a.id)));
        let _ = self.store.apply_authors(&mut merged);
        let _ = self.store.upsert_articles(&merged);
        let next = day.adding(1);
        DateArchiveResult {
            day: day.iso(),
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
            Source::Hotnews => self.hotnews_day(day, now).await,
            Source::Digi24 => self.sitemap_day(&[archive::digi24_sitemap_url(day)], day, source, CalendarDay::new(2012, 6, 1).unwrap()).await,
            Source::Protv => self.sitemap_day(&[archive::protv_sitemap_url(day)], day, source, CalendarDay::new(2017, 1, 1).unwrap()).await,
            Source::Kanald => self.sitemap_day(&archive::kanald_sitemap_urls(day, now), day, source, CalendarDay::new(2017, 1, 1).unwrap()).await,
            Source::Observator => self.observator_day(day).await,
            Source::Agerpres => self.agerpres_day(day).await,
        }
    }

    async fn hotnews_day(&self, day: CalendarDay, now: i64) -> (Option<Vec<Article>>, Option<ArchiveStatus>) {
        let mut out = Vec::new();
        for page in 1..=4 {
            let Some(text) = self.http.try_text(&archive::hotnews_url(day, page, 50), false).await else {
                // WordPress answers 400 past the last page; earlier pages already count.
                return if page == 1 { (None, Some(ArchiveStatus::Failed)) } else { (Some(out), None) };
            };
            let batch = wordpress_articles(&text, Source::Hotnews, now);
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
        let mut data = self.http.get_bytes(url, false, &[], 40 << 20).await.ok()?;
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
        let data = self.http.get_bytes(url, false, &[("Range", "bytes=0-8191")], 1 << 20).await.ok()?;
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
                let Ok(index) = self.http.get_bytes(archive::OBSERVATOR_INDEX, false, &[], 4 << 20).await else {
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
            let Some(html) = self.http.try_text(&archive::agerpres_digest_url(number), false).await else { return (None, Some(ArchiveStatus::Failed)) };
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

    /// Ad-free article (only the six outlets are fetched). The last 12 are kept for instant re-open.
    pub async fn article(&self, url: &str, fallback_title: &str, fallback_summary: &str) -> Result<Arc<ExtractedArticle>, String> {
        if Source::of_url(url).is_none() {
            return Err("Adresă nepermisă.".into());
        }
        if let Some(hit) = self.articles.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|a| a.0 == url) {
            return Ok(hit.1.clone());
        }
        let html = within(self.budget + Duration::from_secs(1), self.http.get_text(url, false))
            .await
            .ok_or_else(|| "Articolul nu a putut fi încărcat (timp depășit).".to_string())?
            .map_err(|e| format!("Articolul nu a putut fi încărcat: {e}"))?;
        let (u, t, s) = (url.to_string(), fallback_title.to_string(), fallback_summary.to_string());
        let extracted = tokio::task::spawn_blocking(move || extract_article(&html, &u, &t, &s)).await.map_err(|e| e.to_string())?;
        if let Some(author) = &extracted.author {
            let _ = self.store.set_author(&canonical(url), Some(author), now_ms());
        }
        let extracted = Arc::new(extracted);
        let mut cache = self.articles.lock().unwrap_or_else(|e| e.into_inner());
        cache.push((url.to_string(), extracted.clone()));
        if cache.len() > 12 {
            cache.remove(0);
        }
        Ok(extracted)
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
        let parsed = url::Url::parse(url).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        let key = images::cache_key(&format!("{max_edge}:{url}"));
        if let Some(hit) = self.memory.get(&key) {
            return Some(hit);
        }
        if let Some(disk) = &self.disk {
            if let Some(bytes) = disk.get(&key) {
                return Some(self.memory.insert(key, bytes));
            }
        }
        let referer = Source::of_url(url).map(|s| format!("{}/", s.home())).unwrap_or_default();
        let headers: Vec<(&str, &str)> = if referer.is_empty() { vec![] } else { vec![("Referer", referer.as_str())] };
        let original = within(self.budget, self.http.get_bytes(url, false, &headers, images::MAX_SOURCE_BYTES)).await?.ok()?;
        let _permit = self.decode.acquire().await.ok()?;
        let small = tokio::task::spawn_blocking(move || images::downsample(&original, max_edge)).await.ok()?.ok()?;
        if let Some(disk) = &self.disk {
            disk.put(&key, &small);
        }
        Some(self.memory.insert(key, small))
    }

    // ---------- Author enrichment ----------

    /// Throttled background author lookups for articles without a byline (max 3 concurrent,
    /// 6 s each, at most `limit` per round). Stops as soon as the app is hidden, minimized or on
    /// battery saver (generation bump / pause). `on_found(id, author)` runs for each new byline.
    pub async fn enrich_authors<F>(self: Arc<Self>, articles: Vec<Article>, limit: usize, on_found: F)
    where
        F: Fn(String, String) + Send + Sync + 'static,
    {
        let generation = self.generation();
        let on_found = Arc::new(on_found);
        let pending: Vec<Article> = articles
            .into_iter()
            .filter(|a| a.author.is_none() && matches!(self.store.author(&a.id), Ok(None)))
            .take(limit)
            .collect();
        let mut tasks = Vec::new();
        for a in pending {
            if self.is_paused() || self.generation() != generation {
                break;
            }
            let Ok(permit) = self.enrichment.clone().acquire_owned().await else { break };
            if self.is_paused() || self.generation() != generation {
                break;
            }
            let engine = self.clone();
            let on_found = on_found.clone();
            tasks.push(tokio::spawn(async move {
                let _permit = permit;
                let html = within(Duration::from_secs(6), engine.http.get_text(&a.url, false)).await.and_then(Result::ok);
                if engine.generation() != generation {
                    return;
                }
                let Some(html) = html else { return };
                let url = a.url.clone();
                let author = tokio::task::spawn_blocking(move || extract_author(&html, &url)).await.ok().flatten();
                let _ = engine.store.set_author(&a.id, author.as_deref(), now_ms());
                if let Some(name) = author {
                    on_found(a.id.clone(), name);
                }
            }));
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        for t in tasks {
            let _ = t.await;
        }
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
        let r = engine.date_archive(&q, &[]).await;
        assert!(r.articles.is_empty());
        assert_eq!(r.statuses.len(), 6);
        assert!(r.statuses.values().all(|s| matches!(s, ArchiveStatus::Unavailable { .. })));
        assert_eq!(r.title, "1 Ianuarie 2099");
        assert_eq!(r.previous_query, "31 dec 2098");
        assert!(r.next_query.is_none());
    }

    #[tokio::test]
    async fn reader_refuses_urls_outside_the_six_outlets() {
        let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
        assert!(engine.article("https://example.com/a", "", "").await.is_err());
        assert!(engine.thumbnail("file:///c:/a.jpg", 640).await.is_none());
    }
}
