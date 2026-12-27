//! Where NewsRO keeps its files. The installed app uses the user's AppData; the portable build
//! (feature `portable`) keeps everything in `data`, next to NewsRO.exe, and nowhere else. The
//! folder itself is in `newsro_core::portable`; here is what the person is told about it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use newsro_core::dates::now_ms;
use newsro_core::portable::{self, Absorbed};
use newsro_core::store::Store;

pub const PORTABLE: bool = cfg!(feature = "portable");

#[derive(Clone)]
pub struct Places {
    /// Database and settings.
    pub data: PathBuf,
    /// Thumbnails.
    pub cache: PathBuf,
    /// The WebView2 profile (`EBWebView` is created inside).
    pub web: PathBuf,
    /// Temporary files of SQLite and WebView2. None: the account's own Temp folder.
    pub temp: Option<PathBuf>,
}

/// Decided once: the folder must not change under a running app.
static PLACES: OnceLock<Places> = OnceLock::new();
/// Keeps other copies out of the portable folder until the program ends.
static HELD: OnceLock<std::fs::File> = OnceLock::new();

/// The portable layout: every path is inside `dir`.
fn inside(dir: PathBuf) -> Places {
    Places { cache: dir.join("cache"), web: dir.join("web"), temp: Some(dir.join("temp")), data: dir }
}

/// The folder of NewsRO.exe.
fn base() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.parent().ok_or("NewsRO.exe nu este într-un folder.")?.to_path_buf())
}

/// The first call, made by the only running copy, also settles the portable folder.
pub fn places(app: &tauri::AppHandle) -> Result<Places, Box<dyn std::error::Error>> {
    use tauri::Manager;
    if let Some(known) = PLACES.get() {
        return Ok(known.clone());
    }
    let found = if PORTABLE {
        let dir = portable::settle(&base()?)?;
        match hold(&dir) {
            Ok(file) => drop(HELD.set(file)),
            Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => {
                return Err("Folderul lui este deja folosit de un NewsRO deschis pe alt calculator sau în alt cont Windows. Închide-l acolo și pornește din nou.".into());
            }
            // Not every drive supports it; the folder was already proven writable.
            Err(_) => {}
        }
        inside(dir)
    } else {
        let path = app.path();
        Places { data: path.app_data_dir()?, cache: path.app_cache_dir()?, web: path.app_local_data_dir()?, temp: None }
    };
    Ok(PLACES.get_or_init(|| found).clone())
}

/// Windows' code for a file that another program keeps for itself.
const SHARING_VIOLATION: i32 = 32;

