//! NewsRO for Windows: a Tauri v2 shell (native WebView2) around `newsro-core`.
//!
//! The window shows a vanilla HTML/CSS/JS frontend. All networking, parsing, ranking, search,
//! storage, thumbnail downsampling and video resolution run in compiled Rust; the frontend only
//! renders. When the window is minimized the app cancels background work and drops its in-memory
//! caches; an archive the person asked for is read to its end, then WebView2 is asked to suspend,
//! so idle RAM and CPU drop to near zero.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alerts;
mod commands;
mod days;
mod dialogs;
mod editorial;
mod extras;
mod gathering;
mod online;
mod personal;
mod power;
mod protocols;
mod research;
mod sitecheck;
mod sync;
mod webview;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};
use std::sync::{Arc, Mutex};

use newsro_core::day_archive::Stopper;
use newsro_core::service::{Engine, EngineConfig, THUMBNAIL_FOLDER};
use newsro_core::maintenance::{CacheMaintenanceService, Trigger};
use newsro_core::research::Command;
use newsro_core::store::Store;
use tauri::{Emitter, Manager, WindowEvent};
use webview::Page;

pub struct AppState {
    pub engine: Arc<Engine>,
    pub maintenance: Arc<CacheMaintenanceService>,
    pub research: research::Research,
    pub days: days::Days,
    pub gathering: gathering::Gathering,
    pub online: online::Online,
    /// "Extinde indexul local" while it runs.
    pub extending: Mutex<Option<(u64, Stopper)>>,
    pub hydration_epoch: AtomicU64,
    /// A video is playing: the WebView2 cache must not be touched.
    pub video_active: AtomicBool,
    /// When fresh articles were last compared with the alert rules (ms).
    pub last_alert_check: AtomicI64,
    /// Wakes the background check when the alert settings change.
    pub alerts_changed: Arc<tokio::sync::Notify>,
    /// Told once by the window: a damaged database was set aside.
    pub startup_notice: Mutex<Option<String>>,
}

type Commands = Box<dyn Fn(tauri::ipc::Invoke) -> bool + Send + Sync>;

fn commands() -> Commands {
    Box::new(tauri::generate_handler![
        commands::get_feed,
        commands::get_latest,
        research::research_start,
        research::research_command,
        research::research_end,
        research::parse_period,
        research::read_search,
        research::period_years,
        commands::hydrate_visible,
        commands::check_edits,
        commands::prefetch_thumbnails,
        sitecheck::open_site_check,
        commands::find_in_article,
        editorial::clickbait_ids,
        editorial::compare_story,
        editorial::article_quotes,
        editorial::get_timeline,
        editorial::get_dossier,
        editorial::find_dossier,
        editorial::article_dossiers,
        commands::set_read,
        commands::soft_ids,
        commands::read_ids,
        days::get_briefing,
        commands::citation,
        commands::save_markdown,
        commands::export_collection,
        commands::storage_usage,
        commands::set_storage_settings,
        commands::clean_cache_now,
        commands::extend_index_start,
        commands::extend_index_cancel,
        commands::set_video_active,
        days::date_archive,
        days::day_stop,
        days::protv_parts,
        commands::get_article,
        commands::resolve_video,
        commands::library_list,
        commands::library_toggle_saved,
        commands::library_is_saved,
        commands::library_add_history,
        commands::library_clear,
        commands::get_setting,
        commands::set_setting,
        commands::power_status,
        commands::startup_notice,
        commands::app_info,
        commands::toggle_fullscreen,
        commands::open_external,
        commands::set_active,
        commands::network_returned,
        personal::list_sources,
        personal::add_source,
        personal::update_source,
        personal::remove_source,
        personal::import_opml,
        personal::export_opml,
        personal::list_folders,
        personal::folder_articles,
        personal::save_folder,
        personal::delete_folder,
        personal::mark_folder_read,
        personal::get_alert_settings,
        personal::set_alert_settings,
        personal::test_alert,
        gathering::gathered,
        gathering::set_gathering,
        gathering::delete_gathered,
        online::online_search,
        online::online_all_years,
        online::online_stop,
        online::follow_link,
        online::close_link,
        extras::export_review,
        extras::export_briefing,
        extras::pressroom_stats,
        extras::source_health,
        extras::find_archived,
        extras::read_archived,
        extras::open_link,
        extras::qr_code,
        extras::article_changes,
        extras::export_backup,
        extras::choose_backup,
        extras::import_backup,
        sync::sync_status,
        sync::sync_choose_folder,
        sync::sync_disconnect,
        sync::sync_now,
        sync::sync_set_automatic,
        sync::sync_reveal,
    ])
}

