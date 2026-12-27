//! Sync through one file, `NewsRO-Sync.json`, in a folder the person chose (OneDrive, Dropbox,
//! iCloud Drive, a network share). The file and its rules are the Mac app's (`SyncPayload.swift`):
//! last writer wins, a deletion is a record too, and merging gives the same result on every
//! computer, in any order. Nothing polls or watches the folder; a run happens only when called.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::store::{Store, StoreError};
use crate::text::counted;

pub const FILE_NAME: &str = "NewsRO-Sync.json";
/// Raised when an older NewsRO could no longer read the file without losing something.
const FORMAT_VERSION: i64 = 1;
pub(crate) const TOMBSTONE_LIFETIME_MS: i64 = 90 * 24 * 3_600_000;
pub(crate) const HISTORY_LIMIT: usize = 2000;
const MAX_BYTES: u64 = 64 << 20;
const ATTEMPTS: usize = 3;
pub(crate) const ALERTS_ID: &str = "alerts";

/// What travels, each kind in its own list of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Saved,
    History,
    Read,
    Source,
    Folder,
    Alerts,
    Setting,
}

impl Kind {
    pub(crate) const ALL: [Kind; 7] = [Kind::Saved, Kind::History, Kind::Read, Kind::Source, Kind::Folder, Kind::Alerts, Kind::Setting];

    /// Its name in `sync_state`.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Kind::Saved => "saved",
            Kind::History => "history",
            Kind::Read => "read",
            Kind::Source => "source",
            Kind::Folder => "folder",
            Kind::Alerts => "alerts",
            Kind::Setting => "setting",
        }
    }

    /// Its list in the file.
    fn field(self) -> &'static str {
        match self {
            Kind::Saved => "savedArticles",
            Kind::History => "readHistory",
            Kind::Read => "readMarks",
            Kind::Source => "customSources",
            Kind::Folder => "smartFolders",
            Kind::Alerts => "alerts",
            Kind::Setting => "settings",
        }
    }

    fn limit(self) -> Option<usize> {
        matches!(self, Kind::History | Kind::Read).then_some(HISTORY_LIMIT)
    }
}

/// One thing with the moment of its last change (ms). A deletion has `deleted_at` and no value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    pub id: String,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

impl Record {
    pub(crate) fn live(id: &str, updated_at: i64, value: Value) -> Record {
        Record { id: id.into(), updated_at, deleted_at: None, value: Some(value) }
    }

    pub(crate) fn deleted(id: &str, at: i64) -> Record {
        Record { id: id.into(), updated_at: at, deleted_at: Some(at), value: None }
    }

    pub(crate) fn is_deleted(&self) -> bool {
        self.deleted_at.is_some() || self.value.is_none()
    }

    /// Last writer wins; at the same millisecond a deletion wins, then the greater `tie_key`.
    fn wins(&self, other: &Record, kind: Kind) -> bool {
        match self.updated_at.cmp(&other.updated_at) {
            Ordering::Greater => return true,
            Ordering::Less => return false,
            Ordering::Equal => {}
        }
        if self.is_deleted() != other.is_deleted() {
            return self.is_deleted();
        }
        match (&self.value, &other.value) {
            (Some(mine), Some(theirs)) if mine != theirs => tie_key(kind, mine) >= tie_key(kind, theirs),
            _ => true,
        }
    }

    fn merge(a: &Record, b: &Record, kind: Kind) -> Record {
        if a == b {
            return a.clone();
        }
        let (winner, loser) = if a.wins(b, kind) { (a, b) } else { (b, a) };
        let mut merged = winner.clone();
        if kind == Kind::Saved && !winner.is_deleted() && !loser.is_deleted() {
            if let (Some(value), Some(other)) = (&mut merged.value, &loser.value) {
                keep_newest_text(value, other);
            }
        }
        merged
    }
}

/// Only the winner's headline and dates count: the offline text is settled on its own, the newest
/// copy first, and the only copy is never lost.
fn keep_newest_text(value: &mut Value, other: &Value) {
    let Some(theirs) = other.get("content") else { return };
    let time = |v: &Value| v.get("contentUpdatedAt").and_then(Value::as_i64).unwrap_or(0);
    let keeps = value.get("content").is_some_and(|mine| match time(value).cmp(&time(other)) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => mac_json(mine) >= mac_json(theirs),
    });
    if keeps {
        return;
    }
    if let Some(object) = value.as_object_mut() {
        object.insert("content".into(), theirs.clone());
        match other.get("contentUpdatedAt") {
            Some(at) => object.insert("contentUpdatedAt".into(), at.clone()),
            None => object.remove("contentUpdatedAt"),
        };
    }
}

