//! Days of the archives: "Ediție pe dată", Briefing and a day typed in the search field. The window
//! numbers every reading. What was found so far arrives as `day` events carrying that number, the
//! command itself answers with the end result, and "Oprește" or a newer question ends the reading
//! early. It goes on behind a hidden window; only a computer going to sleep interrupts it, and the
//! page asks for the rest afterwards.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use newsro_core::briefing::{BriefingPeriod, BriefingScope, DailyBriefing};
use newsro_core::dates::{now_ms, CalendarDay};
use newsro_core::day_archive::{Stop, Stopper};
use newsro_core::edition::{Again, DateArchiveResult};
use newsro_core::service::Engine;
use newsro_core::subsites::{self, ProTvSubsite};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::commands::sources;
use crate::AppState;

type CmdResult<T> = Result<T, String>;

struct Reading {
    stopper: Stopper,
    is_interrupted: Arc<AtomicBool>,
}

#[derive(Default)]
struct Running {
    readings: HashMap<u64, Reading>,
    /// Asked to stop before they were heard of.
    stopped: Vec<u64>,
}

/// The days being read, and the Briefing on screen for its export.
#[derive(Default)]
pub struct Days {
    running: Mutex<Running>,
    briefing: Mutex<Option<(u64, DailyBriefing)>>,
}

/// A reading in progress; it is forgotten when this is dropped.
struct Turn<'a> {
    days: &'a Days,
    token: u64,
    stop: Stop,
    is_interrupted: Arc<AtomicBool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Days {
    fn begin(&self, token: u64) -> Turn<'_> {
        let (stopper, stop) = Stopper::new();
        let is_interrupted = Arc::new(AtomicBool::new(false));
        let mut running = lock(&self.running);
        if running.stopped.contains(&token) {
            stopper.stop();
        }
        running.readings.insert(token, Reading { stopper, is_interrupted: is_interrupted.clone() });
        Turn { days: self, token, stop, is_interrupted }
    }

    fn stop(&self, token: u64) {
        let mut running = lock(&self.running);
        if let Some(reading) = running.readings.get(&token) {
            reading.stopper.stop();
            return;
        }
        let extra = running.stopped.len().saturating_sub(15);
        running.stopped.drain(..extra);
        running.stopped.push(token);
    }

    pub fn is_reading(&self) -> bool {
        !lock(&self.running).readings.is_empty()
    }

    /// The computer goes to sleep. The page asks for the rest once it is awake.
    pub fn interrupt(&self) {
        for reading in lock(&self.running).readings.values() {
            reading.is_interrupted.store(true, Ordering::SeqCst);
            reading.stopper.stop();
        }
    }

    /// A slow old day never takes the place of the one asked for after it.
    fn show(&self, token: u64, briefing: &DailyBriefing) {
        let mut shown = lock(&self.briefing);
        if shown.as_ref().is_none_or(|(at, _)| *at <= token) {
            *shown = Some((token, briefing.clone()));
        }
    }

    pub fn shown_briefing(&self) -> Option<DailyBriefing> {
        lock(&self.briefing).as_ref().map(|(_, b)| b.clone())
    }
}

impl Turn<'_> {
    /// Returns whether it was interrupted.
    fn end(self, app: &AppHandle) -> bool {
        let is_interrupted = self.is_interrupted.load(Ordering::SeqCst);
        drop(self);
        crate::reading_ended(app);
        is_interrupted
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.days.running).readings.remove(&self.token);
    }
}

/// `is_interrupted`: the reading ended because the computer went to sleep.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found<T> {
    #[serde(flatten)]
    data: T,
    is_interrupted: bool,
}

#[derive(Clone, Serialize)]
struct Progress<T> {
    token: u64,
    data: Found<T>,
}

fn tell<T: Clone + Serialize>(app: &AppHandle, token: u64, data: T) {
    let _ = app.emit("day", Progress { token, data: Found { data, is_interrupted: false } });
}