/// The database, or a sentence the person can act on. A damaged file is set aside, never deleted,
/// and what they made (saved stories, folders, sites, settings) is carried over.
fn open_store(path: &Path) -> Result<(Store, Option<String>), String> {
    let opened = Store::open_or_recover(path, newsro_core::dates::now_ms()).map_err(|e| {
        format!(
            "NewsRO nu poate deschide baza de date:\n{}\n\nMotiv: {e}\n\nVerifică dacă este loc liber pe disc și dacă alt program (antivirus, copie de siguranță) ține fișierul deschis, apoi pornește din nou NewsRO.",
            path.display()
        )
    })?;
    let notice = opened.damaged_copy.map(|copy| {
        format!("Baza de date era deteriorată. NewsRO a pornit cu una nouă și a păstrat ce a putut citi din știrile salvate, dosare, site-uri și setări. Fișierul vechi este în {}.", copy.display())
    });
    Ok((opened.store, notice))
}

/// NewsRO cannot start: says why in a plain Windows message, then leaves. Without it the window
/// would simply never appear.
fn give_up(reason: &str) -> ! {
    eprintln!("{reason}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (body, title) = (wide(reason), wide("NewsRO nu a putut porni"));
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
        unsafe { MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR | MB_SETFOREGROUND) };
    }
    std::process::exit(1)
}

