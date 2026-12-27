//! All-time search ("Cercetare profundă"): the window starts it, steers it and hears of every
//! change as a `research` event. One search runs at a time; leaving the search view ends it, and
//! while the window is hidden it neither asks nor wakes.

use std::sync::Mutex;

use newsro_core::dates::now_ms;
use newsro_core::model::Source;
use newsro_core::period::{older_years, recent_years, Period};
use newsro_core::plan::Query;
use newsro_core::research::{self, Command, Snapshot};
use newsro_core::search::{MatchMode, Sort};
use newsro_core::subsites;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::commands::sources;
use crate::AppState;

/// The running search: its number, given by the window, and the way to steer it.
#[derive(Default)]
pub struct Research(Mutex<Option<(u64, UnboundedSender<Command>)>>);

impl Research {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<(u64, UnboundedSender<Command>)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, command: Command) {
        if let Some((_, running)) = &*self.slot() {
            let _ = running.send(command);
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QueryArg {
    text: String,
    mode: MatchMode,
    period: Period,
    sort: Sort,
    sources: Vec<String>,
    video_only: bool,
    /// Parts of the Știrile ProTV site; none means all of it.
    subsites: Vec<String>,
}

impl QueryArg {
    pub fn read(self) -> Query {
        let text: String = self.text.trim().chars().take(120).collect();
        Query {
            // Without words, everything published in the period is wanted.
            is_browsing: text.is_empty() && !self.period.is_all(),
            subsites: subsites::known(self.subsites),
            text,
            mode: self.mode,
            period: self.period,
            sort: self.sort,
            sources: sources(Some(self.sources)),
            video_only: self.video_only,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Update {
    token: u64,
    #[serde(flatten)]
    snapshot: Snapshot,
}

/// Replaces the running search. `deep`: what the person chose for "Cercetare profundă", if anything.
#[tauri::command]
pub fn research_start(app: AppHandle, state: State<'_, AppState>, token: u64, query: QueryArg, deep: Option<bool>) {
    let query = query.read();
    let mut slot = state.research.slot();
    if query.text.is_empty() && !query.is_browsing {
        *slot = None;
        return;
    }
    let (commands, inbox) = unbounded_channel();
    *slot = Some((token, commands));
    tauri::async_runtime::spawn(research::run(state.engine.clone(), query, deep, inbox, move |snapshot| {
        let _ = app.emit("research", Update { token, snapshot });
    }));
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Steer {
    Filter { sort: Sort, sources: Vec<String>, video_only: bool },
    Deep { is_on: bool },
    Stop,
    Retry { source: String },
    Older,
    Show { count: usize },
    Appeared { ids: Vec<String> },
}

/// Steers the search that carries `token`; a search already replaced ignores it.
#[tauri::command]
pub fn research_command(state: State<'_, AppState>, token: u64, command: Steer) {
    let command = match command {
        Steer::Filter { sort, sources: ids, video_only } => Command::Filter { sort, sources: sources(Some(ids)), video_only },
        Steer::Deep { is_on } => Command::Deep(is_on),
        Steer::Stop => Command::Stop,
        Steer::Retry { source } => match Source::from_id(&source) {
            Some(source) => Command::Retry(source),
            None => return,
        },
        Steer::Older => Command::Older,
        Steer::Show { count } => Command::Show(count),
        Steer::Appeared { ids } => Command::Appeared(ids),
    };
    if let Some((running, commands)) = &*state.research.slot() {
        if *running == token {
            let _ = commands.send(command);
        }
    }
}

/// The search view was left: nothing goes on in the background.
#[tauri::command]
pub fn research_end(state: State<'_, AppState>) {
    *state.research.slot() = None;
}

#[derive(Serialize)]
pub struct NamedPeriod {
    period: Period,
    label: String,
}

/// "mai 2022", "14.08.2023", "1.03.2021 - 15.03.2021"; None when it says no period.
#[tauri::command]
pub fn parse_period(text: String) -> Option<NamedPeriod> {
    Period::parse(&text, now_ms()).map(|period| NamedPeriod { label: period.label(), period })
}

#[derive(Serialize)]
pub struct Years {
    recent: Vec<i32>,
    older: Vec<i32>,
}

#[tauri::command]
pub fn period_years() -> Years {
    let now = now_ms();
    Years { recent: recent_years(now), older: older_years(now) }
}