#[tauri::command]
pub async fn date_archive(app: AppHandle, state: State<'_, AppState>, token: u64, query: String, sources: Option<Vec<String>>, again: Option<AskedAgain>) -> CmdResult<Found<DateArchiveResult>> {
    let query = Engine::detect_date(&query).ok_or("Data nu a fost recunoscută.")?;
    let turn = state.days.begin(token);
    let data = state.engine.date_archive(&query, &self::sources(sources), &again.unwrap_or_default().into(), &turn.stop, |found| tell(&app, token, found)).await;
    Ok(Found { data, is_interrupted: turn.end(&app) })
}

/// `fresh`: outlets asked again even though the day is known ("Reîncearcă"). `stopped`: those that
/// "Oprește" ended, left as they are.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct AskedAgain {
    fresh: Vec<String>,
    stopped: Vec<String>,
}

impl From<AskedAgain> for Again {
    fn from(again: AskedAgain) -> Again {
        Again { fresh: sources(Some(again.fresh)), stopped: sources(Some(again.stopped)) }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingView {
    pub briefing: DailyBriefing,
    pub markdown: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingQuestion {
    day: Option<String>,
    period: Option<BriefingPeriod>,
    #[serde(default)]
    sources: Vec<String>,
    /// Parts of the Știrile ProTV site, while that outlet is chosen.
    #[serde(default)]
    subsites: Vec<String>,
    #[serde(default)]
    again: AskedAgain,
}

#[tauri::command]
pub async fn get_briefing(app: AppHandle, state: State<'_, AppState>, token: u64, question: BriefingQuestion) -> CmdResult<Found<BriefingView>> {
    let BriefingQuestion { day, period, sources, subsites, again } = question;
    let day = match day {
        Some(text) => Engine::detect_date(&text).map(|q| q.day).ok_or("Data nu a fost recunoscută.")?,
        None => CalendarDay::containing(now_ms()),
    };
    let period = period.unwrap_or_else(|| BriefingPeriod::current(now_ms()));
    let scope = BriefingScope::new(self::sources(Some(sources)), subsites::known(subsites));
    let turn = state.days.begin(token);
    let view = |briefing: DailyBriefing| {
        state.days.show(token, &briefing);
        BriefingView { markdown: briefing.markdown(), briefing }
    };
    let data = state.engine.briefing(day, period, &scope, &again.into(), &turn.stop, |b| tell(&app, token, view(b))).await;
    Ok(Found { data: view(data), is_interrupted: turn.end(&app) })
}

/// "Oprește", or the page asks for something else: what was found so far is the answer.
#[tauri::command]
pub fn day_stop(state: State<'_, AppState>, token: u64) {
    state.days.stop(token);
}

/// One part of the Știrile ProTV site, for the filter and the tag on its stories.
#[derive(Serialize)]
pub struct Part {
    #[serde(flatten)]
    part: &'static ProTvSubsite,
    /// The heading it stands under ("Emisiuni").
    group: &'static str,
    /// Parts it is filed under.
    within: Vec<&'static str>,
}

#[tauri::command]
pub fn protv_parts() -> Vec<Part> {
    subsites::ALL.iter().map(|part| Part { part, group: part.category.title(), within: subsites::enclosing(part.id) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_stops_by_its_number_also_when_the_stop_comes_first() {
        let days = Days::default();
        let (first, second) = (days.begin(1), days.begin(2));
        days.stop(1);
        assert!(first.stop.is_asked() && !second.stop.is_asked());
        assert!(!first.is_interrupted.load(Ordering::SeqCst));
        days.stop(3);
        assert!(days.begin(3).stop.is_asked());
        days.interrupt();
        assert!(second.stop.is_asked() && second.is_interrupted.load(Ordering::SeqCst));
        drop((first, second));
        assert!(!days.is_reading());
    }

    #[test]
    fn the_parts_of_the_site_reach_the_window() {
        let parts = serde_json::to_value(protv_parts()).unwrap();
        let find = |id: &str| parts.as_array().unwrap().iter().find(|p| p["id"] == id).unwrap().clone();
        assert_eq!(find("inspectorul-pro")["group"], "Emisiuni");
        assert_eq!(find("inspectorul-pro")["displayName"], "Inspectorul PRO");
        assert!(find("horoscop")["within"].as_array().unwrap().iter().any(|p| p == "show-buzz"));
    }
}
