//! The "Save as" and "Open" window of the portable app, drawn by NewsRO (`ui/files.js`). The one
//! from Windows writes in the registry each time it opens: the folders and files chosen before,
//! its size, how every folder is shown. The portable app writes nothing there.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;

use crate::AppState;

/// The folder used last; it may not exist on the next computer.
const LAST_FOLDER: &str = "filesFolder";
const MOST_ENTRIES: usize = 3000;

#[derive(Default)]
pub struct Files(Mutex<Option<Ask>>);

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Save,
    Open,
    Folder,
}

struct Ask {
    mode: Mode,
    extensions: Vec<String>,
    done: oneshot::Sender<Option<PathBuf>>,
}

#[derive(Clone, Serialize)]
struct Shown {
    mode: Mode,
    kind: String,
    name: String,
    folder: Folder,
}

#[derive(Clone, Serialize)]
pub struct Folder {
    path: String,
    parent: Option<String>,
    folders: Vec<Entry>,
    files: Vec<Entry>,
    /// Not everything is listed.
    more: bool,
    places: Vec<Entry>,
}

#[derive(Clone, Serialize)]
struct Entry {
    name: String,
    path: String,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    Done,
    /// The person must agree to replace this file.
    Exists,
    /// The name typed is a folder: it is opened instead.
    Folder(String),
}

/// "Save as" with a proposed name; None when cancelled.
pub async fn save(app: &AppHandle, kind: &str, extension: &str, name: &str) -> Result<Option<PathBuf>, String> {
    ask(app, Mode::Save, kind, &[extension], name).await
}

/// "Open" for one existing file; None when cancelled.
pub async fn pick(app: &AppHandle, kind: &str, extensions: &[&str]) -> Result<Option<PathBuf>, String> {
    ask(app, Mode::Open, kind, extensions, "").await
}

