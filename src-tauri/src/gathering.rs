//! What NewsRO gathers little by little while its window is the one in front: the headlines of all
//! years, and, when the person asks for it, the names in Știrile ProTV's stories. Leaving the window
//! stops the reading at once; coming back goes on where it stopped.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use newsro_core::{names, titles};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tokio_util::sync::CancellationToken;

use crate::{is_reading, power, AppState};

/// The first screen comes first, and a quick look at the app starts nothing.
const SETTLED: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Titles,
    Names,
}

impl Kind {
    const ALL: [Kind; 2] = [Kind::Titles, Kind::Names];

    /// The setting, and what it is until the person changes it.
    fn setting(self) -> (&'static str, bool) {
        match self {
            Kind::Titles => ("titleArchive", true),
            Kind::Names => ("nameIndex", false),
        }
    }

    fn is_on(self, state: &AppState) -> bool {
        let (key, default) = self.setting();
        state.engine.store().setting(key).ok().flatten().map_or(default, |v| v == "1")
    }
}

#[derive(Default)]
pub struct Gathering {
    is_in_front: AtomicBool,
    /// Stops what is being read, by [`Kind`].
    running: Mutex<[Option<CancellationToken>; 2]>,
}

/// NewsRO's window came in front, or another one did.
pub fn set_in_front(app: &AppHandle, is_in_front: bool) {
    let Some(state) = app.try_state::<AppState>() else { return };
    if state.gathering.is_in_front.swap(is_in_front, Ordering::SeqCst) != is_in_front {
        Kind::ALL.into_iter().for_each(|kind| update(app, &state, kind));
    }
}

/// Starts or stops one of them, as the setting and the window say.
fn update(app: &AppHandle, state: &AppState, kind: Kind) {
    let is_wanted = state.gathering.is_in_front.load(Ordering::SeqCst) && kind.is_on(state);
    let mut running = state.gathering.running.lock().unwrap_or_else(|e| e.into_inner());
    let slot = &mut running[kind as usize];
    if is_wanted == slot.is_some() {
        return;
    }
    if let Some(stop) = slot.take() {
        stop.cancel();
        return;
    }
    let stop = CancellationToken::new();
    *slot = Some(stop.clone());
    let (app, engine) = (app.clone(), state.engine.clone());
    tauri::async_runtime::spawn(async move {
        let work = async {
            tokio::time::sleep(SETTLED).await;
            match kind {
                Kind::Titles => {
                    if let Some(titles) = engine.titles() {
                        titles.build(usize::MAX, &move |is_long| may_read(&app, is_long)).await;
                    }
                }
                Kind::Names => {
                    if let Some(names) = engine.names() {
                        names.build(&move || may_read(&app, true)).await;
                    }
                }
            }
        };
        stop.run_until_cancelled(work).await;
    });
}

/// Never while the person waits for an archive (both ask the same sites), nor with Battery Saver on;
/// what takes hours only on the charger.
fn may_read(app: &AppHandle, is_long: bool) -> bool {
    let power = power::status();
    let is_allowed = if is_long { power.allows_long_reading() } else { power.allows_background() };
    is_allowed && app.try_state::<AppState>().is_some_and(|state| !is_reading(&state))
}

// ---------- Settings ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gathered {
    titles_on: bool,
    titles: titles::Status,
    names_on: bool,
    names: names::Status,
}

#[tauri::command]
pub async fn gathered(state: State<'_, AppState>) -> Result<Gathered, String> {
    let (titles_on, names_on) = (Kind::Titles.is_on(&state), Kind::Names.is_on(&state));
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || Gathered {
        titles_on,
        titles: engine.titles().map(|t| t.status()).unwrap_or_default(),
        names_on,
        names: engine.names().map(|n| n.status()).unwrap_or_default(),
    })
    .await
    .map_err(|e| e.to_string())
}

fn switch(app: &AppHandle, state: &AppState, kind: Kind, is_on: bool) -> Result<(), String> {
    state.engine.store().set_setting(kind.setting().0, if is_on { "1" } else { "0" }).map_err(|e| e.to_string())?;
    update(app, state, kind);
    Ok(())
}

#[tauri::command]
pub async fn set_gathering(app: AppHandle, state: State<'_, AppState>, kind: Kind, is_on: bool) -> Result<Gathered, String> {
    switch(&app, &state, kind, is_on)?;
    gathered(state).await
}

/// Deletes what was gathered, and gathers no more.
#[tauri::command]
pub async fn delete_gathered(app: AppHandle, state: State<'_, AppState>, kind: Kind) -> Result<Gathered, String> {
    switch(&app, &state, kind, false)?;
    let engine = state.engine.clone();
    let work = move || match kind {
        Kind::Titles => engine.titles().into_iter().for_each(|t| t.delete()),
        Kind::Names => engine.names().into_iter().for_each(|n| n.delete()),
    };
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?;
    gathered(state).await
}
