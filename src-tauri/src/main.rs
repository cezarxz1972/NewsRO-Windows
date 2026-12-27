//! NewsRO for Windows: a Tauri v2 shell (native WebView2) around `newsro-core`.
//!
//! The window shows a vanilla HTML/CSS/JS frontend. All networking, parsing, ranking, search,
//! storage, thumbnail downsampling and video resolution run in compiled Rust; the frontend only
//! renders. When the window is minimized the app cancels background work, drops its in-memory
//! caches and asks WebView2 to suspend, so idle RAM and CPU drop to near zero.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alerts;
#[cfg(feature = "portable")]
mod balloon;
mod commands;
mod dialogs;
mod editorial;
mod place;
mod extras;
mod personal;
mod power;
mod protocols;
mod research;
mod sitecheck;
mod sync;
mod webview;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};
use std::sync::{Arc, Mutex};

use newsro_core::briefing::DailyBriefing;
use newsro_core::service::{Engine, EngineConfig, THUMBNAIL_FOLDER};
use newsro_core::maintenance::{CacheMaintenanceService, Trigger};
use newsro_core::research::Command;
use tauri::{Emitter, Manager, WindowEvent};

use place::give_up;

pub struct AppState {
    pub engine: Arc<Engine>,
    pub maintenance: Arc<CacheMaintenanceService>,
    pub research: research::Research,
    pub extend_cancel: Arc<AtomicBool>,
    pub hydration_epoch: AtomicU64,
    /// A video is playing: the WebView2 cache must not be touched.
    pub video_active: AtomicBool,
    /// When fresh articles were last compared with the alert rules (ms).
    pub last_alert_check: AtomicI64,
    /// Wakes the background check when the alert settings change.
    pub alerts_changed: Arc<tokio::sync::Notify>,
    /// The Briefing on screen, for its export, and the turn it was asked in.
    pub briefing: Mutex<Option<(u64, DailyBriefing)>>,
    pub briefing_turn: AtomicU64,
    /// Told once by the window: a damaged database was set aside.
    pub startup_notice: Mutex<Option<String>>,
}

type Commands = Box<dyn Fn(tauri::ipc::Invoke) -> bool + Send + Sync>;

fn commands() -> Commands {
    Box::new(tauri::generate_handler![
        dialogs::files_list,
        dialogs::files_choose,
        dialogs::files_new_folder,
        dialogs::files_cancel,
        commands::get_feed,
        commands::get_latest,
        commands::detect_date,
        research::research_start,
        research::research_command,
        research::research_end,
        research::parse_period,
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
        commands::get_briefing,
        commands::citation,
        commands::save_markdown,
        commands::export_collection,
        commands::storage_usage,
        commands::set_storage_settings,
        commands::clean_cache_now,
        commands::extend_index_start,
        commands::extend_index_cancel,
        commands::set_video_active,
        commands::date_archive,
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
        extras::export_review,
        extras::export_briefing,
        extras::pressroom_stats,
        extras::source_health,
        extras::find_archived,
        extras::read_archived,
        extras::open_link,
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

fn main() {
    place::watch_for_panics();
    if !place::ready() {
        return;
    }
    let mut context = tauri::generate_context!();
    if place::PORTABLE {
        // Its own identity, so it can run next to an installed NewsRO.
        context.config_mut().identifier = "ro.newsro.portable".into();
        // The portable app is meant for managed computers: SmartScreen stays on there.
        for window in &mut context.config_mut().app.windows {
            if let Some(args) = &mut window.additional_browser_args {
                *args = args.replace("msSmartScreenProtection,", "");
            }
        }
    }
    let commands = commands();
    tauri::Builder::default()
        // Launching NewsRO.exe again focuses the running window instead of a second WebView2.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            alerts::show_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .register_asynchronous_uri_scheme_protocol("thumb", protocols::thumb)
        .register_asynchronous_uri_scheme_protocol("media", protocols::media)
        .setup(|app| {
            if let Err(e) = start(app) {
                give_up(&e.to_string());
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
        .run(context)
        .unwrap_or_else(|e| give_up(&format!("{e}\n\nDacă lipsește Microsoft Edge WebView2, instalează-l de pe site-ul Microsoft și pornește din nou.")));
}

/// Opens the database, starts the services and shows the window.
fn start(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let places = place::places(app.handle())?;
    let (data, cache) = (places.data.clone(), places.cache.clone());
    std::fs::create_dir_all(&data)?;
    place::prepare_temp(&places)?;
    alerts::forget_app_id(app.handle());
    let (store, startup_notice) = place::open_store(&places)?;
    let store = Arc::new(store);
    let engine = Arc::new(Engine::new(store.clone(), Some(&cache), EngineConfig::default()));
    engine.reload_sources();
    let alert_settings = store.alert_settings();
    // WebView2 profile caches (HTTP, code, GPU shader): transient, trimmed by maintenance.
    let ebwebview = places.web.join("EBWebView").join("Default");
    let web = ["Cache", "Code Cache", "GPUCache"].iter().map(|d| ebwebview.join(d)).collect();
    let maintenance = Arc::new(CacheMaintenanceService::new(store.clone(), Some(cache.join(THUMBNAIL_FOLDER)), web, Some(cache)));
    app.manage(extras::PendingBackup::default());
    app.manage(dialogs::Files::default());
    app.manage(sync::Sync::default());
    app.manage(AppState {
        engine,
        maintenance,
        research: research::Research::default(),
        extend_cancel: Arc::new(AtomicBool::new(false)),
        hydration_epoch: AtomicU64::new(0),
        video_active: AtomicBool::new(false),
        last_alert_check: AtomicI64::new(0),
        alerts_changed: Arc::default(),
        briefing: Mutex::default(),
        briefing_turn: AtomicU64::default(),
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
    let mut window = tauri::WebviewWindowBuilder::from_config(app.handle(), &app.config().app.windows[0])?;
    if place::PORTABLE {
        window = window.data_directory(places.web.clone());
    }
    let window = place::with_temp(places.temp.as_deref(), || window.build())?;
    webview::configure(&window);
    let _ = window.show();
    Ok(())
}

/// Minimized ⇄ restored: suspend or resume background work and the WebView2 renderer.
pub fn set_active(app: &tauri::AppHandle, state: &AppState, label: &str, active: bool) {
    let was_paused = state.engine.is_paused();
    if active == !was_paused {
        return;
    }
    if active {
        state.engine.resume();
        state.research.send(Command::Resume);
    } else {
        state.engine.suspend();
        state.research.send(Command::Pause);
    }
    if !active {
        let _ = app.emit("app-active", false);
        sync::flush(app);
        run_maintenance(app, Trigger::Hide);
    }
    if let Some(w) = app.get_webview_window(label) {
        webview::set_suspended(&w, !active);
    }
    // Only a resumed renderer runs the event.
    if active {
        let _ = app.emit("app-active", true);
    }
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