/// The folder to use; None when cancelled.
pub async fn pick_folder(app: &AppHandle) -> Result<Option<PathBuf>, String> {
    ask(app, Mode::Folder, "", &[], "").await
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

async fn ask(app: &AppHandle, mode: Mode, kind: &str, extensions: &[&str], name: &str) -> Result<Option<PathBuf>, String> {
    let extensions: Vec<String> = extensions.iter().map(|e| e.to_string()).collect();
    let (done, answer) = oneshot::channel();
    // A window still open from before counts as cancelled: its sender is dropped here.
    *waiting(&app.state::<Files>()) = Some(Ask { mode, extensions: extensions.clone(), done });
    let last = app.state::<AppState>().engine.store().setting(LAST_FOLDER).ok().flatten().map(PathBuf::from);
    let start = [last, app.path().document_dir().ok(), app.path().home_dir().ok()].into_iter().flatten();
    let places = places(app);
    let folder = tauri::async_runtime::spawn_blocking(move || {
        quiet_drives();
        let mut start = start.chain(places.iter().map(|p| PathBuf::from(&p.path)));
        start.find_map(|path| list(&path, &extensions, places.clone()).ok())
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or("Niciun folder nu poate fi deschis.")?;
    let shown = Shown { mode, kind: kind.into(), name: name.into(), folder };
    app.emit_to("main", "file-window", shown).map_err(|e| e.to_string())?;
    Ok(answer.await.unwrap_or(None))
}

fn waiting(files: &Files) -> std::sync::MutexGuard<'_, Option<Ask>> {
    files.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Another folder in the open window.
#[tauri::command]
pub async fn files_list(app: AppHandle, files: State<'_, Files>, folder: String) -> Result<Folder, String> {
    let extensions = waiting(&files).as_ref().map(|a| a.extensions.clone()).unwrap_or_default();
    let places = places(&app);
    tauri::async_runtime::spawn_blocking(move || {
        quiet_drives();
        list(Path::new(&folder), &extensions, places)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The person chose `name` in `folder` (or typed a whole path).
#[tauri::command]
pub async fn files_choose(files: State<'_, Files>, state: State<'_, AppState>, folder: String, name: String, replace: bool) -> Result<Answer, String> {
    let (mode, extensions) = waiting(&files).as_ref().map(|a| (a.mode, a.extensions.clone())).ok_or("Fereastra nu mai așteaptă un fișier.")?;
    let (path, answer) = tauri::async_runtime::spawn_blocking(move || {
        quiet_drives();
        resolve(Path::new(&folder), &name, mode, &extensions, replace)
    })
    .await
    .map_err(|e| e.to_string())??;
    if answer == Answer::Done {
        // A folder chosen for something else says nothing about where files are saved.
        if let Some(parent) = path.parent().filter(|_| mode != Mode::Folder) {
            let _ = state.engine.store().set_setting(LAST_FOLDER, &parent.display().to_string());
        }
        if let Some(ask) = waiting(&files).take() {
            let _ = ask.done.send(Some(path));
        }
    }
    Ok(answer)
}

/// A new folder in the one shown; returns its path.
#[tauri::command]
pub async fn files_new_folder(folder: String, name: String) -> Result<String, String> {
    let path = Path::new(&folder).join(allowed(&name)?);
    std::fs::create_dir(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "Există deja ceva cu acest nume.".to_string(),
        _ => format!("Folderul nu a putut fi creat: {e}"),
    })?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub fn files_cancel(files: State<'_, Files>) {
    if let Some(ask) = waiting(&files).take() {
        let _ = ask.done.send(None);
    }
}

/// What the name typed stands for.
fn resolve(folder: &Path, typed: &str, mode: Mode, extensions: &[String], replace: bool) -> Result<(PathBuf, Answer), String> {
    let typed = typed.trim().trim_matches('"').trim();
    if typed.is_empty() && mode == Mode::Folder {
        return Ok((folder.to_path_buf(), Answer::Done));
    }
    if typed.is_empty() {
        return Err("Scrie numele fișierului.".into());
    }
    let mut path = std::path::absolute(folder.join(typed)).map_err(|e| e.to_string())?;
    if path.is_dir() {
        let shown = path.display().to_string();
        return Ok((path, Answer::Folder(shown)));
    }
    if mode == Mode::Folder {
        return Err("Folderul nu există.".into());
    }
    if mode == Mode::Open {
        return if path.is_file() { Ok((path, Answer::Done)) } else { Err("Fișierul nu există.".into()) };
    }
    let name = match path.components().next_back() {
        Some(Component::Normal(name)) => allowed(&name.to_string_lossy())?,
        _ => return Err("Scrie numele fișierului.".into()),
    };
    let wanted = extensions.first().map(String::as_str).unwrap_or_default();
    let has = Path::new(&name).extension().is_some_and(|e| e.eq_ignore_ascii_case(wanted));
    path.set_file_name(if has { name } else { format!("{name}.{wanted}") });
    if !path.parent().is_some_and(Path::is_dir) {
        return Err("Folderul nu există.".into());
    }
    if path.exists() && !replace {
        return Ok((path, Answer::Exists));
    }
    Ok((path, Answer::Done))
}

/// The name as Windows will keep it, when it accepts it.
fn allowed(name: &str) -> Result<String, String> {
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() || is_reserved(name) || name.contains(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c)) {
        return Err("Numele nu este permis de Windows. Nu poate conține < > : \" / \\ | ? *".into());
    }
    Ok(name.to_string())
}

/// Names that Windows keeps for devices, with any extension.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| ('1'..='9').contains(&c)))
}

fn list(path: &Path, extensions: &[String], places: Vec<Entry>) -> Result<Folder, String> {
    let entries = std::fs::read_dir(path).map_err(|e| format!("Folderul nu poate fi deschis: {e}"))?;
    let (mut folders, mut files, mut more) = (Vec::new(), Vec::new(), false);
    for entry in entries.flatten() {
        // Follows links, so a linked folder can be opened.
        let Ok(about) = std::fs::metadata(entry.path()) else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_hidden(&name, &about) {
            continue;
        }
        let fits = || Path::new(&name).extension().is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)));
        let into = if about.is_dir() {
            &mut folders
        } else if fits() {
            &mut files
        } else {
            continue;
        };
        if into.len() == MOST_ENTRIES {
            more = true;
            continue;
        }
        into.push(Entry { path: entry.path().display().to_string(), name });
    }
    for entries in [&mut folders, &mut files] {
        entries.sort_by_cached_key(|e| newsro_core::text::fold(&e.name));
    }
    Ok(Folder { path: path.display().to_string(), parent: path.parent().map(|p| p.display().to_string()), folders, files, more, places })
}

#[cfg(windows)]
fn is_hidden(_: &str, about: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    about.file_attributes() & HIDDEN_OR_SYSTEM != 0
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _: &std::fs::Metadata) -> bool {
    name.starts_with('.')
}

/// The account's usual folders, NewsRO's own and every drive.
fn places(app: &AppHandle) -> Vec<Entry> {
    let paths = app.path();
    let own = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    let usual = [("Desktop", paths.desktop_dir().ok()), ("Documente", paths.document_dir().ok()), ("Descărcări", paths.download_dir().ok()), ("Folderul NewsRO", own)];
    let usual = usual.into_iter().filter_map(|(name, path)| Some(Entry { name: name.into(), path: path?.display().to_string() }));
    usual.chain(drives()).collect()
}

#[cfg(windows)]
fn drives() -> Vec<Entry> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    // SAFETY: both only read; the text is NUL-terminated and outlives the call.
    let present = unsafe { GetLogicalDrives() };
    let there = (0..26u8).filter(|i| present & (1 << i) != 0).map(|i| char::from(b'A' + i));
    there
        .map(|letter| {
            let path = format!("{letter}:\\");
            let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let kind = match unsafe { GetDriveTypeW(wide.as_ptr()) } {
                2 => "Stick sau card",
                4 => "Rețea",
                5 => "CD/DVD",
                _ => "Disc",
            };
            Entry { name: format!("{kind} ({letter}:)"), path }
        })
        .collect()
}