/// Orders two different values written at the very same moment, exactly as the Mac app does.
fn tie_key(kind: Kind, value: &Value) -> String {
    match kind {
        Kind::Saved => mac_json(&serde_json::json!({ "article": value.get("article") })),
        Kind::Alerts => {
            let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_string();
            let list = |key: &str| value.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\u{1F}");
            let quiet = value.get("quietHours").map(|q| {
                let hour = |key: &str| q.get(key).and_then(Value::as_i64).unwrap_or(0);
                format!("{:02}:00–{:02}:00", hour("startHour"), hour("endHour"))
            });
            [
                if value.get("isEnabled") == Some(&Value::Bool(true)) { "1" } else { "0" }.to_string(),
                list("keywords"),
                list("watchedSources"),
                text("matchMode"),
                quiet.unwrap_or_default(),
                value.get("backgroundCheck").and_then(Value::as_i64).unwrap_or(0).to_string(),
                value.get("enabledAt").and_then(date_from_mac).map(|ms| ms.to_string()).unwrap_or_default(),
            ]
            .join("\u{1E}")
        }
        _ => mac_json(value),
    }
}

/// The text Swift's `JSONEncoder` gives with sorted keys: no spaces, `\/`, whole numbers without
/// a decimal point.
fn mac_json(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, true, &mut out);
    out
}

fn write_json(value: &Value, escapes_slash: bool, out: &mut String) {
    let string = |s: &str, out: &mut String| {
        let quoted = Value::from(s).to_string();
        out.push_str(&if escapes_slash { quoted.replace('/', "\\/") } else { quoted });
    };
    match value {
        Value::String(s) => string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(item, escapes_slash, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(key, out);
                out.push(':');
                write_json(&map[key], escapes_slash, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

// ---------- Values as the Mac app writes them ----------

/// Seconds between 1970 and 2001, where Swift dates start.
const MAC_EPOCH: f64 = 978_307_200.0;

/// A number as Swift prints it: 12, not 12.0.
pub(crate) fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        Value::from(n as i64)
    } else {
        Value::from(n)
    }
}

pub(crate) fn date_to_mac(ms: i64) -> Value {
    number(ms as f64 / 1000.0 - MAC_EPOCH)
}

pub(crate) fn date_from_mac(value: &Value) -> Option<i64> {
    let ms = ((value.as_f64()? + MAC_EPOCH) * 1000.0).round();
    (ms.abs() < 9e15).then_some(ms as i64)
}

/// One spelling for equal values: whole numbers as integers, no `null`s.
fn tidy(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => *value = number(n.as_f64().unwrap_or(0.0)),
        Value::Array(items) => items.iter_mut().for_each(tidy),
        Value::Object(map) => {
            map.retain(|_, v| !v.is_null());
            map.values_mut().for_each(tidy);
        }
        _ => {}
    }
}

// ---------- The file ----------

/// Everything the computers share, one list of records for each [`Kind`], sorted by id.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Payload {
    lists: [Vec<Record>; 7],
}

impl Payload {
    pub(crate) fn list(&self, kind: Kind) -> &[Record] {
        &self.lists[kind as usize]
    }

    pub(crate) fn set(&mut self, kind: Kind, mut records: Vec<Record>) {
        records.sort_by(|a, b| a.id.cmp(&b.id));
        self.lists[kind as usize] = records;
    }

    pub(crate) fn find(&self, kind: Kind, id: &str) -> Option<&Record> {
        self.list(kind).iter().find(|r| r.id == id)
    }

