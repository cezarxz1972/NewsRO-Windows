//! Typed Tauri v2 commands: the only bridge between the WebView2 frontend and `newsro-core`.
//! Results are plain serde structs (camelCase JSON); no network request ever leaves WebView2,
//! so there are no CORS issues.

use std::sync::Arc;

use newsro_core::dates::CalendarDay;
use newsro_core::model::{Article, ArticleVideo, ExtractedArticle, Source, VideoKind};
use newsro_core::search::{MatchMode, Sort};
use newsro_core::service::{DateArchiveResult, Engine, FeedResult, LatestResult, SearchResult};
use newsro_core::store::Shelf;
use newsro_core::video::{is_hls, observator};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::power::{self, PowerStatus};
use crate::protocols::proxy_url;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

fn sources(ids: Option<Vec<String>>) -> Vec<Source> {
    ids.unwrap_or_default().iter().filter_map(|s| Source::from_id(s)).collect()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthorFound {
    id: String,
    author: String,
}

/// Throttled background bylines for articles that have none, only while the window is visible
/// and Battery Saver is off. Results arrive as `authors` events.
fn enrich(app: &AppHandle, engine: &Arc<Engine>, articles: Vec<Article>, limit: usize) {
    if engine.is_paused() || !power::status().allows_background() {
        return;
    }
    let app = app.clone();
    let engine = engine.clone();
    tauri::async_runtime::spawn(async move {
        engine
            .enrich_authors(articles, limit, move |id, author| {
                let _ = app.emit("authors", AuthorFound { id, author });
            })
            .await;
    });
}

#[tauri::command]
pub async fn get_feed(app: AppHandle, state: State<'_, AppState>, force: bool) -> CmdResult<FeedResult> {
    let engine = state.engine.clone();
    let feed = engine.load_feed(force).await;
    let candidates: Vec<Article> = feed.stories.iter().take(40).flat_map(|s| std::iter::once(&s.lead).chain(s.related.iter().take(2))).cloned().collect();
    enrich(&app, &engine, candidates, 40);
    Ok(feed)
}

#[tauri::command]
pub async fn get_latest(app: AppHandle, state: State<'_, AppState>) -> CmdResult<LatestResult> {
    let engine = state.engine.clone();
    let latest = engine.load_latest().await;
    enrich(&app, &engine, latest.items.iter().take(30).cloned().collect(), 30);
    Ok(latest)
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
pub fn search_local(state: State<'_, AppState>, query: String, mode: Option<MatchMode>, sort: Option<Sort>, sources: Option<Vec<String>>) -> Vec<Article> {
    state.engine.search_local(&query, mode.unwrap_or_default(), &self::sources(sources), sort.unwrap_or_default())
}

#[tauri::command]
pub async fn search_archives(state: State<'_, AppState>, query: String, page: Option<u32>, sources: Option<Vec<String>>) -> CmdResult<SearchResult> {
    let q = query.trim().chars().take(120).collect::<String>();
    if q.is_empty() {
        return Err("Lipsește termenul de căutare.".into());
    }
    Ok(state.engine.search_archives(&q, page.unwrap_or(1).clamp(1, 50), &self::sources(sources)).await)
}

#[tauri::command]
pub async fn date_archive(state: State<'_, AppState>, query: String, sources: Option<Vec<String>>) -> CmdResult<DateArchiveResult> {
    let parsed = Engine::detect_date(&query).ok_or_else(|| "Data nu a fost recunoscută.".to_string())?;
    Ok(state.engine.date_archive(&parsed, &self::sources(sources)).await)
}

#[tauri::command]
pub async fn get_article(state: State<'_, AppState>, url: String, title: Option<String>, summary: Option<String>) -> CmdResult<ExtractedArticle> {
    let article = state.engine.article(&url, title.as_deref().unwrap_or(""), summary.as_deref().unwrap_or("")).await?;
    Ok(article.as_ref().clone())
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
