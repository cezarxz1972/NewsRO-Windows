//! "Căutare online": the page numbers its searches; a newer one, "Oprește" or leaving the page ends
//! the one before. What this computer already has arrives first, as an `online-local` event, and
//! "Caută în toți anii" reports every step as an `online-years` event.
//!
//! Google News' links lead to the outlet's page only inside a browser. [`follow_link`] follows one in
//! a window that stays hidden for as long as nothing is asked of the person.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use newsro_core::dates::now_ms;
use newsro_core::model::{Article, Source};
use newsro_core::online::{self, AllYears, Known, Request, Story};
use serde::Serialize;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::AppState;

pub const LABEL: &str = "online-link";
/// Usually the outlet's page is there within a second or two; after this the person sees what the
/// page in between shows.
const HIDDEN_FOR: Duration = Duration::from_secs(6);

/// The search whose answer is on the page.
struct Shown {
    token: u64,
    request: Request,
    /// The stories on the page.
    known: Known,
    /// Stops "Caută în toți anii"; None when it is not running.
    years: Option<CancellationToken>,
}

#[derive(Default)]
struct Searches {
    /// Stops the search being asked.
    asking: Option<CancellationToken>,
    shown: Option<Shown>,
}

impl Searches {
    fn stop(&mut self) {
        let years = self.shown.as_mut().and_then(|s| s.years.take());
        self.asking.take().into_iter().chain(years).for_each(|stop| stop.cancel());
    }

    fn shown(&mut self, token: u64) -> Option<&mut Shown> {
        self.shown.as_mut().filter(|s| s.token == token)
    }
}

#[derive(Default)]
pub struct Online(Mutex<Searches>);

impl Online {
    fn searches(&self) -> MutexGuard<'_, Searches> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// "Caută în toți anii" is running.
    pub fn is_reading(&self) -> bool {
        self.searches().shown.as_ref().is_some_and(|s| s.years.is_some())
    }
}

#[derive(Clone, Serialize)]
struct Local {
    token: u64,
    articles: Vec<Article>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    stories: Vec<Story>,
    failure: Option<&'static str>,
    /// The same search as a page for the browser.
    browser_url: String,
}

/// None when another search took its place. `is_explicit`: Enter, another outlet or "Reîncearcă",
/// not just typing.
#[tauri::command]
pub async fn online_search(app: AppHandle, state: State<'_, AppState>, token: u64, text: String, source: Option<String>, is_explicit: bool) -> Result<Option<Answer>, String> {
    let source = source.as_deref().and_then(Source::from_id);
    let text: String = text.chars().take(120).collect();
    let Some(request) = Request::new(&text, source) else { return Ok(None) };
    let stop = CancellationToken::new();
    {
        let mut searches = state.online.searches();
        searches.stop();
        searches.asking = Some(stop.clone());
    }
    let engine = state.engine.clone();
    let local = async {
        let (engine, query) = (engine.clone(), request.query().to_string());
        let articles = tauri::async_runtime::spawn_blocking(move || engine.online_local(&query, source)).await.unwrap_or_default();
        let known = Known::new(&articles);
        if !stop.is_cancelled() {
            let _ = app.emit("online-local", Local { token, articles });
        }
        known
    };
    let search = async { tokio::join!(local, engine.online().search(&request, is_explicit, now_ms())) };
    let Some((mut known, answer)) = stop.run_until_cancelled(search).await else { return Ok(None) };
    let failure = answer.as_ref().err().map(|f| f.message());
    let stories = known.sift(answer.unwrap_or_default());
    let browser_url = request.browser_url();
    let mut searches = state.online.searches();
    if stop.is_cancelled() {
        return Ok(None);
    }
    searches.asking = None;
    searches.shown = Some(Shown { token, request, known, years: None });
    Ok(Some(Answer { stories, failure, browser_url }))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    token: u64,
    #[serde(flatten)]
    progress: AllYears,
    /// Only what is new.
    stories: Vec<Story>,
}