    pub(crate) fn merge(a: &Payload, b: &Payload, now: i64) -> Payload {
        let mut merged = Payload::default();
        for kind in Kind::ALL {
            let mut records: BTreeMap<&str, Record> = BTreeMap::new();
            for record in a.list(kind).iter().chain(b.list(kind)) {
                let known = records.get(record.id.as_str()).map(|known| Record::merge(known, record, kind));
                records.insert(&record.id, known.unwrap_or_else(|| record.clone()));
            }
            let mut kept: Vec<Record> = records.into_values().filter(|r| !r.is_deleted() || r.updated_at >= now - TOMBSTONE_LIFETIME_MS).collect();
            if let Some(limit) = kind.limit() {
                let (deleted, mut live): (Vec<Record>, Vec<Record>) = kept.into_iter().partition(Record::is_deleted);
                live.sort_by(|a, b| (b.updated_at, &b.id).cmp(&(a.updated_at, &a.id)));
                live.truncate(limit);
                kept = deleted.into_iter().chain(live).collect();
            }
            merged.set(kind, kept);
        }
        merged
    }

    /// Records the other one lacks or has in another version.
    fn differences(&self, other: Option<&Payload>) -> usize {
        let count = |kind| {
            let theirs: BTreeMap<&str, &Record> = other.map(|o| o.list(kind).iter().map(|r| (r.id.as_str(), r)).collect()).unwrap_or_default();
            self.list(kind).iter().filter(|r| theirs.get(r.id.as_str()) != Some(r)).count()
        };
        Kind::ALL.into_iter().map(count).sum()
    }

    pub(crate) fn encode(&self) -> Result<String, serde_json::Error> {
        let mut root = Map::new();
        root.insert("formatVersion".into(), FORMAT_VERSION.into());
        for kind in Kind::ALL {
            root.insert(kind.field().into(), serde_json::to_value(self.list(kind))?);
        }
        let mut out = String::new();
        write_json(&Value::Object(root), false, &mut out);
        Ok(out)
    }

    /// A file that cannot be read completely is refused: it must never be merged, let alone replaced.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Payload, SyncError> {
        let mut root: Map<String, Value> = serde_json::from_slice(bytes).map_err(|_| SyncError::Corrupt)?;
        let version = root.get("formatVersion").and_then(Value::as_i64).ok_or(SyncError::Corrupt)?;
        if version > FORMAT_VERSION {
            return Err(SyncError::Newer);
        }
        let mut payload = Payload::default();
        for kind in Kind::ALL {
            let mut list = root.remove(kind.field()).ok_or(SyncError::Corrupt)?;
            tidy(&mut list);
            let mut records: Vec<Record> = serde_json::from_value(list).map_err(|_| SyncError::Corrupt)?;
            if kind == Kind::Alerts {
                // A set: the Mac app writes it in another order at every launch.
                for watched in records.iter_mut().filter_map(|r| r.value.as_mut()?.get_mut("watchedSources")?.as_array_mut()) {
                    watched.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                }
            }
            payload.set(kind, records);
        }
        Ok(payload)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("Folderul de sincronizare nu mai este disponibil. Alege-l din nou.")]
    FolderMissing,
    #[error("Fișierul NewsRO-Sync.json nu poate fi citit și a fost lăsat neatins. Mută-l din folder ca să fie creat unul nou.")]
    Corrupt,
    #[error("Fișierul a fost scris de o versiune mai nouă de NewsRO. Actualizează aplicația pe acest calculator.")]
    Newer,
    #[error("Fișierul NewsRO-Sync.json este neobișnuit de mare și a fost lăsat neatins.")]
    TooLarge,
    #[error("Fișierul nu a putut fi citit acum: {0}. Se reîncearcă la următoarea sincronizare.")]
    Unavailable(String),
    #[error("Fișierul nu a putut fi scris: {0}")]
    NotWritten(String),
    #[error("Alt calculator scrie chiar acum în folder. Încearcă din nou peste câteva secunde.")]
    ChangedMeanwhile,
    #[error("Baza de date nu a putut fi citită: {0}")]
    Store(#[from] StoreError),
}

/// What a sync changed on this computer, so the window reads again only that.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub library: bool,
    pub reads: bool,
    pub folders: bool,
    pub sources: bool,
    pub alerts: bool,
    pub settings: bool,
}

impl Changes {
    fn add(&mut self, other: Changes) {
        self.library |= other.library;
        self.reads |= other.reads;
        self.folders |= other.folders;
        self.sources |= other.sources;
        self.alerts |= other.alerts;
        self.settings |= other.settings;
    }

