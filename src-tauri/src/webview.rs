//! WebView2 tuning: Mica on Windows 11, no browser accelerator keys (Ctrl+R / F5 are handled by
//! the app as a force-refresh), and renderer suspension with a low memory target while minimized.

use tauri::WebviewWindow;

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
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Minimized: hide the WebView2 controller, lower its memory target and `TrySuspend` the
/// renderer (timers, scripts and animations stop; memory is trimmed). Restored: undo it.
pub fn set_suspended(window: &WebviewWindow, suspended: bool) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(move |webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::*;
            use webview2_com::TrySuspendCompletedHandler;
            use windows_core::Interface;
            let controller = webview.controller();
            let Ok(core) = controller.CoreWebView2() else { return };
            if suspended {
                let _ = controller.SetIsVisible(false);
                if let Ok(c19) = core.cast::<ICoreWebView2_19>() {
                    let _ = c19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
                }
                if let Ok(c3) = core.cast::<ICoreWebView2_3>() {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = c3.TrySuspend(&handler);
                }
            } else {
                if let Ok(c3) = core.cast::<ICoreWebView2_3>() {
                    let _ = c3.Resume();
                }
                if let Ok(c19) = core.cast::<ICoreWebView2_19>() {
                    let _ = c19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
                }
                let _ = controller.SetIsVisible(true);
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (window, suspended);
}
