//! Commands for what the user adds: own sites (with OPML), folders ("Dosare") and alert rules.

use newsro_core::alerts::AlertSettings;
use newsro_core::custom::CustomSource;
use newsro_core::dates::now_ms;
use newsro_core::folders::Folder;
use newsro_core::model::Article;
use newsro_core::opml;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

use crate::alerts::{self, Target};
use crate::AppState;

type CmdResult<T> = Result<T, String>;

/// Sites taken from one OPML file; a larger list would make every refresh slow.
const MAX_IMPORT: usize = 60;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// ---------- Own sites ----------

#[tauri::command]
pub fn list_sources(state: State<'_, AppState>) -> CmdResult<Vec<CustomSource>> {
    state.engine.store().custom_sources().map_err(text)
}

/// Any address: the site, a section or the feed itself.
#[tauri::command]
pub async fn add_source(state: State<'_, AppState>, address: String) -> CmdResult<CustomSource> {
    state.engine.add_source(&address).await
}

#[tauri::command]
pub fn update_source(state: State<'_, AppState>, id: String, name: Option<String>, enabled: Option<bool>) -> CmdResult<Vec<CustomSource>> {
    let store = state.engine.store();
    let mut source = store.custom_sources().map_err(text)?.into_iter().find(|c| c.id == id).ok_or("Site-ul nu mai există.")?;
    if let Some(name) = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
        source.name = name;
    }
    source.is_enabled = enabled.unwrap_or(source.is_enabled);
    store.put_custom_source(&source).map_err(text)?;
    Ok(state.engine.reload_sources())
}

#[tauri::command]
pub fn remove_source(state: State<'_, AppState>, id: String) -> CmdResult<Vec<CustomSource>> {
    state.engine.store().delete_custom_source(&id).map_err(text)?;
    Ok(state.engine.reload_sources())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub added: usize,
    pub already: usize,
    pub failed: Vec<String>,
}

#[derive(Clone, Serialize)]
struct ImportProgress {
    done: usize,
    total: usize,
}

/// "Importă OPML": None when the dialog was cancelled. Progress arrives as `import-progress`.
#[tauri::command]
pub async fn import_opml(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Option<ImportReport>> {
    let dialog = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || dialog.dialog().file().add_filter("OPML", &["opml", "xml"]).blocking_pick_file()).await.map_err(text)?;
    let Some(picked) = picked else { return Ok(None) };
    let bytes = std::fs::read(picked.into_path().map_err(text)?).map_err(text)?;
    let feeds = opml::parse(&String::from_utf8_lossy(&bytes)).ok_or("Fișierul nu este o listă OPML.")?;
    let total = feeds.len().min(MAX_IMPORT);
    let mut report = ImportReport { added: 0, already: 0, failed: Vec::new() };
    for (done, feed) in feeds.into_iter().take(MAX_IMPORT).enumerate() {
        let _ = app.emit("import-progress", ImportProgress { done, total });
        match state.engine.add_source(&feed.feed_url).await {
            Ok(_) => report.added += 1,
            Err(reason) if reason.contains("este deja") => report.already += 1,
            Err(_) => report.failed.push(if feed.title.is_empty() { feed.feed_url } else { feed.title }),
        }
    }
    Ok(Some(report))
}

/// "Exportă OPML": the chosen path, or None when cancelled.
#[tauri::command]
pub async fn export_opml(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Option<String>> {
    let content = opml::export(&state.engine.store().custom_sources().map_err(text)?);
    let picked = tauri::async_runtime::spawn_blocking(move || app.dialog().file().add_filter("OPML", &["opml"]).set_file_name("Surse NewsRO.opml").blocking_save_file()).await.map_err(text)?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(text)?;
    std::fs::write(&path, content).map_err(text)?;
    Ok(Some(path.display().to_string()))
}

// ---------- Folders ----------

#[derive(Serialize)]
pub struct FolderRow {
    #[serde(flatten)]
    pub folder: Folder,
    pub unread: i64,
}

#[derive(Serialize)]
pub struct FolderPage {
    pub items: Vec<Article>,
    pub total: i64,
}

fn folder(state: &AppState, id: &str) -> CmdResult<Folder> {
    state.engine.store().folder(id).map_err(text)?.ok_or_else(|| "Dosarul nu mai există.".into())
}

#[tauri::command(async)]
pub fn list_folders(state: State<'_, AppState>) -> CmdResult<Vec<FolderRow>> {
    let (store, now) = (state.engine.store(), now_ms());
    Ok(store.folders().map_err(text)?.into_iter().map(|folder| FolderRow { unread: store.folder_unread(&folder, now).unwrap_or(0), folder }).collect())
}

#[tauri::command(async)]
pub fn folder_articles(state: State<'_, AppState>, id: String, offset: Option<usize>) -> CmdResult<FolderPage> {
    let (store, folder) = (state.engine.store(), folder(&state, &id)?);
    Ok(FolderPage { items: store.folder_articles(&folder, 60, offset.unwrap_or(0)).map_err(text)?, total: store.folder_count(&folder).map_err(text)? })
}

#[tauri::command(async)]
pub fn save_folder(state: State<'_, AppState>, folder: Folder) -> CmdResult<Folder> {
    if folder.is_empty() {
        return Err("Alege cel puțin un cuvânt, un autor, o sursă sau o categorie.".into());
    }
    state.engine.store().put_folder(folder, now_ms()).map_err(text)
}

#[tauri::command(async)]
pub fn delete_folder(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.engine.store().delete_folder(&id).map_err(text)
}

#[tauri::command(async)]
pub fn mark_folder_read(state: State<'_, AppState>, id: String) -> CmdResult<Vec<String>> {
    let folder = folder(&state, &id)?;
    state.engine.store().mark_folder_read(&folder, now_ms()).map_err(text)
}

// ---------- Alerts ----------

#[tauri::command]
pub fn get_alert_settings(state: State<'_, AppState>) -> AlertSettings {
    state.engine.store().alert_settings()
}

#[tauri::command]
pub fn set_alert_settings(app: AppHandle, state: State<'_, AppState>, settings: AlertSettings) -> CmdResult<AlertSettings> {
    let store = state.engine.store();
    let settings = settings.cleaned(&store.alert_settings(), now_ms());
    store.set_alert_settings(&settings).map_err(text)?;
    alerts::update_tray(&app, &settings).map_err(text)?;
    Ok(settings)
}

#[tauri::command(async)]
pub fn test_alert(app: AppHandle) -> CmdResult<()> {
    alerts::notify(&app, "Alertele NewsRO funcționează", "Așa vor arăta știrile pe subiectele tale.", Target::View("settings"))
}
