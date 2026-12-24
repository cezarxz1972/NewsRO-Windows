//! Typed Tauri v2 commands: the only bridge between the WebView2 frontend and `newsro-core`.
//! Results are plain serde structs (camelCase JSON); no network request ever leaves WebView2,
//! so there are no CORS issues.

use std::sync::Arc;

use newsro_core::dates::CalendarDay;
use std::sync::atomic::Ordering;

use newsro_core::briefing::{BriefingPeriod, DailyBriefing};
use newsro_core::citation::{self, ExportEntry};
use newsro_core::finder::Match;
use newsro_core::hygiene::Wanted;
use newsro_core::maintenance::{AutoClearInterval, MaintenanceReport, StorageLimit, StorageUsage};
use newsro_core::model::{Article, ArticleVideo, ExtractedArticle, Source, VideoKind};
use newsro_core::search::{MatchMode, Sort};
use newsro_core::service::{DateArchiveResult, Engine, FeedResult, HydrationUpdate, LatestResult, SearchResult};
use newsro_core::store::Shelf;
use newsro_core::video::{is_hls, observator};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::power::{self, PowerStatus};
use crate::protocols::proxy_url;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

fn sources(ids: Option<Vec<String>>) -> Vec<Source> {
    ids.unwrap_or_default().iter().filter_map(|s| Source::from_id(s)).collect()
}

/// Starts the low-priority author sweep over everything stored. Only while the window is
/// visible and Battery Saver is off; results stream to the UI as `hydrated` events.
fn spawn_sweep(app: &AppHandle, engine: &Arc<Engine>) {
    if engine.is_paused() || !power::status().allows_background() {
        return;
    }
    tauri::async_runtime::spawn(engine.clone().index_entities());
    let (app, engine) = (app.clone(), engine.clone());
    tauri::async_runtime::spawn(async move {
        engine
            .sweep_authors(120, move |u| {
                let _ = app.emit("hydrated", u);
            })
            .await;
    });
}

#[tauri::command]
pub async fn get_feed(app: AppHandle, state: State<'_, AppState>, force: bool) -> CmdResult<FeedResult> {
    let engine = state.engine.clone();
    let feed = engine.load_feed(force).await;
    let listed: Vec<Article> = feed.stories.iter().flat_map(|s| std::iter::once(&s.lead).chain(&s.related)).cloned().collect();
    crate::alerts::evaluate(&app, &listed);
    spawn_sweep(&app, &engine);
    Ok(feed)
}

#[tauri::command]
pub async fn get_latest(app: AppHandle, state: State<'_, AppState>) -> CmdResult<LatestResult> {
    let engine = state.engine.clone();
    let latest = engine.load_latest().await;
    crate::alerts::evaluate(&app, &latest.items);
    spawn_sweep(&app, &engine);
    Ok(latest)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WantedArg {
    /// "author" or "topic".
    pub kind: String,
    pub text: String,
}

/// PRIORITY 1: hydrate the articles the user is looking at (visible cards, every loaded search /
/// date-edition result). `reset` cancels the previous generation (query or view changed).
#[tauri::command]
pub fn hydrate_visible(app: AppHandle, state: State<'_, AppState>, articles: Vec<Article>, wanted: Option<WantedArg>, reset: Option<bool>) {
    let engine = state.engine.clone();
    if reset.unwrap_or(false) {
        state.hydration_epoch.store(engine.begin_hydration(), Ordering::SeqCst);
    }
    let epoch = state.hydration_epoch.load(Ordering::SeqCst);
    let wanted = wanted.map(|w| if w.kind == "author" { Wanted::Author(w.text) } else { Wanted::Topic(w.text) });
    tauri::async_runtime::spawn(async move {
        engine
            .hydrate(articles, wanted, epoch, move |u| {
                let _ = app.emit("hydrated", u);
            })
            .await;
    });
}

/// Pictures of the rows just below the screen, as (address, width): they go to the disk cache only.
#[tauri::command]
pub fn prefetch_thumbnails(state: State<'_, AppState>, pictures: Vec<(String, u32)>) {
    let engine = state.engine.clone();
    tauri::async_runtime::spawn(async move { engine.prefetch_thumbnails(&pictures).await });
}

/// Latest rows on screen: their pages are asked when the outlet last edited them (at most once in
/// 15 minutes each, never while hidden or on Battery Saver).
#[tauri::command]
pub fn check_edits(app: AppHandle, state: State<'_, AppState>, articles: Vec<Article>) {
    let engine = state.engine.clone();
    if engine.is_paused() || !power::status().allows_background() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        engine
            .check_edits(articles, move |u| {
                let _ = app.emit("hydrated", u);
            })
            .await;
    });
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedDate {
    pub day: String,
    pub title: String,
    pub keywords: String,
}

