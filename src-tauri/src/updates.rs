//! In-app updates (tauri-plugin-updater). Release builds get the feed address and the public
//! key every update must be signed with from .github/workflows/release-windows.yml; in any
//! other build both are empty and the feature stays hidden. So does it in the portable
//! NewsRO.exe, which an installer could not replace.

use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

fn is_configured(app: &AppHandle) -> bool {
    let key = app.config().plugins.0.get("updater").and_then(|u| u.get("pubkey")).and_then(|k| k.as_str());
    key.is_some_and(|k| !k.is_empty())
}

/// The installer leaves `uninstall.exe` beside the program.
fn is_installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("uninstall.exe").exists())
}

async fn find(app: &AppHandle) -> Result<Option<Update>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    updater.check().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn updates_enabled(app: AppHandle) -> bool {
    is_configured(&app) && is_installed()
}

/// The newer version's number, or nothing when this one is current.
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Option<String>, String> {
    if !updates_enabled(app.clone()) {
        return Ok(None);
    }
    Ok(find(&app).await?.map(|update| update.version))
}

/// Downloads the update, verifies its signature and starts its installer, which closes the app
/// and opens the new version.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    if !updates_enabled(app.clone()) {
        return Err("Actualizările nu sunt disponibile în această versiune.".into());
    }
    let Some(update) = find(&app).await? else { return Ok(()) };
    update.download_and_install(|_, _| {}, || {}).await.map_err(|e| e.to_string())
}