#[cfg(not(windows))]
fn drives() -> Vec<Entry> {
    vec![Entry { name: "Disc".into(), path: "/".into() }]
}

/// An empty card reader must answer with an error, not with a Windows message.
fn quiet_drives() {
    #[cfg(windows)]
    // SAFETY: changes only how this thread reports missing disks.
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS};
        SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("newsro-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Ștefan")).unwrap();
        std::fs::create_dir_all(dir.join("arhiva")).unwrap();
        for file in ["vechi.CSV", "poza.png", "alt.csv"] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        dir
    }

    #[test]
    fn a_folder_shows_its_folders_and_only_the_files_that_fit() {
        let dir = folder("lista");
        let shown = list(&dir, &["csv".into()], Vec::new()).unwrap();
        let names = |e: &[Entry]| e.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&shown.folders), ["arhiva", "Ștefan"]);
        assert_eq!(names(&shown.files), ["alt.csv", "vechi.CSV"]);
        assert!(!shown.more && shown.parent.is_some());
        assert!(list(&dir.join("lipsă"), &[], Vec::new()).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_name_becomes_a_file_in_the_folder() {
        let dir = folder("nume");
        let csv = ["csv".to_string()];
        let save = |name: &str, replace: bool| resolve(&dir, name, Mode::Save, &csv, replace);
        assert_eq!(save("revista 27.12", false).unwrap(), (dir.join("revista 27.12.csv"), Answer::Done));
        assert_eq!(save(" \"alt.csv\" ", false).unwrap(), (dir.join("alt.csv"), Answer::Exists));
        assert_eq!(save("alt.csv", true).unwrap().1, Answer::Done);
        assert_eq!(save("arhiva", false).unwrap().1, Answer::Folder(dir.join("arhiva").display().to_string()));
        let elsewhere = dir.join("arhiva").join("a");
        assert_eq!(save(&elsewhere.display().to_string(), false).unwrap().0, dir.join("arhiva").join("a.csv"));
        for wrong in ["", "  ", "a?b", "con", "LPT1.csv", "..", "nu-e/a.csv"] {
            assert!(!matches!(save(wrong, false), Ok((_, Answer::Done | Answer::Exists))), "{wrong}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_what_exists_is_opened() {
        let dir = folder("deschide");
        assert_eq!(resolve(&dir, "", Mode::Folder, &[], false).unwrap(), (dir.clone(), Answer::Done));
        assert!(matches!(resolve(&dir, "arhiva", Mode::Folder, &[], false).unwrap().1, Answer::Folder(_)));
        assert!(resolve(&dir, "alt.csv", Mode::Folder, &[], false).is_err());
        assert_eq!(resolve(&dir, "alt.csv", Mode::Open, &[], false).unwrap(), (dir.join("alt.csv"), Answer::Done));
        assert!(resolve(&dir, "lipsă.csv", Mode::Open, &[], false).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