#[tauri::command]
pub fn detect_date(query: String) -> Option<DetectedDate> {
    Engine::detect_date(&query).map(|q| DetectedDate { day: q.day.iso(), title: q.day.title(), keywords: q.keywords })
}

#[tauri::command]
pub fn search_local(state: State<'_, AppState>, query: String, mode: Option<MatchMode>, sort: Option<Sort>, sources: Option<Vec<String>>, offset: Option<usize>) -> Vec<Article> {
    state.engine.search_local(&query, mode.unwrap_or_default(), &self::sources(sources), sort.unwrap_or_default(), offset.unwrap_or(0))
}

/// Page 1 = the initial pages 1–3 of every outlet; later pages one page at a time.
#[tauri::command]
pub async fn search_archives(state: State<'_, AppState>, query: String, page: Option<u32>, sources: Option<Vec<String>>) -> CmdResult<SearchResult> {
    let q = query.trim().chars().take(120).collect::<String>();
    if q.is_empty() {
        return Err("Lipsește termenul de căutare.".into());
    }
    let sources = self::sources(sources);
    let page = page.unwrap_or(1).clamp(1, 50);
    Ok(if page == 1 { state.engine.search_initial(&q, &sources).await } else { state.engine.search_archives(&q, page, &sources).await })
}

/// "Scanează profund arhiva (toate paginile)": pages 4–15 with live `scan-progress` events.
#[tauri::command]
pub async fn deep_scan_start(app: AppHandle, state: State<'_, AppState>, query: String, sources: Option<Vec<String>>) -> CmdResult<SearchResult> {
    let q = query.trim().chars().take(120).collect::<String>();
    if q.is_empty() {
        return Err("Lipsește termenul de căutare.".into());
    }
    state.scan_cancel.store(false, Ordering::SeqCst);
    let cancel = state.scan_cancel.clone();
    let result = state
        .engine
        .deep_scan(&q, &self::sources(sources), &cancel, move |p| {
            let _ = app.emit("scan-progress", p);
        })
        .await;
    Ok(result)
}

