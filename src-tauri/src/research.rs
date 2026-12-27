//! All-time search ("Cercetare profundă"): the window starts it, steers it and hears of every
//! change as a `research` event. One search runs at a time; leaving the search view ends it. Behind
//! a hidden window it reads the archives it was asked for to their end, then nothing wakes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use newsro_core::dates::now_ms;
use newsro_core::model::Source;
use newsro_core::period::{older_years, recent_years, Period, PeriodQuery};
use newsro_core::plan::Query;
use newsro_core::research::{self, Command, Snapshot};
use newsro_core::search::{MatchMode, Sort};
use newsro_core::service::Engine;
use newsro_core::subsites;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::commands::sources;
use crate::AppState;

/// The running search.
struct Running {
    /// Its number, given by the window.
    token: u64,
    /// The way to steer it.
    commands: UnboundedSender<Command>,
    /// Archives are being read, or pages that decide what belongs in the result.
    is_reading: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Research(Mutex<Option<Running>>);

impl Research {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Running>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, command: Command) {
        if let Some(running) = &*self.slot() {
            let _ = running.commands.send(command);
        }
    }

    pub fn is_reading(&self) -> bool {
        self.slot().as_ref().is_some_and(|r| r.is_reading.load(Ordering::SeqCst))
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
        let subsites = subsites::known(self.subsites);
        Query {
            // Without words, everything the period or the parts of the site hold is wanted.
            is_browsing: text.is_empty() && (!self.period.is_all() || !subsites.is_empty()),
            subsites,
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
    let is_reading = Arc::new(AtomicBool::new(true));
    *slot = Some(Running { token, commands, is_reading: is_reading.clone() });
    tauri::async_runtime::spawn(research::run(state.engine.clone(), query, deep, inbox, move |snapshot| {
        let goes_on = snapshot.progress.is_some() || snapshot.checking > 0;
        let _ = app.emit("research", Update { token, snapshot });
        if is_reading.swap(goes_on, Ordering::SeqCst) && !goes_on {
            crate::reading_ended(&app);
        }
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
    if let Some(running) = &*state.research.slot() {
        if running.token == token {
            let _ = running.commands.send(command);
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
    /// As a heading: "Decembrie 2014".
    title: String,
}

impl NamedPeriod {
    fn new(period: Period) -> NamedPeriod {
        NamedPeriod { label: period.label(), title: period.title(), period }
    }
}

#[derive(Serialize)]
pub struct TypedDay {
    title: String,
    keywords: String,
}

/// What the text of the search field asks for.
#[derive(Serialize)]
pub struct TypedSearch {
    /// "5 dec 2023 buget": the archives of that day.
    day: Option<TypedDay>,
    /// "inundații mai 2012"
    period: Option<NamedPeriod>,
    /// The words searched for, without the period. Empty: everything published in it.
    words: String,
}

#[tauri::command]
pub fn read_search(query: String) -> TypedSearch {
    if let Some(typed) = PeriodQuery::parse(&query, now_ms()) {
        return TypedSearch { day: None, period: Some(NamedPeriod::new(typed.period)), words: typed.keywords };
    }
    let day = Engine::detect_date(&query).map(|q| TypedDay { title: q.day.title(), keywords: q.keywords });
    TypedSearch { day, period: None, words: query }
}

/// "mai 2022", "14.08.2023", "1.03.2021 - 15.03.2021"; None when it says no period.
#[tauri::command]
pub fn parse_period(text: String) -> Option<NamedPeriod> {
    Period::parse(&text, now_ms()).map(NamedPeriod::new)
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