/// The same search, year by year, and in the text of the stories.
#[tauri::command]
pub async fn online_all_years(app: AppHandle, state: State<'_, AppState>, token: u64) -> Result<(), String> {
    let started = state.online.searches().shown(token).filter(|s| s.years.is_none()).map(|shown| {
        let stop = CancellationToken::new();
        shown.years = Some(stop.clone());
        (shown.request.clone(), shown.known.clone(), stop)
    });
    let Some((request, known, stop)) = started else { return Ok(()) };
    let engine = state.engine.clone();
    let tell = |progress, stories| {
        let _ = app.emit("online-years", Step { token, progress, stories });
    };
    stop.run_until_cancelled(engine.online().all_years(&request, known, now_ms(), &tell)).await;
    if !stop.is_cancelled() {
        if let Some(shown) = state.online.searches().shown(token) {
            shown.years = None;
        }
    }
    crate::reading_ended(&app);
    Ok(())
}

/// "Oprește", or another text: what is being asked is not wanted any more.
#[tauri::command]
pub fn online_stop(state: State<'_, AppState>) {
    state.online.searches().stop();
}

// ---------- Google News' links ----------

fn is_google(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("news.google.com")
}

pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.destroy();
    }
}

/// "Renunță": the link is not followed any further.
#[tauri::command]
pub fn close_link(app: AppHandle) {
    close(&app);
}

/// The outlet's page behind a result, or None when the person closed the window that led there. The
/// page itself is never loaded here: its address is all the Reader needs.
#[tauri::command]
pub async fn follow_link(app: AppHandle, url: String) -> Result<Option<String>, String> {
    let link = Url::parse(&url).map_err(|_| "Adresă nepermisă.")?;
    if online::is_publisher(&link) {
        return Ok(Some(link.into()));
    }
    if !is_google(&link) {
        return Err("Adresă nepermisă.".into());
    }
    close(&app);
    let (found, mut page) = oneshot::channel::<String>();
    let found = Arc::new(Mutex::new(Some(found)));
    let take = |slot: &Mutex<Option<oneshot::Sender<String>>>| slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    let on_page = found.clone();
    // WebView2 shares one browser process per profile, so every window needs the same arguments.
    let args = app.config().app.windows.first().and_then(|w| w.additional_browser_args.clone()).unwrap_or_default();
    let mut builder = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(link))
        .title("Dacă Google cere acordul, alege o opțiune. Articolul se deschide apoi singur.")
        .inner_size(820.0, 640.0)
        .center()
        .visible(false)
        .additional_browser_args(&args)
        .on_navigation(move |url| {
            if !online::is_publisher(url) {
                return true;
            }
            if let Some(found) = take(&on_page) {
                let _ = found.send(url.to_string());
            }
            false
        })
        .on_page_load(|window, payload| {
            let asks = payload.url().host_str().is_some_and(|h| h.starts_with("consent."));
            if asks && payload.event() == PageLoadEvent::Finished {
                let _ = window.show();
                let _ = window.set_focus();
            }
        });
    // Portable build: this window shares the main window's profile inside its own folder too.
    let places = crate::place::places(&app).map_err(|e| e.to_string())?;
    if crate::place::PORTABLE {
        builder = builder.data_directory(places.web);
    }
    let window = crate::place::with_temp(places.temp.as_deref(), || builder.build()).map_err(|e| format!("Fereastra nu s-a putut deschide ({e})."))?;
    window.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            drop(take(&found));
        }
    });
    let answer = match tokio::time::timeout(HIDDEN_FOR, &mut page).await {
        Ok(answer) => answer,
        Err(_) => {
            let _ = window.show();
            let _ = window.set_focus();
            page.await
        }
    };
    let _ = window.destroy();
    Ok(answer.ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_of_google_news_are_followed() {
        let is = |u: &str| is_google(&Url::parse(u).unwrap());
        assert!(is("https://news.google.com/rss/articles/CBMi1?oc=5"));
        assert!(!is("https://consent.google.com/m") && !is("http://news.google.com/x") && !is("file:///c:/x"));
    }
}