    pub fn any(&self) -> bool {
        *self != Changes::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// Records taken from the file, and records the file did not have.
    pub imported: usize,
    pub exported: usize,
    /// Copies the cloud service made because two computers wrote at once, merged now.
    pub conflicts: usize,
    pub changes: Changes,
}

impl Report {
    /// „Primite 3 · trimise 12 · 1 conflict rezolvat".
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.imported > 0 {
            parts.push(format!("primite {}", self.imported));
        }
        if self.exported > 0 {
            parts.push(format!("trimise {}", self.exported));
        }
        if self.conflicts > 0 {
            parts.push(counted(self.conflicts, "conflict rezolvat", "conflicte rezolvate"));
        }
        let text = parts.join(" · ");
        let mut letters = text.chars();
        letters.next().map_or_else(|| "Totul era deja la zi".into(), |first| first.to_uppercase().chain(letters).collect())
    }
}

/// Size and time of the file, to notice that another computer wrote it since it was read.
fn stamp(path: &Path) -> Option<String> {
    let facts = std::fs::metadata(path).ok()?;
    let at = facts.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}@{}", facts.len(), at.as_nanos()))
}

fn read_file(path: &Path) -> Result<Vec<u8>, SyncError> {
    let unavailable = |e: std::io::Error| SyncError::Unavailable(e.to_string());
    if std::fs::metadata(path).map_err(unavailable)?.len() > MAX_BYTES {
        return Err(SyncError::TooLarge);
    }
    std::fs::read(path).map_err(unavailable)
}

/// Replaces the file in one step, so a cloud service never sees half of it.
fn write_file(path: &Path, text: &str, seen: Option<&str>) -> Result<(), SyncError> {
    if stamp(path).as_deref() != seen {
        return Err(SyncError::ChangedMeanwhile);
    }
    let fresh = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&fresh).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()
    });
    let replaced = written.and_then(|()| {
        // OneDrive or an antivirus may hold the old file for a moment.
        let mut tries = 0;
        loop {
            match std::fs::rename(&fresh, path) {
                Err(_) if tries < 5 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(100 * tries));
                }
                done => return done,
            }
        }
    });
    replaced.map_err(|e| {
        let _ = std::fs::remove_file(&fresh);
        SyncError::NotWritten(e.to_string())
    })
}

/// Which conflict copies were already merged: file name and stamp.
const MERGED_KEY: &str = "syncMergedCopies";

/// "NewsRO-Sync (conflicted copy).json", "NewsRO-Sync-BIROU.json": what a cloud service leaves when
/// two computers wrote at once. They stay where they are, and each is read once.
fn conflict_copies(folder: &Path, now: i64) -> Vec<(PathBuf, String)> {
    let recent = |path: &Path| {
        // An older copy could bring back what was deleted since: its deletion is no longer on record.
        let at = std::fs::metadata(path).and_then(|m| m.modified()).ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        (at.as_millis() as i64 >= now - TOMBSTONE_LIFETIME_MS).then_some(())
    };
    let Ok(files) = std::fs::read_dir(folder) else { return Vec::new() };
    files
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_copy = name != FILE_NAME && name.starts_with("NewsRO-Sync") && name.ends_with(".json");
            let path = entry.path();
            is_copy.then_some(())?;
            recent(&path)?;
            let id = format!("{name}:{}", stamp(&path)?);
            Some((path, id))
        })
        .collect()
}

