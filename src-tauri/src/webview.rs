//! WebView2 tuning: Mica on Windows 11, no browser accelerator keys (Ctrl+R / F5 are handled by
//! the app as a force-refresh), and renderer suspension with a low memory target while minimized.

use tauri::WebviewWindow;

/// When NewsRO last restarted because WebView2 itself had stopped (ms), so it never does it in a loop.
#[cfg(windows)]
const RESTARTED_KEY: &str = "webviewRestartedAt";

/// How often a page that keeps failing may be brought back.
#[derive(Default)]
struct Recoveries(Vec<i64>);

impl Recoveries {
    const MOST: usize = 3;
    const WINDOW_MS: i64 = 5 * 60_000;

    fn allow(&mut self, now: i64) -> bool {
        self.0.retain(|at| (0..Self::WINDOW_MS).contains(&(now - at)));
        let allowed = self.0.len() < Self::MOST;
        if allowed {
            self.0.push(now);
        }
        allowed
    }
}

/// True when the window got the Windows 11 Mica backdrop (the frontend then lets it show through).
pub fn mica_applied(window: &WebviewWindow) -> bool {
    #[cfg(windows)]
    {
        use tauri::window::{Effect, EffectsBuilder};
        if crate::power::windows_build() >= 22000 {
            return window.set_effects(EffectsBuilder::new().effect(Effect::Mica).build()).is_ok();
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        false
    }
}

/// The window the person works in. Tauri's own answer is false while the page has the keyboard,
/// which it always has: it asks about the frame around it.
pub fn is_in_front(window: &WebviewWindow) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        window.hwnd().is_ok_and(|frame| frame.0 == unsafe { GetForegroundWindow() })
    }
    #[cfg(not(windows))]
    window.is_focused().unwrap_or(false)
}

pub fn configure(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(|webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::*;
            use windows_core::Interface;
            let Ok(core) = webview.controller().CoreWebView2() else { return };
            if let Ok(settings) = core.Settings() {
                let _ = settings.SetIsStatusBarEnabled(false);
                let _ = settings.SetAreDevToolsEnabled(cfg!(debug_assertions));
                if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
                    // F5 / Ctrl+R would reload the whole UI; the app turns them into a force-refresh.
                    let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
                }
                if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                }
            }
        });
        recover_after_failure(window);
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// WebView2 runs the page in processes of its own, and one of them can stop (a driver, too little
/// memory, an update). Without this the window stays white until the person closes it.
#[cfg(windows)]
fn recover_after_failure(window: &WebviewWindow) {
    use tauri::Manager;
    let app = window.app_handle().clone();
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;
        use webview2_com::ProcessFailedEventHandler;
        let Ok(core) = webview.controller().CoreWebView2() else { return };
        let mut recoveries = Recoveries::default();
        let handler = ProcessFailedEventHandler::create(Box::new(move |core, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            args.ProcessFailedKind(&mut kind)?;
            match kind {
                // Only the page is gone: a new one takes its place.
                COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                    if recoveries.allow(newsro_core::dates::now_ms()) {
                        if let Some(core) = core {
                            core.Reload()?;
                        }
                    }
                }
                // The whole browser is gone, and with it this window's controller.
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => restart_once(&app),
                // WebView2 replaces its helpers (GPU, network, a video's frame) by itself.
                _ => {}
            }
            Ok(())
        }));
        let mut token = 0;
        let _ = core.add_ProcessFailed(&handler, &mut token);
    });
}

/// Starts NewsRO again, unless it has just done so: then it says what is wrong instead.
#[cfg(windows)]
fn restart_once(app: &tauri::AppHandle) {
    use tauri::Manager;
    let now = newsro_core::dates::now_ms();
    let Some(state) = app.try_state::<crate::AppState>() else { return };
    let store = state.engine.store();
    let last = store.setting(RESTARTED_KEY).ok().flatten().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if (0..Recoveries::WINDOW_MS).contains(&(now - last)) {
        crate::give_up("Microsoft Edge WebView2 s-a oprit de două ori la rând.\n\nRepornește calculatorul. Dacă se repetă, repară WebView2 din Setări Windows > Aplicații > Microsoft Edge WebView2 Runtime > Modificare.");
    }
    let _ = store.set_setting(RESTARTED_KEY, &now.to_string());
    app.request_restart();
}

/// What the page is allowed to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    OnScreen,
    /// Nothing is drawn and memory is trimmed, but scripts run: an archive the person asked for is
    /// still being read, and the page takes what it finds.
    Hidden,
    /// `TrySuspend`: timers, scripts and animations stop too.
    Asleep,
}

pub fn set_page(window: &WebviewWindow, page: Page) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(move |webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::*;
            use webview2_com::TrySuspendCompletedHandler;
            use windows_core::Interface;
            let controller = webview.controller();
            let Ok(core) = controller.CoreWebView2() else { return };
            if page != Page::Asleep {
                if let Ok(c3) = core.cast::<ICoreWebView2_3>() {
                    let _ = c3.Resume();
                }
            }
            if page == Page::OnScreen {
                if let Ok(c19) = core.cast::<ICoreWebView2_19>() {
                    let _ = c19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
                }
                let _ = controller.SetIsVisible(true);
                return;
            }
            let _ = controller.SetIsVisible(false);
            if let Ok(c19) = core.cast::<ICoreWebView2_19>() {
                let _ = c19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            }
            if page == Page::Asleep {
                if let Ok(c3) = core.cast::<ICoreWebView2_3>() {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = c3.TrySuspend(&handler);
                }
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (window, page);
}

#[cfg(test)]
mod tests {
    use super::Recoveries;

    #[test]
    fn a_page_that_keeps_failing_is_not_reloaded_forever() {
        let mut recoveries = Recoveries::default();
        assert!((0..3).all(|i| recoveries.allow(i * 1_000)));
        assert!(!recoveries.allow(4_000));
        assert!(recoveries.allow(Recoveries::WINDOW_MS + 500), "an old failure no longer counts");
    }
}