/// The copy that was just closed, or that restarts itself, may need a moment to let go.
fn hold(dir: &Path) -> std::io::Result<std::fs::File> {
    let mut tries = 0;
    loop {
        match portable::hold(dir) {
            Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) && tries < 20 => tries += 1,
            answer => return answer,
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// The database, or a sentence the person can act on. A damaged file is set aside, never deleted,
/// and what they made (saved stories, folders, sites, settings) is carried over. A `NewsRO-Date`
/// beside the portable folder is taken over. The text is for the window to show once.
pub fn open_store(places: &Places) -> Result<(Store, Option<String>), String> {
    let path = places.data.join(portable::DATABASE);
    let opened = Store::open_or_recover(&path, now_ms()).map_err(|e| {
        format!(
            "NewsRO nu poate deschide baza de date:\n{}\n\nMotiv: {e}\n\nVerifică dacă este loc liber pe disc și dacă alt program (antivirus, copie de siguranță) ține fișierul deschis, apoi pornește din nou NewsRO.",
            path.display()
        )
    })?;
    let mut said = Vec::new();
    if let Some(copy) = opened.damaged_copy {
        said.push(format!("Baza de date era deteriorată. NewsRO a pornit cu una nouă și a păstrat ce a putut citi din știrile salvate, dosare, site-uri și setări. Fișierul vechi este în {}.", copy.display()));
    }
    let (store, absorbed) = if PORTABLE { portable::absorb(&base()?, &places.data, opened.store, now_ms()).map_err(|e| e.to_string())? } else { (opened.store, None) };
    match absorbed {
        Some(Absorbed::Added(what)) => note(&format!("Preluat din NewsRO-Date: {what}")),
        Some(Absorbed::Damaged(what, kept)) => said.push(format!("Folderul NewsRO-Date de lângă NewsRO era deteriorat. NewsRO a preluat ce a putut citi ({what}) și l-a păstrat în {}.", kept.display())),
        Some(Absorbed::Unreadable(kept)) => said.push(format!("Folderul NewsRO-Date de lângă NewsRO nu a putut fi citit. Este păstrat în {}.", kept.display())),
        None => {}
    }
    said.iter().for_each(|text| note(text));
    Ok((store, (!said.is_empty()).then(|| said.join("\n\n"))))
}

/// Empties the portable folder's own Temp and gives it to SQLite. Runs before the database opens
/// and only in the first copy of NewsRO, so nothing in there is in use.
pub fn prepare_temp(places: &Places) -> Result<(), String> {
    let Some(temp) = &places.temp else { return Ok(()) };
    let _ = std::fs::remove_dir_all(temp);
    std::fs::create_dir_all(temp).map_err(|e| format!("{}\n{e}", temp.display()))?;
    newsro_core::tempdir::set_sqlite_temp_dir(temp).map_err(|e| e.to_string())
}

/// Runs `open` with the portable Temp folder in the environment. WebView2 starts its processes
/// while a window opens and they keep the environment they started with. It is put back
/// afterwards, so a browser opened from a link does not inherit NewsRO's folder.
pub fn with_temp<T>(temp: Option<&Path>, open: impl FnOnce() -> T) -> T {
    let Some(temp) = temp else { return open() };
    let before = ["TEMP", "TMP"].map(|name| (name, std::env::var_os(name)));
    for (name, _) in &before {
        std::env::set_var(name, temp);
    }
    let result = open();
    for (name, value) in before {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    result
}

/// Whether Windows started NewsRO.exe from inside the zip: it unpacks only that file into the
/// account's Temp folder, which it empties later, with everything saved there.
fn runs_from_archive(base: &Path) -> bool {
    matches!((base.canonicalize(), std::env::temp_dir().canonicalize()), (Ok(base), Ok(temp)) if base.starts_with(&temp))
}

/// Checks what the portable app needs before any window exists, and says plainly what is missing.
/// Returns false when NewsRO cannot run.
pub fn ready() -> bool {
    if !PORTABLE {
        return true;
    }
    let base = base();
    if base.as_ref().is_ok_and(|b| runs_from_archive(b)) {
        tell("NewsRO a fost pornit direct din arhivă, dintr-un folder temporar pe care Windows îl golește.\n\nDezarhivează mai întâi tot folderul NewsRO într-un loc unde ai voie să salvezi fișiere (de exemplu Documente) și pornește NewsRO.exe de acolo.");
        return false;
    }
    if let Err(e) = base.and_then(|b| portable::prepare(&b).map_err(|e| format!("{}\n{e}", b.display()))) {
        tell(&format!("NewsRO nu poate scrie în folderul în care se află.\n\nMută tot folderul într-un loc unde ai voie să salvezi fișiere (de exemplu Documente) și pornește din nou NewsRO.exe.\n\n{e}"));
        return false;
    }
    if tauri::webview_version().is_err() {
        tell("Pe acest calculator lipsește Microsoft Edge WebView2 Runtime, componenta Windows cu care NewsRO își afișează fereastra.\n\nÎn mod normal vine cu Windows 11 și cu Microsoft 365. Cere departamentului IT să o instaleze.");
        return false;
    }
    true
}

fn stamp(format: &str) -> String {
    newsro_core::dates::to_local(now_ms()).format(format).to_string()
}

/// Writes a problem down in the portable folder.
fn note(text: &str) {
    if let Some(places) = PLACES.get().filter(|_| PORTABLE) {
        portable::note(&places.data, &stamp("%Y-%m-%d %H:%M:%S"), text);
    }
}

/// NewsRO cannot start: says why and ends, instead of a window that never appears.
pub fn give_up(reason: &str) -> ! {
    note(&format!("Pornire oprită: {reason}"));
    tell(&format!("NewsRO nu a putut porni.\n\n{reason}"));
    std::process::exit(1)
}

/// An unexpected error is written in the portable folder; one that ends the window is also shown.
pub fn watch_for_panics() {
    if !PORTABLE {
        return;
    }
    std::panic::set_hook(Box::new(|info| {
        note(&format!("Eroare neașteptată: {info}"));
        if std::thread::current().name() == Some("main") {
            tell("NewsRO s-a oprit din cauza unei erori neașteptate. Pornește-l din nou; articolele salvate sunt la locul lor.\n\nDetaliile sunt în data\\jurnal.txt.");
            std::process::exit(1);
        }
    }));
}

#[cfg(windows)]
fn tell(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(text), wide("NewsRO"));
    // SAFETY: both pointers are NUL-terminated UTF-16 buffers that outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONWARNING) };
}

#[cfg(not(windows))]
fn tell(text: &str) {
    eprintln!("{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portable_layout_never_leaves_its_folder() {
        let dir = PathBuf::from("stick").join("data");
        let p = inside(dir.clone());
        for path in [&p.data, &p.cache, &p.web, p.temp.as_ref().unwrap()] {
            assert!(path.starts_with(&dir), "{}", path.display());
        }
        assert_eq!(base().unwrap(), std::env::current_exe().unwrap().parent().unwrap());
    }

    #[test]
    fn the_portable_temp_is_used_only_while_a_window_opens() {
        let before = std::env::var_os("TEMP");
        let dir = PathBuf::from("data").join("temp");
        let seen = with_temp(Some(&dir), || (std::env::var_os("TEMP"), std::env::var_os("TMP")));
        assert_eq!(seen, (Some(dir.clone().into_os_string()), Some(dir.into_os_string())));
        assert_eq!(std::env::var_os("TEMP"), before);
    }

    #[test]
    fn a_copy_inside_the_temp_folder_is_refused() {
        let inside = std::env::temp_dir().join(format!("Temp1_NewsRO-Portabil-{}.zip", std::process::id())).join("NewsRO");
        std::fs::create_dir_all(&inside).unwrap();
        assert!(runs_from_archive(&inside));
        assert!(!runs_from_archive(Path::new("/")));
        std::fs::remove_dir_all(inside.parent().unwrap()).unwrap();
    }

    /// New code must ask `Places` for a folder instead of picking one of the account's.
    #[test]
    fn no_other_file_picks_its_own_folder() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for dir in [root.join("src"), root.join("../crates/newsro-core/src")] {
            for file in std::fs::read_dir(dir).unwrap().flatten().map(|f| f.path()) {
                let name = file.file_name().unwrap().to_string_lossy().into_owned();
                if name == "place.rs" || !name.ends_with(".rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&file).unwrap();
                let code = text.split("#[cfg(test)]").next().unwrap();
                for word in ["temp_dir()", "app_data_dir", "app_cache_dir", "app_local_data_dir", "app_log_dir", "LOCALAPPDATA\"", "\"APPDATA", "\"TEMP\"", "RegSetKeyValueW("] {
                    // The installed app's notifications, not compiled into the portable one.
                    let allowed = name == "alerts.rs" && word == "RegSetKeyValueW(";
                    assert!(allowed || !code.contains(word), "{name} uses {word}");
                }
                // A window without them would make WebView2 write in the account's folders.
                if code.contains("WebviewWindowBuilder::") {
                    assert!(code.contains(".data_directory(") && code.contains("with_temp("), "{name} opens a window outside the folder");
                }
            }
        }
    }
}