/// Reads the file, merges it with this computer's database in one step and writes it back only when
/// something changed. May wait for a disk or a network folder: never call it from the window's thread.
pub fn synchronize(store: &Store, folder: &Path, now: i64) -> Result<Report, SyncError> {
    if !folder.is_dir() {
        return Err(SyncError::FolderMissing);
    }
    let file = folder.join(FILE_NAME);
    let mut report = Report::default();
    let already: Vec<String> = store.setting(MERGED_KEY)?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    let copies = conflict_copies(folder, now);
    for attempt in 1..=ATTEMPTS {
        let seen = stamp(&file);
        // Unreadable or newer: stop here, with nothing taken over and the file untouched.
        let current = if seen.is_some() { Some(Payload::decode(&read_file(&file)?)?) } else { None };
        let mut remote = current.clone();
        let mut merged = 0;
        for (path, id) in &copies {
            if already.contains(id) {
                continue;
            }
            let Some(copy) = read_file(path).ok().and_then(|bytes| Payload::decode(&bytes).ok()) else { continue };
            remote = Some(remote.map_or_else(|| copy.clone(), |r| Payload::merge(&r, &copy, now)));
            merged += 1;
        }
        let (result, changes, imported) = store.synchronize(remote.as_ref(), now)?;
        report.changes.add(changes);
        report.imported += imported;
        if current.as_ref() != Some(&result) {
            match write_file(&file, &result.encode().map_err(StoreError::from)?, seen.as_deref()) {
                Ok(()) => report.exported += result.differences(current.as_ref()),
                Err(SyncError::ChangedMeanwhile) if attempt < ATTEMPTS => continue,
                Err(e) => return Err(e),
            }
        }
        report.conflicts = merged;
        let known: Vec<&String> = copies.iter().map(|(_, id)| id).collect();
        if merged > 0 {
            store.set_setting(MERGED_KEY, &serde_json::to_string(&known).map_err(StoreError::from)?)?;
        }
        return Ok(report);
    }
    Err(SyncError::ChangedMeanwhile)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;
    const DAY: i64 = 24 * 3_600_000;

    fn setting(id: &str, at: i64, value: impl Into<Value>) -> Record {
        Record::live(id, at, value.into())
    }

    fn of(kind: Kind, records: Vec<Record>) -> Payload {
        let mut p = Payload::default();
        p.set(kind, records);
        p
    }

    /// Small seeded generator: a failure repeats.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 ^ (self.0 >> 29)) >> 8) % sides
        }
    }

    fn random(dice: &mut Dice) -> Payload {
        let (mut saved, mut settings) = (Vec::new(), Vec::new());
        for i in 0..8 {
            if dice.roll(2) == 0 {
                continue;
            }
            let (id, at) = (format!("a{i}"), T0 + dice.roll(4) as i64);
            let mut value = serde_json::json!({ "article": { "id": id, "title": format!("v{}", dice.roll(3)), "url": format!("https://x.ro/{}", dice.roll(2)) } });
            if dice.roll(2) == 0 {
                value["content"] = serde_json::json!({ "title": format!("t{}", dice.roll(3)) });
                value["contentUpdatedAt"] = (dice.roll(3) as i64).into();
            }
            saved.push(if dice.roll(3) == 0 { Record::deleted(&id, at) } else { Record::live(&id, at, value) });
            settings.push(setting(&id, at, dice.roll(2) == 0));
        }
        let mut p = of(Kind::Saved, saved);
        p.set(Kind::Setting, settings);
        p
    }

    #[test]
    fn merging_gives_the_same_result_in_any_order() {
        let mut dice = Dice(7);
        for _ in 0..300 {
            let (a, b, c) = (random(&mut dice), random(&mut dice), random(&mut dice));
            let now = T0 + 10;
            let ab = Payload::merge(&a, &b, now);
            assert_eq!(ab, Payload::merge(&b, &a, now));
            assert_eq!(Payload::merge(&ab, &ab, now), ab);
            assert_eq!(Payload::merge(&ab, &b, now), ab);
            assert_eq!(Payload::merge(&ab, &c, now).list(Kind::Setting), Payload::merge(&a, &Payload::merge(&b, &c, now), now).list(Kind::Setting));
        }
    }

    #[test]
    fn the_last_writer_wins_and_a_deletion_wins_a_tie() {
        let merge = |a: &Record, b: &Record| Record::merge(a, b, Kind::Setting);
        let (old, new) = (setting("x", T0, true), setting("x", T0 + 5, false));
        assert_eq!(merge(&old, &new), new);
        assert!(merge(&old, &Record::deleted("x", T0 + 1)).is_deleted());
        assert!(!merge(&new, &Record::deleted("x", T0 + 1)).is_deleted());
        assert!(merge(&new, &Record::deleted("x", T0 + 5)).is_deleted());
    }

    #[test]
    fn the_only_offline_text_is_kept_and_the_newest_of_two() {
        let value = |text: Option<(&str, i64)>| match text {
            Some((t, at)) => serde_json::json!({ "article": { "id": "a" }, "content": { "title": t }, "contentUpdatedAt": at }),
            None => serde_json::json!({ "article": { "id": "a" } }),
        };
        let bare = Record::live("a", T0 + 9, value(None));
        let first = Record::live("a", T0 + 1, value(Some(("vechi", 1))));
        let second = Record::live("a", T0 + 2, value(Some(("nou", 4))));
        let merged = Record::merge(&bare, &first, Kind::Saved);
        assert_eq!((merged.updated_at, merged.value.unwrap()["content"]["title"].as_str()), (T0 + 9, Some("vechi")));
        let late = Record { updated_at: T0 + 3, ..first };
        assert_eq!(Record::merge(&late, &second, Kind::Saved).value.unwrap()["content"]["title"], "nou");
    }

    #[test]
    fn deletions_live_90_days_and_reading_keeps_the_newest_2000() {
        let mut p = of(Kind::Saved, vec![Record::deleted("a", T0)]);
        p.set(Kind::Read, (0..2500).map(|i| Record::live(&format!("r{i}"), T0 + i, serde_json::json!({}))).collect());
        let merged = Payload::merge(&p, &Payload::default(), T0 + 89 * DAY);
        assert_eq!((merged.list(Kind::Saved).len(), merged.list(Kind::Read).len()), (1, 2000));
        assert_eq!(merged.list(Kind::Read).iter().map(|r| r.updated_at).min(), Some(T0 + 500));
        assert!(Payload::merge(&p, &Payload::default(), T0 + 91 * DAY).list(Kind::Saved).is_empty());
    }

    #[test]
    fn the_file_comes_back_as_it_was_and_damaged_or_newer_files_are_refused() {
        let mut p = of(Kind::Setting, vec![setting("n", T0, 1), setting("s", T0, vec!["ș/x"]), Record::deleted("z", T0)]);
        p.set(Kind::Alerts, vec![Record::live("alerts", T0, serde_json::json!({ "watchedSources": ["digi24", "protv"] }))]);
        let text = p.encode().unwrap();
        assert!(text.starts_with("{\"alerts\":[{\"id\":\"alerts\",\"updatedAt\":1800000000000,\"value\":{\"watchedSources\"") && text.contains("ș/x"), "{text}");
        assert_eq!(Payload::decode(text.as_bytes()).unwrap(), p);
        // The Mac app writes a set in any order, and whole numbers may come with a point.
        let other = text.replace("[\"digi24\",\"protv\"]", "[\"protv\",\"digi24\"]").replace("\"value\":1}", "\"value\":1.0}");
        assert_eq!(Payload::decode(other.as_bytes()).unwrap(), p);
        for (bad, is_newer) in [("{\"formatVersion\":1,\"saved", false), ("{\"formatVersion\":1}", false), ("{\"formatVersion\":2}", true)] {
            assert_eq!(matches!(Payload::decode(bad.as_bytes()), Err(SyncError::Newer)), is_newer);
        }
    }

    #[test]
    fn ties_are_settled_with_the_text_the_mac_app_compares() {
        let value = serde_json::json!({ "b": 12.5, "a": ["x/y", true], "c": number(3.0) });
        assert_eq!(mac_json(&value), "{\"a\":[\"x\\/y\",true],\"b\":12.5,\"c\":3}");
        assert_eq!(date_to_mac(1_800_000_000_000).to_string(), "821692800");
        assert_eq!(date_from_mac(&Value::from(821_692_800.25)), Some(1_800_000_000_250));
        let alerts = serde_json::json!({ "isEnabled": true, "keywords": ["a", "b"], "watchedSources": ["digi24"], "matchMode": "keywordOrSource", "backgroundCheck": 15, "quietHours": { "startHour": 23, "endHour": 7 } });
        assert_eq!(tie_key(Kind::Alerts, &alerts), "1\u{1E}a\u{1F}b\u{1E}digi24\u{1E}keywordOrSource\u{1E}23:00–07:00\u{1E}15\u{1E}");
    }

    #[test]
    fn the_result_in_words() {
        assert_eq!(Report::default().summary(), "Totul era deja la zi");
        assert_eq!(Report { imported: 3, exported: 12, conflicts: 1, ..Default::default() }.summary(), "Primite 3 · trimise 12 · 1 conflict rezolvat");
    }
}
