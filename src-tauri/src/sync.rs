//! Setări › Sincronizare: the chosen folder, the automatic switch and when a sync runs. Nothing
//! polls or watches the folder: a run follows the launch, a few seconds after the person changed
//! something, or „Sincronizează acum".

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use newsro_core::dates::now_ms;
use newsro_core::store::Store;
use newsro_core::sync::{self, Changes, Report, SyncError, FILE_NAME};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{alerts, dialogs, AppState};

/// Quiet time after the last change before it is written.
const DEBOUNCE: Duration = Duration::from_secs(4);
/// The first news come before the first sync.
const AFTER_LAUNCH: Duration = Duration::from_secs(3);
/// NewsRO is closing: a disk that does not answer is not waited for. The file is replaced in one
/// step, so leaving in the middle never damages it.
const AT_EXIT: Duration = Duration::from_secs(3);

const FOLDER: &str = "syncFolder";
const AUTOMATIC: &str = "syncAutomatically";
const LAST_DATE: &str = "syncLastDate";
const LAST_SUMMARY: &str = "syncLastSummary";

#[derive(Default)]
pub struct Sync {
    /// Something changed since the last run began.
    waiting: AtomicBool,
    /// Counts the changes, so only the last one of a series starts a run.
    changes: AtomicU64,
    turn: tokio::sync::Mutex<()>,
    running: AtomicBool,
    error: Mutex<Option<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    folder: Option<String>,
    automatic: bool,
    running: bool,
    last_at: Option<i64>,
    last_summary: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Serialize)]
struct Event {
    status: Status,
    changes: Changes,
}

fn read(store: &Store, key: &str) -> Option<String> {
    store.setting(key).ok().flatten().filter(|v| !v.is_empty())
}

fn folder(store: &Store) -> Option<PathBuf> {
    read(store, FOLDER).map(PathBuf::from)
}

fn is_automatic(store: &Store) -> bool {
    read(store, AUTOMATIC).as_deref() != Some("0")
}

fn status(app: &AppHandle) -> Status {
    let (state, sync) = (app.state::<AppState>(), app.state::<Sync>());
    let store = state.engine.store();
    let error = sync.error.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Status {
        folder: read(store, FOLDER),
        automatic: is_automatic(store),
        running: sync.running.load(Ordering::SeqCst),
        last_at: read(store, LAST_DATE).and_then(|v| v.parse().ok()),
        last_summary: read(store, LAST_SUMMARY),
        error,
    }
}

fn announce(app: &AppHandle, changes: Changes) {
    let _ = app.emit("sync", Event { status: status(app), changes });
}

/// At launch: listens for the person's changes and catches up with the other computers.
pub fn start(app: &AppHandle) {
    let handle = app.clone();
    app.state::<AppState>().engine.store().set_sync_observer(Some(Arc::new(move || changed(&handle))));
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AFTER_LAUNCH).await;
        if is_automatic(handle.state::<AppState>().engine.store()) {
            run(&handle).await;
        }
    });
}

fn changed(app: &AppHandle) {
    let (state, sync) = (app.state::<AppState>(), app.state::<Sync>());
    if folder(state.engine.store()).is_none() || !is_automatic(state.engine.store()) {
        return;
    }
    sync.waiting.store(true, Ordering::SeqCst);
    let this = sync.changes.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(DEBOUNCE).await;
        let sync = app.state::<Sync>();
        if sync.changes.load(Ordering::SeqCst) == this && sync.waiting.load(Ordering::SeqCst) {
            run(&app).await;
        }
    });
}

/// The window is being hidden: what waits is written now, so no timer stays behind.
pub fn flush(app: &AppHandle) {
    if app.state::<Sync>().waiting.load(Ordering::SeqCst) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { run(&app).await });
    }
}

/// Same, when NewsRO closes.
pub fn flush_before_exit(app: &AppHandle) {
    let (state, sync) = (app.state::<AppState>(), app.state::<Sync>());
    let store = state.engine.store();
    let Some(folder) = folder(store).filter(|_| sync.waiting.swap(false, Ordering::SeqCst)) else { return };
    let store = store.clone();
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(sync::synchronize(&store, &folder, now_ms()).map(|report| finish(&store, &report)));
    });
    let _ = wait.recv_timeout(AT_EXIT);
}