#[tauri::command]
pub fn deep_scan_cancel(state: State<'_, AppState>) {
    state.scan_cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub async fn date_archive(state: State<'_, AppState>, query: String, sources: Option<Vec<String>>) -> CmdResult<DateArchiveResult> {
    let parsed = Engine::detect_date(&query).ok_or_else(|| "Data nu a fost recunoscută.".to_string())?;
    Ok(state.engine.date_archive(&parsed, &self::sources(sources)).await)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedPayload {
    pub content: ExtractedArticle,
    pub updated: Option<Article>,
    pub saved: bool,
    pub offline: bool,
}

#[tauri::command]
pub async fn get_article(app: AppHandle, state: State<'_, AppState>, url: String, title: Option<String>, summary: Option<String>) -> CmdResult<OpenedPayload> {
    let opened = state.engine.article(&url, title.as_deref().unwrap_or(""), summary.as_deref().unwrap_or("")).await?;
    if let Some(a) = &opened.updated {
        let _ = app.emit("hydrated", HydrationUpdate { article: a.clone(), evicted: false });
    }
    let saved = opened.updated.as_ref().map(|a| state.engine.store().contains(Shelf::Saved, &a.id).unwrap_or(false)).unwrap_or(false);
    Ok(OpenedPayload { content: opened.content.as_ref().clone(), updated: opened.updated, saved, offline: opened.offline })
}

#[tauri::command]
pub fn find_in_article(state: State<'_, AppState>, url: String, query: String, exact: Option<bool>, title: Option<String>, summary: Option<String>) -> Vec<Match> {
    state.engine.find_in_article(&url, &query, exact.unwrap_or(false), title.as_deref().unwrap_or(""), summary.as_deref().unwrap_or(""))
}

/// Ids of "monden / advertorial" articles, for the "Fără advertoriale / monden" quick filter.
#[tauri::command]
pub fn soft_ids(articles: Vec<Article>) -> Vec<String> {
    articles.into_iter().filter(newsro_core::briefing::is_soft).map(|a| a.id).collect()
}

#[tauri::command]
pub fn set_read(state: State<'_, AppState>, id: String, read: bool) -> CmdResult<()> {
    state.engine.store().set_read(&id, read, newsro_core::dates::now_ms()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn read_ids(state: State<'_, AppState>) -> Vec<String> {
    state.engine.store().read_ids(5000).map(|s| s.into_iter().collect()).unwrap_or_default()
}

// ---------- Briefing, citations, Markdown export ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingView {
    pub briefing: DailyBriefing,
    pub markdown: String,
}

#[tauri::command]
pub async fn get_briefing(state: State<'_, AppState>, day: Option<String>, period: Option<BriefingPeriod>, sources: Option<Vec<String>>) -> CmdResult<BriefingView> {
    let now = newsro_core::dates::now_ms();
    let day = match day {
        Some(d) => Engine::detect_date(&d).map(|q| q.day).ok_or_else(|| "Data nu a fost recunoscută.".to_string())?,
        None => CalendarDay::containing(now),
    };
    let period = period.unwrap_or_else(|| BriefingPeriod::current(now));
    let briefing = state.engine.briefing(day, period, &self::sources(sources)).await;
    let markdown = briefing.markdown();
    Ok(BriefingView { markdown, briefing })
}

/// Text for `Ctrl+Shift+C`: kind = "reference" | "link" | "text".
#[tauri::command]
pub fn citation(state: State<'_, AppState>, kind: String, article: Article) -> CmdResult<String> {
    let author = state.engine.store().author(&article.id).ok().flatten().flatten().or_else(|| article.author.clone());
    let title = citation::citation_title(&article);
    Ok(match kind.as_str() {
        "reference" => citation::reference(&article, author.as_deref(), Some(&title), None),
        "link" => citation::markdown_link(&article, Some(&title)),
        "text" => {
            let content = state.engine.cached_article(&article.url);
            citation::clean_text(&article, author.as_deref(), content.as_deref())
        }
        _ => return Err("Format necunoscut.".into()),
    })
}

/// Native "Save as" dialog; returns the chosen path or None when cancelled.
#[tauri::command]
pub async fn save_markdown(app: AppHandle, name: String, content: String) -> CmdResult<Option<String>> {
    let file = citation::file_name(&name);
    let picked = tauri::async_runtime::spawn_blocking(move || app.dialog().file().add_filter("Markdown", &["md"]).set_file_name(file).blocking_save_file())
        .await
        .map_err(|e| e.to_string())?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, content).map_err(|e| e.to_string())?;
    Ok(Some(path.display().to_string()))
}

#[tauri::command]
pub fn export_collection(state: State<'_, AppState>, shelf: String, title: String) -> CmdResult<String> {
    let shelf = self::shelf(&shelf)?;
    let store = state.engine.store();
    let entries: Vec<ExportEntry> = store
        .list_with_time(shelf)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(article, at)| ExportEntry { author: store.author(&article.id).ok().flatten().flatten(), article, date: Some(at) })
        .collect();
    let label = if shelf == Shelf::Saved { "Salvat" } else { "Citit" };
    Ok(citation::collection(&title, &entries, label, newsro_core::dates::now_ms()))
}

// ---------- Storage & maintenance ----------

#[tauri::command]
pub fn storage_usage(state: State<'_, AppState>) -> StorageUsage {
    state.maintenance.usage()
}

#[tauri::command]
pub fn set_storage_settings(state: State<'_, AppState>, interval: Option<String>, limit_mb: Option<u64>) -> CmdResult<StorageUsage> {
    let store = state.engine.store();
    if let Some(i) = interval {
        store.set_setting("cleanupInterval", AutoClearInterval::from_id(&i).id()).map_err(|e| e.to_string())?;
    }
    if let Some(mb) = limit_mb {
        store.set_setting("storageLimitMb", &StorageLimit::from_mb(mb).mb().to_string()).map_err(|e| e.to_string())?;
    }
    Ok(state.maintenance.usage())
}

#[tauri::command]
pub async fn clean_cache_now(state: State<'_, AppState>) -> CmdResult<MaintenanceReport> {
    let (m, video) = (state.maintenance.clone(), state.video_active.load(Ordering::SeqCst));
    tauri::async_runtime::spawn_blocking(move || m.run(true, video, newsro_core::dates::now_ms())).await.map_err(|e| e.to_string())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExtendProgress {
    day: u32,
    days: u32,
    added: usize,
    done: bool,
}

/// "Extinde indexul local (ultimele pagini)": progress arrives as `extend-progress` events.
#[tauri::command]
pub async fn extend_index_start(app: AppHandle, state: State<'_, AppState>, days: Option<u32>) -> CmdResult<usize> {
    state.extend_cancel.store(false, Ordering::SeqCst);
    let cancel = state.extend_cancel.clone();
    let days = days.unwrap_or(14).clamp(1, 60);
    let progress_app = app.clone();
    let added = state
        .engine
        .extend_index(days, &cancel, move |day, days, added| {
            let _ = progress_app.emit("extend-progress", ExtendProgress { day, days, added, done: false });
        })
        .await;
    let _ = app.emit("extend-progress", ExtendProgress { day: days, days, added, done: true });
    Ok(added)
}

#[tauri::command]
pub fn extend_index_cancel(state: State<'_, AppState>) {
    state.extend_cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub fn set_video_active(state: State<'_, AppState>, active: bool) {
    state.video_active.store(active, Ordering::SeqCst);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayableVideo {
    /// What `<video>` should load (often through the Referer-aware media proxy).
    pub src: Option<String>,
    pub hls: bool,
    /// Iframe fallback (Observator's own player page or the outlet's embed).
    pub embed: Option<String>,
    /// Always-available "Deschide videoclipul în browser" target.
    pub page: String,
}

/// Resolves a playable stream only when the user presses Play. Observator: the signed HLS
/// stream is fetched with `Referer: https://observatornews.ro/` first (no ads, no IMA SDK, so the
/// anti-adblock screen never triggers); its official embed page is the fallback.
#[tauri::command]
pub async fn resolve_video(state: State<'_, AppState>, video: ArticleVideo, page: String) -> CmdResult<PlayableVideo> {
    let guid = observator::guid(&video.url).or_else(|| video.embed_url.as_deref().and_then(observator::guid));
    if let Some(guid) = guid {
        let stream = state.engine.resolve_observator(&guid).await;
        return Ok(PlayableVideo {
            hls: stream.as_deref().is_some_and(is_hls),
            src: stream.map(|s| proxy_url(&s, observator::REFERER)),
            embed: observator::embed_page_url(&guid),
            page,
        });
    }
    match video.kind {
        VideoKind::Stream => {
            let referer = Source::of_url(&page).map(|s| format!("{}/", s.home())).unwrap_or_else(|| page.clone());
            Ok(PlayableVideo { hls: is_hls(&video.url), src: Some(proxy_url(&video.url, &referer)), embed: video.embed_url.clone(), page })
        }
        VideoKind::Embed => Ok(PlayableVideo { src: None, hls: false, embed: Some(video.url.clone()), page }),
    }
}

fn shelf(name: &str) -> CmdResult<Shelf> {
    match name {
        "saved" => Ok(Shelf::Saved),
        "history" => Ok(Shelf::History),
        _ => Err("Raft necunoscut.".into()),
    }
}

#[tauri::command]
pub fn library_list(state: State<'_, AppState>, shelf: String) -> CmdResult<Vec<Article>> {
    Ok(state.engine.library(self::shelf(&shelf)?))
}

#[tauri::command]
pub fn library_toggle_saved(state: State<'_, AppState>, article: Article) -> CmdResult<bool> {
    let store = state.engine.store();
    if store.contains(Shelf::Saved, &article.id).map_err(|e| e.to_string())? {
        store.remove(Shelf::Saved, &article.id).map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        store.add(Shelf::Saved, &article, newsro_core::dates::now_ms()).map_err(|e| e.to_string())?;
        let engine = state.engine.clone();
        tauri::async_runtime::spawn(async move { engine.keep_offline(&article).await });
        Ok(true)
    }
}

#[tauri::command]
pub fn library_is_saved(state: State<'_, AppState>, id: String) -> bool {
    state.engine.store().contains(Shelf::Saved, &id).unwrap_or(false)
}

#[tauri::command]
pub fn library_add_history(state: State<'_, AppState>, article: Article) -> CmdResult<()> {
    state.engine.store().add(Shelf::History, &article, newsro_core::dates::now_ms()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn library_clear(state: State<'_, AppState>, shelf: String) -> CmdResult<()> {
    state.engine.store().clear(self::shelf(&shelf)?).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_setting(state: State<'_, AppState>, key: String) -> Option<String> {
    state.engine.store().setting(&key).ok().flatten()
}

#[tauri::command]
pub fn set_setting(state: State<'_, AppState>, key: String, value: String) -> CmdResult<()> {
    state.engine.store().set_setting(&key, &value).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn power_status() -> PowerStatus {
    power::status()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub mica: bool,
    pub today: String,
    pub cached_articles: i64,
}

#[tauri::command]
pub fn app_info(window: WebviewWindow, state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: window.app_handle().package_info().version.to_string(),
        mica: crate::webview::mica_applied(&window),
        today: CalendarDay::containing(newsro_core::dates::now_ms()).iso(),
        cached_articles: state.engine.store().article_count().unwrap_or(0),
    }
}

/// Opens an outlet page in the default browser (https only).
#[tauri::command]
pub fn open_external(app: AppHandle, url: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let parsed = url::Url::parse(&url).map_err(|e| e.to_string())?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err("Adresă nepermisă.".into());
    }
    app.opener().open_url(parsed.as_str(), None::<&str>).map_err(|e| e.to_string())
}

/// The frontend reports page visibility too (e.g. the window is covered or on another desktop).
#[tauri::command]
pub fn set_active(app: AppHandle, window: WebviewWindow, state: State<'_, AppState>, active: bool) {
    crate::set_active(&app, &state, window.label(), active);
}
