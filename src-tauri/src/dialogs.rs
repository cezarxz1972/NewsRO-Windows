//! The Windows "Save as" and "Open" windows, in one place: every command that touches a file the
//! person chose goes through here.

use std::path::PathBuf;

use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, FilePath};

type Picked = Result<Option<PathBuf>, String>;

/// The windows wait for the person, so they are shown from a thread that may wait.
async fn ask(show: impl FnOnce() -> Option<FilePath> + Send + 'static) -> Picked {
    let picked = tauri::async_runtime::spawn_blocking(show).await.map_err(|e| e.to_string())?;
    picked.map(|p| p.into_path().map_err(|e| e.to_string())).transpose()
}

/// Where to save a file; None when cancelled. `kind` names the file type ("Markdown").
pub async fn save(app: &AppHandle, kind: &str, extension: &str, name: &str) -> Picked {
    let dialog = app.dialog().file().add_filter(kind, &[extension]).set_file_name(name);
    ask(move || dialog.blocking_save_file()).await
}

/// The file to open; None when cancelled.
pub async fn pick(app: &AppHandle, kind: &str, extensions: &[&str]) -> Picked {
    let dialog = app.dialog().file().add_filter(kind, extensions);
    ask(move || dialog.blocking_pick_file()).await
}

/// The folder to use; None when cancelled.
pub async fn pick_folder(app: &AppHandle) -> Picked {
    let dialog = app.dialog().file();
    ask(move || dialog.blocking_pick_folder()).await
}

/// Asks where, then writes; the chosen path, or None when cancelled.
pub async fn save_text(app: &AppHandle, kind: &str, extension: &str, name: &str, content: String) -> Result<Option<String>, String> {
    let Some(path) = save(app, kind, extension, name).await? else { return Ok(None) };
    std::fs::write(&path, content).map_err(|e| format!("Fișierul nu a putut fi salvat: {e}"))?;
    Ok(Some(path.display().to_string()))
}

/// Reads a file the person chose, unless it is larger than `limit` bytes.
pub fn read_bounded(path: &std::path::Path, limit: u64, too_large: &str) -> Result<Vec<u8>, String> {
    let unreadable = |e: std::io::Error| format!("Fișierul nu poate fi citit: {e}");
    if std::fs::metadata(path).map_err(unreadable)?.len() > limit {
        return Err(too_large.into());
    }
    std::fs::read(path).map_err(unreadable)
}