fn finish(store: &Store, report: &Report) {
    let _ = store.set_setting(LAST_DATE, &now_ms().to_string());
    let _ = store.set_setting(LAST_SUMMARY, &report.summary());
}

/// One run at a time; a change made during one starts the next.
async fn run(app: &AppHandle) {
    let (state, sync) = (app.state::<AppState>(), app.state::<Sync>());
    let _turn = sync.turn.lock().await;
    let store = state.engine.store().clone();
    let Some(path) = folder(&store) else { return };
    sync.waiting.store(false, Ordering::SeqCst);
    sync.running.store(true, Ordering::SeqCst);
    announce(app, Changes::default());
    let (work_store, work_path) = (store.clone(), path.clone());
    let result = tauri::async_runtime::spawn_blocking(move || sync::synchronize(&work_store, &work_path, now_ms())).await;
    sync.running.store(false, Ordering::SeqCst);
    let mut changes = Changes::default();
    let error = match result {
        Ok(Ok(report)) => {
            changes = report.changes;
            // Disconnected or moved meanwhile: this result says nothing about the folder shown now.
            if folder(&store).as_ref() == Some(&path) {
                finish(&store, &report);
            }
            None
        }
        Ok(Err(e)) => {
            if matches!(e, SyncError::ChangedMeanwhile | SyncError::Unavailable(_) | SyncError::NotWritten(_)) {
                // Still to be written: by the next change, or when the window is hidden.
                sync.waiting.store(true, Ordering::SeqCst);
            }
            Some(e.to_string())
        }
        Err(e) => Some(e.to_string()),
    };
    *sync.error.lock().unwrap_or_else(|e| e.into_inner()) = error;
    if changes.sources {
        state.engine.reload_sources();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if app.state::<AppState>().engine.fetch_missing_logos().await {
                announce(&app, Changes { sources: true, ..Changes::default() });
            }
        });
    }
    if changes.alerts {
        state.alerts_changed.notify_one();
        let _ = alerts::update_tray(app, &store.alert_settings());
    }
    announce(app, changes);
}

// ---------- Commands ----------

#[tauri::command]
pub fn sync_status(app: AppHandle) -> Status {
    status(&app)
}

/// „Alege folderul de sincronizare…": the choice starts a run. The status is unchanged when cancelled.
#[tauri::command]
pub async fn sync_choose_folder(app: AppHandle, state: State<'_, AppState>) -> Result<Status, String> {
    if let Some(path) = dialogs::pick_folder(&app).await? {
        let store = state.engine.store();
        let chosen = path.to_str().ok_or("Numele folderului nu poate fi folosit. Alege alt folder.")?;
        store.set_setting(FOLDER, chosen).map_err(|e| e.to_string())?;
        for key in [LAST_DATE, LAST_SUMMARY] {
            let _ = store.set_setting(key, "");
        }
        run(&app).await;
    }
    Ok(status(&app))
}

/// The file stays where it is, for the other computers.
#[tauri::command]
pub fn sync_disconnect(app: AppHandle, state: State<'_, AppState>, sync: State<'_, Sync>) -> Result<Status, String> {
    let store = state.engine.store();
    for key in [FOLDER, LAST_DATE, LAST_SUMMARY] {
        store.set_setting(key, "").map_err(|e| e.to_string())?;
    }
    sync.waiting.store(false, Ordering::SeqCst);
    *sync.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(status(&app))
}

#[tauri::command]
pub async fn sync_now(app: AppHandle) -> Result<Status, String> {
    run(&app).await;
    Ok(status(&app))
}

#[tauri::command]
pub async fn sync_set_automatic(app: AppHandle, state: State<'_, AppState>, on: bool) -> Result<Status, String> {
    state.engine.store().set_setting(AUTOMATIC, if on { "1" } else { "0" }).map_err(|e| e.to_string())?;
    if on {
        run(&app).await;
    }
    Ok(status(&app))
}

/// „Arată în Explorer".
#[tauri::command]
pub fn sync_reveal(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let folder = folder(state.engine.store()).ok_or("Niciun folder conectat.")?;
    let file = folder.join(FILE_NAME);
    app.opener().reveal_item_in_dir(if file.exists() { file } else { folder }).map_err(|e| e.to_string())
}
