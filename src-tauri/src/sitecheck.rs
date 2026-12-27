//! "Deschide Agerpres": when an outlet asks for a check meant for a person, the person opens its
//! homepage in an ordinary window and passes the check there. NewsRO only reads the headlines of
//! the homepage they opened. No cookie is copied and the check is never answered by the app.

use newsro_core::model::Source;
use serde::Serialize;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::AppState;

pub const LABEL: &str = "site-check";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Imported {
    source: Source,
    count: usize,
}

/// The outlet's own homepage, not an article or the check's address.
fn is_homepage(url: &url::Url, source: Source) -> bool {
    let bare = |h: Option<&str>| h.map(|h| h.trim_start_matches("www.").to_lowercase());
    let home = url::Url::parse(source.home()).ok();
    bare(url.host_str()) == bare(home.as_ref().and_then(|h| h.host_str())) && url.path().len() <= 1
}

fn read_headlines(window: &WebviewWindow, source: Source) {
    let app = window.app_handle().clone();
    let _ = window.eval_with_callback("document.documentElement.outerHTML", move |json| {
        let Ok(html) = serde_json::from_str::<String>(&json) else { return };
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let Some(state) = app.try_state::<AppState>() else { return };
            let count = state.engine.import_homepage(source, &html);
            if count > 0 {
                let _ = app.emit_to("main", "site-imported", Imported { source, count });
            }
        });
    });
}

#[tauri::command]
pub async fn open_site_check(app: AppHandle, source: String) -> Result<(), String> {
    let source = Source::from_id(&source).ok_or("Sursă necunoscută.")?;
    if let Some(open) = app.get_webview_window(LABEL) {
        open.destroy().map_err(|e| e.to_string())?;
    }
    let url = url::Url::parse(source.home()).map_err(|e| e.to_string())?;
    // WebView2 shares one browser process per profile, so both windows need the same arguments.
    let args = app.config().app.windows.first().and_then(|w| w.additional_browser_args.clone()).unwrap_or_default();
    let mut builder = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(url))
        .title(format!("{}: treci verificarea dacă apare. Știrile se preiau când se încarcă pagina principală.", source.display_name()))
        .inner_size(1040.0, 780.0)
        .center()
        .additional_browser_args(&args)
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished && is_homepage(payload.url(), source) {
                read_headlines(&window, source);
            }
        });
    // Portable build: this second window shares the main window's profile inside its own folder, so
    // nothing is written to %LOCALAPPDATA% and both windows run in one WebView2 process.
    let places = crate::place::places(&app).map_err(|e| e.to_string())?;
    if crate::place::PORTABLE {
        builder = builder.data_directory(places.web);
    }
    crate::place::with_temp(places.temp.as_deref(), || builder.build())
        .map(|_| ())
        .map_err(|e| format!("Fereastra nu s-a putut deschide ({e})."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_outlets_homepage_is_read() {
        let is = |u: &str| is_homepage(&url::Url::parse(u).unwrap(), Source::Agerpres);
        assert!(is("https://agerpres.ro/") && is("https://www.agerpres.ro"));
        assert!(!is("https://agerpres.ro/politic/2026/12/24/x--1625382") && !is("https://challenges.cloudflare.com/"));
    }
}
