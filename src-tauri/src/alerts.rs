//! Alerts on Windows: shows matching stories as native notifications, keeps checking from the
//! notification area (tray) when the user asked for it, and opens the story that was clicked.

use std::sync::atomic::Ordering;
use std::time::Duration;

use newsro_core::alerts::{AlertSettings, MAX_INDIVIDUAL};
use newsro_core::dates::{now_ms, to_local};
use newsro_core::model::Article;
use newsro_core::text::counted;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

use crate::maintenance_before_exit;
use crate::power;
use crate::AppState;

const TRAY_ID: &str = "alerts";
const TRAY_HINT_KEY: &str = "trayHintShown";
/// How long Battery Saver postpones a check that is due.
const SAVER_RETRY_MS: i64 = 5 * 60_000;

/// What a click on the notification opens.
#[derive(Clone)]
pub enum Target {
    Article(Box<Article>),
    View(&'static str),
}

/// Notifies about the fresh articles that match the rules, each one only once.
pub fn evaluate(app: &AppHandle, articles: &[Article]) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let store = state.engine.store();
    let settings = store.alert_settings();
    if !settings.is_enabled {
        return;
    }
    let now = now_ms();
    state.last_alert_check.store(now, Ordering::SeqCst);
    let hour = chrono::Timelike::hour(&to_local(now));
    let Ok(items) = store.claim_alerts(settings.candidates(articles, now, hour), now) else { return };
    if items.len() > MAX_INDIVIDUAL {
        let headlines: Vec<&str> = items.iter().take(3).map(|i| i.article.title.as_str()).collect();
        let _ = notify(app, &format!("{} pe subiectele tale", counted(items.len(), "știre nouă", "știri noi")), &headlines.join("\n"), Target::View("latest"));
        return;
    }
    for item in items {
        let source = item.article.source.display_name();
        let line = if item.reason.contains(source) { item.reason.clone() } else { format!("{source} · {}", item.reason) };
        let _ = notify(app, &item.article.title, &line, Target::Article(Box::new(item.article.clone())));
    }
}

/// Checks every 15–60 minutes while the user chose to; Battery Saver pauses it. With background
/// alerts off nothing wakes: the task sleeps until the settings change.
pub fn spawn_background_checks(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(changed) = app.try_state::<AppState>().map(|s| s.alerts_changed.clone()) else { return };
        loop {
            let Some(state) = app.try_state::<AppState>() else { return };
            let settings = state.engine.store().alert_settings();
            if !settings.keeps_running() {
                changed.notified().await;
                continue;
            }
            let due = state.last_alert_check.load(Ordering::SeqCst) + i64::from(settings.background_minutes) * 60_000;
            let mut left = due - now_ms();
            if left <= 0 {
                if power::status().allows_background() {
                    state.last_alert_check.store(now_ms(), Ordering::SeqCst);
                    let latest = state.engine.load_latest().await;
                    evaluate(&app, &latest.items);
                    continue;
                }
                left = SAVER_RETRY_MS;
            }
            let _ = tokio::time::timeout(Duration::from_millis(left.clamp(1_000, 3_600_000) as u64), changed.notified()).await;
        }
    });
}

/// The tray icon exists exactly while NewsRO keeps running with its window closed.
pub fn update_tray(app: &AppHandle, settings: &AlertSettings) -> tauri::Result<()> {
    let exists = app.tray_by_id(TRAY_ID).is_some();
    if exists == settings.keeps_running() {
        return Ok(());
    }
    if exists {
        app.remove_tray_by_id(TRAY_ID);
        return Ok(());
    }
    let open = MenuItem::with_id(app, "open", "Deschide NewsRO", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Închide NewsRO", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("NewsRO: alertele sunt pornite")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "quit" => {
                crate::sync::flush_before_exit(app);
                maintenance_before_exit(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// The window was closed but NewsRO stays near the clock: say so, the first time only.
pub fn explain_tray_once(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let store = state.engine.store();
    if store.setting(TRAY_HINT_KEY).ok().flatten().is_none() {
        let _ = store.set_setting(TRAY_HINT_KEY, "1");
        let _ = notify(app, "NewsRO rămâne lângă ceas", "Așa poate verifica alertele. Ca s-o închizi de tot: click dreapta pe iconiță, apoi „Închide NewsRO”.", Target::View("settings"));
    }
}

pub fn show_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    if let Some(state) = app.try_state::<AppState>() {
        crate::set_active(app, &state, window.label(), true);
    }
}

fn open(app: &AppHandle, target: &Target) {
    show_window(app);
    let _ = match target {
        Target::Article(article) => app.emit("open-article", article),
        Target::View(view) => app.emit("open-view", view),
    };
}

/// A native notification. The portable app shows it without the registry (see `balloon`).
#[cfg(windows)]
pub fn notify(app: &AppHandle, title: &str, body: &str, target: Target) -> Result<(), String> {
    #[cfg(feature = "portable")]
    {
        let handle = app.clone();
        crate::balloon::show(title, body, move || open(&handle, &target))
    }
    #[cfg(not(feature = "portable"))]
    {
        use tauri_winrt_notification::Toast;
        let id = app.config().identifier.clone();
        register_app_id(app, &id);
        let handle = app.clone();
        Toast::new(&id)
            .title(title)
            .text1(body)
            .on_activated(move |_| {
                open(&handle, &target);
                Ok(())
            })
            .show()
            .map_err(|e| format!("Windows nu a afișat notificarea ({e})."))
    }
}

#[cfg(not(windows))]
pub fn notify(app: &AppHandle, title: &str, body: &str, target: Target) -> Result<(), String> {
    let _ = (title, body);
    open(app, &target);
    Ok(())
}

#[cfg(all(windows, not(feature = "portable")))]
fn register_app_id(app: &AppHandle, id: &str) {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide(&format!("Software\\Classes\\AppUserModelId\\{id}"));
        let set = |name: &str, value: &str| {
            let (name, value) = (wide(name), wide(value));
            // SAFETY: every pointer is a NUL-terminated UTF-16 buffer that outlives the call.
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) };
        };
        set("DisplayName", "NewsRO");
        if let Ok(places) = crate::place::places(app) {
            let icon = places.data.join("notification.png");
            if std::fs::write(&icon, include_bytes!("../icons/128x128.png")).is_ok() {
                set("IconUri", &icon.display().to_string());
            }
        }
    });
}

/// Portable 1.1 registered a name for its notifications and removed it when closing. If Windows
/// was shut down first, the name is still there: remove it. Nothing is ever written.
pub fn forget_app_id(app: &AppHandle) {
    #[cfg(windows)]
    if crate::place::PORTABLE {
        use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
        let key: Vec<u16> = format!("Software\\Classes\\AppUserModelId\\{}", app.config().identifier).encode_utf16().chain([0]).collect();
        // SAFETY: the key is a NUL-terminated UTF-16 buffer that outlives the call.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
    }
    #[cfg(not(windows))]
    let _ = app;
}
