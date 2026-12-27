//! Commands behind "Revista presei", "Statistici redacții", "Stare surse", links opened from
//! elsewhere, the Wayback Machine, "ACTUALIZAT" and the backup file.

use std::sync::Mutex;

use newsro_core::backup::{self, Backup, Mode};
use newsro_core::briefing::BriefingPeriod;
use newsro_core::citation::ExportEntry;
use newsro_core::dates::{now_ms, CalendarDay};
use newsro_core::health::Report;
use newsro_core::model::{Article, ExtractedArticle};
use newsro_core::review::{self, Format};
use newsro_core::revisions::Changes;
use newsro_core::stats::PressroomStats;
use newsro_core::store::Shelf;
use newsro_core::wayback::Snapshot;
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::dialogs;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

const DAY_MS: i64 = 86_400_000;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// ---------- Revista presei, statistics, health ----------

/// The picked articles, or with `day` everything shown of one day's edition.
#[tauri::command]
pub async fn export_review(app: AppHandle, state: State<'_, AppState>, articles: Vec<Article>, format: Format, day: Option<String>) -> CmdResult<Option<String>> {
    let store = state.engine.store();
    let entries: Vec<ExportEntry> =
        articles.into_iter().map(|article| ExportEntry { author: store.author(&article.id).ok().flatten().flatten(), article, date: None }).collect();
    if entries.is_empty() {
        return Err("Selectează cel puțin un articol.".into());
    }
    let (now, edition) = (now_ms(), day.as_deref().and_then(CalendarDay::parse_iso));
    dialogs::save_text(&app, format.label(), format.extension(), &review::file_name(format, &entries, edition, now), review::render(format, &entries, edition, now)).await
}

/// The Briefing on screen as a table for Excel, a page to print or Markdown. `day`, `period` and
/// `generated_at` name it, so a Briefing loaded meanwhile is never saved in its place.
#[tauri::command]
pub async fn export_briefing(app: AppHandle, state: State<'_, AppState>, day: String, period: BriefingPeriod, generated_at: i64, format: Format) -> CmdResult<Option<String>> {
    let briefing = state.days.shown_briefing().filter(|b| b.day == day && b.period == period && b.generated_at == generated_at).ok_or("Briefingul s-a schimbat între timp. Încearcă din nou.")?;
    if briefing.story_count == 0 {
        return Err("Briefingul este gol.".into());
    }
    dialogs::save_text(&app, format.label(), format.extension(), &review::briefing_file_name(format, &briefing), review::render_briefing(format, &briefing)).await
}

/// `days`: 7 or 30; None for the whole archive.
#[tauri::command(async)]
pub fn pressroom_stats(state: State<'_, AppState>, days: Option<i64>) -> CmdResult<PressroomStats> {
    let since = days.map_or(0, |d| now_ms() - d.clamp(1, 3650) * DAY_MS);
    state.engine.store().pressroom_stats(since).map_err(text)
}

#[tauri::command]
pub fn source_health(state: State<'_, AppState>) -> Vec<Report> {
    state.engine.health().reports()
}

// ---------- Links from elsewhere, archived copies, edits ----------

#[tauri::command]
pub async fn open_link(state: State<'_, AppState>, url: String, save: bool) -> CmdResult<Article> {
    let article = state.engine.open_link(&url).await?;
    if save {
        state.engine.store().add(Shelf::Saved, &article, now_ms()).map_err(text)?;
        state.engine.keep_offline(&article).await;
    }
    Ok(article)
}

#[tauri::command]
pub fn qr_code(text: String) -> Option<String> {
    newsro_core::qr::svg(&text)
}

#[tauri::command]
pub async fn find_archived(state: State<'_, AppState>, url: String) -> CmdResult<Option<Snapshot>> {
    state.engine.find_archived(&url).await
}

#[tauri::command]
pub async fn read_archived(state: State<'_, AppState>, url: String, snapshot: String, timestamp: String, title: String) -> CmdResult<ExtractedArticle> {
    Ok(state.engine.read_archived(&url, &snapshot, &timestamp, &title).await?.as_ref().clone())
}

#[tauri::command(async)]
pub fn article_changes(state: State<'_, AppState>, id: String) -> CmdResult<Option<Changes>> {
    state.engine.store().changes(&id).map_err(text)
}

// ---------- Backup file ----------

/// A checked file waiting for "Îmbină" or "Înlocuiește".
#[derive(Default)]
pub struct PendingBackup(Mutex<Option<Backup>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    name: String,
    exported_at: i64,
    platform: String,
    contents: String,
}

#[tauri::command]
pub async fn export_backup(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Option<String>> {
    let (engine, now) = (state.engine.clone(), now_ms());
    let (content, contents) = tauri::async_runtime::spawn_blocking(move || {
        let file = engine.store().backup(now).map_err(text)?;
        Ok::<_, String>((file.encode().map_err(text)?, file.contents()))
    })
    .await
    .map_err(text)??;
    let saved = dialogs::save_text(&app, "Backup NewsRO", "json", &backup::file_name(now), content).await?;
    Ok(saved.map(|path| format!("Backup salvat în {path}: {contents}.")))
}

/// Reads and checks a file; nothing changes until `import_backup`. None when cancelled.
#[tauri::command]
pub async fn choose_backup(app: AppHandle, pending: State<'_, PendingBackup>) -> CmdResult<Option<BackupFile>> {
    let Some(file) = dialogs::pick(&app, "Backup NewsRO", &["json"]).await? else { return Ok(None) };
    let path = file.clone();
    let checked = tauri::async_runtime::spawn_blocking(move || {
        Backup::decode(&dialogs::read_bounded(&path, backup::MAX_BYTES, "Fișierul este prea mare pentru un backup NewsRO.")?)
    });
    let checked = checked.await.map_err(text)??;
    let shown = BackupFile {
        name: file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        exported_at: checked.exported_at.0,
        platform: checked.platform.clone(),
        contents: checked.contents(),
    };
    *pending.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(checked);
    Ok(Some(shown))
}

/// The sentence to show. The frontend reloads what it keeps in memory afterwards.
#[tauri::command]
pub async fn import_backup(state: State<'_, AppState>, pending: State<'_, PendingBackup>, mode: Mode) -> CmdResult<String> {
    let file = pending.0.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or("Alege din nou fișierul de backup.")?;
    let engine = state.engine.clone();
    let done = tauri::async_runtime::spawn_blocking(move || engine.store().import_backup(&file, mode, now_ms())).await.map_err(text)?;
    let done = done.map_err(|e| format!("Importul nu a reușit, nimic nu s-a schimbat: {e}"))?;
    state.engine.reload_sources();
    let engine = state.engine.clone();
    tauri::async_runtime::spawn(async move { engine.fetch_missing_logos().await });
    Ok(done.summary())
}