fn main() {
    let commands = commands();
    tauri::Builder::default()
        // Launching NewsRO.exe again focuses the running window instead of a second WebView2.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            alerts::show_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol("thumb", protocols::thumb)
        .register_asynchronous_uri_scheme_protocol("media", protocols::media)
        .setup(|app| {
            let data = app.path().app_data_dir()?;
            let cache = app.path().app_cache_dir()?;
            if let Err(e) = std::fs::create_dir_all(&data) {
                give_up(&format!("NewsRO nu poate crea dosarul {}:\n{e}", data.display()));
            }
            let (store, startup_notice) = open_store(&data.join("newsro.sqlite")).unwrap_or_else(|reason| give_up(&reason));
            let store = Arc::new(store);
            let config = EngineConfig { browser_version: tauri::webview_version().ok(), ..Default::default() };
            let engine = Arc::new(Engine::new(store.clone(), Some(&cache), config));
            engine.reload_sources();
            let alert_settings = store.alert_settings();
            // WebView2 profile caches (HTTP, code, GPU shader): transient, trimmed by maintenance.
            let ebwebview = app.path().app_local_data_dir()?.join("EBWebView").join("Default");
            let web = ["Cache", "Code Cache", "GPUCache"].iter().map(|d| ebwebview.join(d)).collect();
            let maintenance = Arc::new(CacheMaintenanceService::new(store.clone(), Some(cache.join(THUMBNAIL_FOLDER)), web, Some(cache)));
            app.manage(extras::PendingBackup::default());
            app.manage(sync::Sync::default());
            app.manage(AppState {
                engine,
                maintenance,
                research: research::Research::default(),
                days: days::Days::default(),
                gathering: gathering::Gathering::default(),
                online: online::Online::default(),
                extending: Mutex::default(),
                hydration_epoch: AtomicU64::new(0),
                video_active: AtomicBool::new(false),
                last_alert_check: AtomicI64::new(0),
                alerts_changed: Arc::default(),
                startup_notice: Mutex::new(startup_notice),
            });
            // Launch + 5 s, low priority: never competes with the first feed load.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                run_maintenance(&handle, Trigger::Launch);
            });
            alerts::update_tray(app.handle(), &alert_settings)?;
            alerts::spawn_background_checks(app.handle().clone());
            sync::start(app.handle());
            power::watch_sleep(app.handle());
            if let Some(window) = app.get_webview_window("main") {
                webview::configure(&window);
                let _ = window.show();
                gathering::set_in_front(app.handle(), webview::is_in_front(&window));
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // An outlet opened in its own window has no part in the app's life cycle.
            if window.label() != "main" {
                return;
            }
            let app = window.app_handle();
            let Some(state) = app.try_state::<AppState>() else { return };
            match event {
                WindowEvent::Resized(_) => {
                    let minimized = window.is_minimized().unwrap_or(false);
                    set_active(app, &state, window.label(), !minimized);
                }
                WindowEvent::Focused(focused) => {
                    // Focus changes only pause the frontend's timers; suspension is for minimize.
                    // Regaining focus always guarantees a resumed renderer.
                    let _ = app.emit("app-focus", *focused);
                    gathering::set_in_front(app, *focused);
                    if *focused && !window.is_minimized().unwrap_or(false) {
                        set_active(app, &state, window.label(), true);
                    }
                }
                WindowEvent::CloseRequested { api, .. } => {
                    if state.engine.store().alert_settings().keeps_running() {
                        // The user asked for background alerts: stay near the clock instead.
                        api.prevent_close();
                        let _ = window.hide();
                        set_active(app, &state, window.label(), false);
                        alerts::explain_tray_once(app);
                    } else {
                        if let Some(site) = app.get_webview_window(sitecheck::LABEL) {
                            let _ = site.destroy();
                        }
                        online::close(app);
                        let _ = window.hide();
                        sync::flush_before_exit(app);
                        maintenance_before_exit(app);
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(move |invoke| {
            // Only NewsRO's own window may call the app: an outlet's page never can.
            if invoke.message.webview_ref().label() != "main" {
                invoke.resolver.reject("Nepermis.");
                return true;
            }
            commands(invoke)
        })
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| give_up(&format!("NewsRO nu a putut porni:\n{e}\n\nDacă lipsește Microsoft Edge WebView2, instalează-l de pe site-ul Microsoft și pornește din nou.")));
}

/// Minimized ⇄ restored: suspend or resume background work and the WebView2 renderer.
pub fn set_active(app: &tauri::AppHandle, state: &AppState, label: &str, active: bool) {
    let was_paused = state.engine.is_paused();
    if active == !was_paused {
        return;
    }
    if active {
        state.engine.resume();
    } else {
        state.engine.suspend();
    }
    state.research.send(Command::Hidden(!active));
    if !active {
        gathering::set_in_front(app, false);
        let _ = app.emit("app-active", false);
        sync::flush(app);
        run_maintenance(app, Trigger::Hide);
    }
    if let Some(w) = app.get_webview_window(label) {
        let page = if active { Page::OnScreen } else if is_reading(state) { Page::Hidden } else { Page::Asleep };
        webview::set_page(&w, page);
    }
    // Only a resumed renderer runs the event.
    if active {
        let _ = app.emit("app-active", true);
    }
}

/// An archive the person asked for is still being read.
fn is_reading(state: &AppState) -> bool {
    state.days.is_reading() || state.research.is_reading() || state.online.is_reading() || state.extending.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// A reading ended. Behind a hidden window the page sleeps from here on, a moment later, so that
/// it still takes the answer.
pub fn reading_ended(app: &tauri::AppHandle) {
    let is_over = |app: &tauri::AppHandle| app.try_state::<AppState>().is_some_and(|s| s.engine.is_paused() && !is_reading(&s));
    if !is_over(app) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if let (true, Some(window)) = (is_over(&app), app.get_webview_window("main")) {
            webview::set_page(&window, Page::Asleep);
        }
    });
}

/// The computer goes to sleep: requests would only fail, so archives stop where they are.
pub fn going_to_sleep(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    state.research.send(Command::Pause);
    state.days.interrupt();
    gathering::set_in_front(app, false);
}

/// Awake again: they go on from the same place, once the network has had a moment to return.
pub fn woke_up(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let Some(state) = app.try_state::<AppState>() else { return };
        state.engine.network_returned();
        // A page asleep behind a hidden window hears nothing: it stays awake while it reads.
        if let (true, Some(window)) = (state.engine.is_paused(), app.get_webview_window("main")) {
            webview::set_page(&window, Page::Hidden);
        }
        state.research.send(Command::Resume);
        if let Some(window) = app.get_webview_window("main") {
            gathering::set_in_front(&app, webview::is_in_front(&window));
        }
        let _ = app.emit("awake", ());
        reading_ended(&app);
    });
}

/// Policy-gated cleanup on a blocking thread (skipped on Battery Saver unless well over the cap).
pub fn run_maintenance(app: &tauri::AppHandle, trigger: Trigger) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let (m, video) = (state.maintenance.clone(), state.video_active.load(std::sync::atomic::Ordering::SeqCst));
    tauri::async_runtime::spawn_blocking(move || {
        m.run_if_due(trigger, power::status().battery_saver, video, newsro_core::dates::now_ms());
    });
}

/// Same, but waits: NewsRO is about to exit, so the pass must finish first.
pub fn maintenance_before_exit(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    state.maintenance.run_if_due(Trigger::Hide, power::status().battery_saver, false, newsro_core::dates::now_ms());
}
