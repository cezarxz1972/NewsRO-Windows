//! This computer's side of the sync: when each thing last changed (`sync_state`), what the person
//! deleted, and the merge itself, in one transaction. Only what the person does is noted: rows
//! removed by automatic cleaning are not deletions and never travel.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::alerts::{self, AlertMode, AlertSettings, QuietHours};
use crate::backup::{is_web, FileBlock, TEXT_SIZE};
use crate::custom::{self, CustomSource};
use crate::folders::Folder;
use crate::model::{Article, ArticleVideo, Block, Category, ExtractedArticle, ExtractionMethod, Source, VideoKind};
use crate::store::{Result, Shelf, Store, READS};
use crate::sync::{date_from_mac, date_to_mac, number, Changes, Kind, Payload, Record, ALERTS_ID, HISTORY_LIMIT, TOMBSTONE_LIFETIME_MS};
use crate::text::fold;
use crate::wayback;

/// Visits older than this stay in the file and are not brought here.
const HISTORY_WINDOW_MS: i64 = 7 * 24 * 3_600_000;
/// When the reading history was emptied here: older visits of other computers stay out.
pub(crate) const HISTORY_CLEARED_KEY: &str = "historyClearedAt";
const FONT_SCALE: &str = "readerFontScale";
const HIDE_CLICKBAIT: &str = "hideClickbait";

pub(crate) const CREATE_STATE: &str = "CREATE TABLE IF NOT EXISTS sync_state (
    kind TEXT NOT NULL, key TEXT NOT NULL, updated_at INTEGER NOT NULL, deleted_at INTEGER, value TEXT,
    PRIMARY KEY (kind, key)) WITHOUT ROWID;";

/// Called after every change by the person that is worth syncing.
pub type Observer = Arc<dyn Fn() + Send + Sync>;

/// A row of `sync_state`. `value` keeps what the Mac app wrote and this app cannot say in its own
/// words (a folder's icon, a table inside a text), so it goes back whole.
struct State {
    updated: i64,
    deleted: Option<i64>,
    value: Option<Value>,
}

fn state_of(conn: &Connection, kind: Kind, key: &str) -> Result<Option<State>> {
    Ok(conn
        .prepare_cached("SELECT updated_at, deleted_at, value FROM sync_state WHERE kind = ?1 AND key = ?2")?
        .query_row(params![kind.key(), key], read_state)
        .optional()?)
}

fn read_state(r: &rusqlite::Row) -> rusqlite::Result<State> {
    let value: Option<String> = r.get(2)?;
    Ok(State { updated: r.get(0)?, deleted: r.get(1)?, value: value.and_then(|v| serde_json::from_str(&v).ok()) })
}

fn put_state(conn: &Connection, kind: Kind, key: &str, updated: i64, deleted: Option<i64>, value: Option<&Value>) -> Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO sync_state (kind, key, updated_at, deleted_at, value) VALUES (?1, ?2, ?3, ?4, ?5)")?
        .execute(params![kind.key(), key, updated, deleted, value.map(Value::to_string)])?;
    Ok(())
}

/// The person made or changed the thing at `at`, the date its row now carries.
pub(crate) fn note_change(conn: &Connection, kind: Kind, key: &str, at: i64) -> Result<()> {
    let known = state_of(conn, kind, key)?;
    match kind {
        // Their rows carry the date themselves; the Mac app's words for the text are still good.
        Kind::Saved | Kind::History | Kind::Read => {
            let Some(deleted) = known.and_then(|s| s.deleted) else { return Ok(()) };
            conn.execute("DELETE FROM sync_state WHERE kind = ?1 AND key = ?2", params![kind.key(), key])?;
            if deleted >= at {
                // Newer than the deletion it undoes, or the next sync would delete it again.
                let moment = deleted + 1;
                if kind == Kind::Read {
                    conn.execute("UPDATE articles SET read_at = ?2 WHERE id = ?1", params![key, moment])?;
                    conn.execute("UPDATE read_marks SET read_at = ?2 WHERE id = ?1", params![key, moment])?;
                } else {
                    conn.execute("UPDATE library SET at = ?3 WHERE shelf = ?1 AND id = ?2", params![kind.key(), key, moment])?;
                }
            }
        }
        _ => {
            // Never older than what it replaces, even when that came from a clock that runs ahead.
            let updated = known.as_ref().map_or(at, |s| at.max(s.updated + 1));
            put_state(conn, kind, key, updated, None, known.and_then(|s| s.value).as_ref())?;
        }
    }
    Ok(())
}

/// The person removed the thing, last changed at `of`.
pub(crate) fn note_deletion(conn: &Connection, kind: Kind, key: &str, of: Option<i64>, at: i64) -> Result<()> {
    let of = state_of(conn, kind, key)?.map(|s| s.updated).max(of);
    let moment = of.map_or(at, |of| at.max(of + 1));
    put_state(conn, kind, key, moment, Some(moment), None)
}

/// What the preferences of this computer are called in the file, with their values.
fn shared_settings(conn: &Connection) -> Result<Vec<(&'static str, Value)>> {
    let mut list = Vec::new();
    if let Some(px) = Store::read_setting(conn, "readerSize")?.and_then(|v| v.parse::<f64>().ok()) {
        list.push((FONT_SCALE, number((px / TEXT_SIZE).clamp(0.8, 1.6))));
    }
    if let Some(filters) = Store::read_setting(conn, "quickFilters")?.and_then(|j| serde_json::from_str::<Value>(&j).ok()) {
        list.push((HIDE_CLICKBAIT, filters.get("clickbait").and_then(Value::as_bool).unwrap_or(false).into()));
    }
    Ok(list)
}

/// Writes a preference and notes it when what the other computers see of it changed.
pub(crate) fn write_shared_setting(conn: &Connection, key: &str, value: &str, now: i64) -> Result<bool> {
    let before = shared_settings(conn)?;
    Store::write_setting(conn, key, value)?;
    let mut noted = false;
    for (name, value) in shared_settings(conn)? {
        // The filters are saved together: a first save for another one leaves this one off, which is
        // nobody's choice and must not undo the choice made on another computer.
        let is_untouched = value == Value::Bool(false) && !before.iter().any(|b| b.0 == name);
        if !is_untouched && !before.contains(&(name, value)) {
            note_change(conn, Kind::Setting, name, now)?;
            noted = true;
        }
    }
    Ok(noted)
}

// ---------- This app's values in the words of the Mac app, and back ----------

/// An address Swift can read: one it cannot would make the Mac app refuse the whole file.
fn address(url: &str) -> Option<String> {
    if !is_web(url) {
        return None;
    }
    if url.bytes().all(|b| b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b)) {
        return Some(url.to_string());
    }
    url::Url::parse(url).ok().map(|u| u.to_string())
}

fn object(fields: Vec<(&str, Option<Value>)>) -> Value {
    Value::Object(fields.into_iter().filter_map(|(k, v)| Some((k.to_string(), v?))).collect())
}

fn article_value(a: &Article) -> Option<Value> {
    let text = |t: &Option<String>| t.clone().map(Value::from);
    Some(object(vec![
        ("id", Some(a.id.clone().into())),
        ("source", Some(a.source.id().into())),
        ("title", Some(a.title.clone().into())),
        ("summary", Some(a.summary.clone().into())),
        ("url", Some(address(&a.url)?.into())),
        ("imageURL", a.image_url.as_deref().and_then(address).map(Value::from)),
        ("publishedAt", Some(date_to_mac(a.published_at))),
        ("category", Some(a.category.id().into())),
        ("isNoise", Some(a.is_noise.into())),
        ("author", text(&a.author)),
        ("previousTitle", text(&a.previous_title)),
        ("previousSummary", text(&a.previous_summary)),
        ("contentUpdatedAt", a.content_updated_at.map(date_to_mac)),
        ("datePrecision", a.precision.and_then(|p| serde_json::to_value(p).ok())),
        ("outletUpdatedAt", a.outlet_updated_at.map(date_to_mac)),
        ("hasVideo", a.has_video.map(Value::from)),
        ("videoDuration", a.video_duration.map(Value::from)),
        ("taggedPerson", text(&a.tagged_person)),
        ("archivedCopyURL", a.archived_copy_url.as_deref().and_then(address).map(Value::from)),
    ]))
}

fn article_from(v: &Value) -> Option<Article> {
    let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    let date = |key: &str| v.get(key).and_then(date_from_mac);
    let (url, title) = (text("url").filter(|u| is_web(u))?, text("title")?);
    Some(Article {
        archived_copy_url: text("archivedCopyURL").filter(|u| wayback::from_copy_url(u).is_some()),
        id: text("id")?,
        source: Source::from_id(v.get("source")?.as_str()?)?,
        summary: text("summary").unwrap_or_default(),
        image_url: text("imageURL").filter(|u| is_web(u)),
        published_at: date("publishedAt")?,
        category: Category::from_id(v.get("category").and_then(Value::as_str).unwrap_or("")),
        is_noise: v.get("isNoise").and_then(Value::as_bool).unwrap_or(false),
        author: text("author"),
        video: crate::parse::has_video_hint(&url, &title),
        has_video: v.get("hasVideo").and_then(Value::as_bool),
        video_duration: v.get("videoDuration").and_then(Value::as_f64).map(|s| s as u32),
        tagged_person: text("taggedPerson"),
        precision: v.get("datePrecision").and_then(|p| serde_json::from_value(p.clone()).ok()),
        previous_title: text("previousTitle"),
        previous_summary: text("previousSummary"),
        content_updated_at: date("contentUpdatedAt"),
        outlet_updated_at: date("outletUpdatedAt"),
        url,
        title,
    })
}

fn block_value(block: &Block) -> Option<Value> {
    Some(match block {
        Block::Paragraph { text } => json!({ "paragraph": { "_0": text } }),
        Block::Heading { text } => json!({ "heading": { "_0": text } }),
        Block::Quote { text } => json!({ "quote": { "_0": text } }),
        Block::ListItem { text } => json!({ "listItem": { "_0": text } }),
        Block::Image { url, caption } => json!({ "image": object(vec![("_0", Some(address(url)?.into())), ("caption", caption.clone().map(Value::from))]) }),
        Block::Table { headers, rows } => json!({ "table": { "headers": headers, "rows": rows } }),
        Block::Callout { title, lines } => json!({ "callout": object(vec![("title", title.clone().map(Value::from)), ("lines", Some(json!(lines)))]) }),
        Block::EmbedCard { platform, title, excerpt, url } => json!({ "embedCard": { "platform": platform, "title": title, "excerpt": excerpt, "url": address(url)? } }),
    })
}

fn blocks_from(v: &Value) -> Vec<Block> {
    let Some((kind, fields)) = v.as_object().and_then(|o| o.iter().next()) else { return Vec::new() };
    let mut fields = fields.as_object().cloned().unwrap_or_default();
    if let Some(first) = fields.remove("_0") {
        fields.insert(if kind == "image" { "url" } else { "text" }.into(), first);
    }
    fields.insert("type".into(), kind.clone().into());
    serde_json::from_value::<FileBlock>(Value::Object(fields)).map(FileBlock::blocks).unwrap_or_default()
}

fn content_value(c: &ExtractedArticle) -> Option<Value> {
    if c.method == ExtractionMethod::FeedSummary {
        return None;
    }
    let video = c.video.as_ref().and_then(|v| {
        Some(object(vec![
            ("kind", Some(if v.kind == VideoKind::Stream { "stream" } else { "embed" }.into())),
            ("url", Some(address(&v.url)?.into())),
            ("alternateURLs", Some(json!([]))),
            ("embedURL", v.embed_url.as_deref().and_then(address).map(Value::from)),
            ("posterURL", v.poster_url.as_deref().and_then(address).map(Value::from)),
            ("title", v.title.clone().map(Value::from)),
        ]))
    });
    Some(object(vec![
        ("title", Some(c.title.clone().into())),
        ("author", c.author.clone().map(Value::from)),
        ("publishedAt", c.published_at.map(date_to_mac)),
        ("publishedPrecision", c.published_at.and(c.published_precision).and_then(|p| serde_json::to_value(p).ok())),
        ("leadImageURL", c.lead_image.as_deref().and_then(address).map(Value::from)),
        ("blocks", Some(c.blocks.iter().filter_map(block_value).collect())),
        ("gallery", Some(c.gallery.iter().filter_map(|u| address(u)).collect())),
        ("video", video),
        ("method", serde_json::to_value(c.method).ok()),
        ("archivedCopyURL", c.archived_copy_url.as_deref().and_then(address).map(Value::from)),
    ]))
}

fn content_from(v: &Value) -> Option<ExtractedArticle> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    let web = |v: &Value, key: &str| text(v, key).filter(|u| is_web(u));
    let blocks: Vec<Block> = v.get("blocks")?.as_array()?.iter().flat_map(blocks_from).collect();
    let video = v.get("video").and_then(|v| {
        Some(ArticleVideo {
            kind: if text(v, "kind")? == "stream" { VideoKind::Stream } else { VideoKind::Embed },
            url: web(v, "url")?,
            embed_url: web(v, "embedURL"),
            poster_url: web(v, "posterURL"),
            title: text(v, "title"),
        })
    });
    (!blocks.is_empty()).then(|| ExtractedArticle {
        title: text(v, "title").unwrap_or_default(),
        author: text(v, "author"),
        published_at: v.get("publishedAt").and_then(date_from_mac),
        lead_image: web(v, "leadImageURL"),
        blocks,
        gallery: v.get("gallery").and_then(Value::as_array).into_iter().flatten().filter_map(|u| u.as_str()).filter(|u| is_web(u)).map(str::to_string).collect(),
        video,
        method: v.get("method").and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or(ExtractionMethod::SourceRules),
        published_precision: v.get("publishedPrecision").and_then(|p| serde_json::from_value(p.clone()).ok()),
        archived_copy_url: text(v, "archivedCopyURL").filter(|u| wayback::from_copy_url(u).is_some()),
    })
}

/// `raw` with this computer's fields written over it, and `missing` where nobody gave a value.
fn over(raw: Option<Value>, own: Vec<(&str, Option<Value>)>, missing: Vec<(&str, Value)>) -> Value {
    let mut map = match raw {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    for (key, value) in own {
        match value {
            Some(value) => map.insert(key.into(), value),
            None => map.remove(key),
        };
    }
    for (key, value) in missing {
        map.entry(key).or_insert(value);
    }
    Value::Object(map)
}

/// The colour the Mac app gives a site whose logo has none (FNV-1a of its id over ten colours).
fn accent(id: &str) -> String {
    const PALETTE: [u32; 10] = [0x2F6FD6, 0xC0392B, 0x16A085, 0x8E44AD, 0xD35400, 0x2C3E50, 0x1E8449, 0xB7950B, 0x6C3483, 0x117A65];
    let hash = id.bytes().fold(2_166_136_261_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619));
    format!("#{:06X}", PALETTE[hash as usize % PALETTE.len()])
}

fn source_value(c: &CustomSource, raw: Option<Value>) -> Option<Value> {
    let own = vec![
        ("id", Some(c.id.clone().into())),
        ("name", Some(c.name.clone().into())),
        ("feedURL", Some(address(&c.feed_url)?.into())),
        ("siteURL", Some(address(&c.site_url)?.into())),
        ("isWordPress", Some(c.is_wordpress.into())),
        ("isEnabled", Some(c.is_enabled.into())),
        // A picture stays on the computer that made it.
        ("logoFilename", None),
    ];
    Some(over(raw, own, vec![("accentHex", accent(&c.id).into()), ("addedAt", date_to_mac(c.added_at))]))
}

fn folder_value(f: &Folder, raw: Option<Value>) -> Value {
    let own = vec![
        ("id", Some(f.id.clone().into())),
        ("name", Some(f.name.clone().into())),
        ("query", Some(f.query.clone().into())),
        ("authorFilter", f.author.clone().map(Value::from)),
        ("sourceIDs", Some(f.sources.clone().into())),
        ("categories", Some(f.categories.clone().into())),
        ("sortOrder", Some(f.sort_order.into())),
    ];
    over(raw, own, vec![("icon", "folder.badge.gearshape".into()), ("createdAt", date_to_mac(f.created_at))])
}

fn alerts_value(a: &AlertSettings, raw: Option<Value>) -> Value {
    let mut watched: Vec<&String> = a.sources.iter().collect();
    watched.sort();
    watched.dedup();
    // A date with more digits than milliseconds stays as it was written.
    let enabled = raw.as_ref().and_then(|r| r.get("enabledAt")).filter(|v| date_from_mac(v) == a.enabled_at).cloned().or(a.enabled_at.map(date_to_mac));
    let own = vec![
        ("isEnabled", Some(a.is_enabled.into())),
        ("keywords", Some(a.keywords.clone().into())),
        ("watchedSources", Some(json!(watched))),
        ("matchMode", serde_json::to_value(a.mode).ok()),
        ("quietHours", a.quiet.map(|q| json!({ "startHour": q.start, "endHour": q.end }))),
        // The Mac app knows 0, 15 and 30, and refuses the whole file over any other number.
        ("backgroundCheck", Some(match a.background_minutes { 0 => 0, 1..=29 => 15, _ => 30 }.into())),
        ("enabledAt", enabled),
    ];
    over(raw, own, Vec::new())
}

fn alerts_from(v: &Value, current: &AlertSettings) -> AlertSettings {
    let list = |key: &str| v.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>();
    let hour = |q: &Value, key: &str| q.get(key).and_then(Value::as_u64).filter(|h| *h < 24).map(|h| h as u32);
    let minutes = v.get("backgroundCheck").and_then(Value::as_u64).unwrap_or(0) as u32;
    AlertSettings {
        is_enabled: v.get("isEnabled").and_then(Value::as_bool).unwrap_or(false),
        keywords: list("keywords"),
        sources: list("watchedSources"),
        mode: if v.get("matchMode").and_then(Value::as_str) == Some("keywordInSources") { AlertMode::KeywordInSources } else { AlertMode::KeywordOrSource },
        quiet: v.get("quietHours").and_then(|q| Some(QuietHours { start: hour(q, "startHour")?, end: hour(q, "endHour")? })),
        // "La o oră" from this computer is written as 30.
        background_minutes: if minutes == 30 && current.background_minutes > 30 { current.background_minutes } else { minutes },
        enabled_at: v.get("enabledAt").and_then(date_from_mac),
    }
}

// ---------- Merge ----------

impl Store {
    pub fn set_sync_observer(&self, observer: Option<Observer>) {
        *self.observer.lock().unwrap_or_else(|e| e.into_inner()) = observer;
    }

    /// Tells the app that the person changed something worth syncing.
    pub(crate) fn changed_by_person(&self) {
        let observer = self.observer.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(observer) = observer {
            observer();
        }
    }

    /// Merges `remote` with this computer and applies the result here, in one transaction, so that
    /// nothing done meanwhile is lost. Gives what the file should now contain, what changed here
    /// and how many records were taken over.
    pub(crate) fn synchronize(&self, remote: Option<&Payload>, now: i64) -> Result<(Payload, Changes, usize)> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        // Older deletions reached every computer that still syncs.
        tx.execute("DELETE FROM sync_state WHERE deleted_at < ?1", params![now - TOMBSTONE_LIFETIME_MS])?;
        // Preferences from before the folder was chosen have no date. The first computer publishes
        // its own, the others take them over.
        for (name, _) in shared_settings(&tx)? {
            if state_of(&tx, Kind::Setting, name)?.is_none() && remote.is_none_or(|r| r.find(Kind::Setting, name).is_none()) {
                put_state(&tx, Kind::Setting, name, now, None, None)?;
            }
        }
        let joined = join_alerts(&tx, remote, now)?;
        let local = local_payload(&tx)?;
        let merged = Payload::merge(&local, remote.unwrap_or(&Payload::default()), now);
        let (mut changes, mut imported) = (Changes::default(), 0);
        if merged != local {
            for kind in Kind::ALL {
                imported += apply(&tx, kind, &merged, &local, now, &mut changes)?;
            }
        }
        changes.alerts |= joined;
        tx.commit()?;
        Ok((merged, changes, imported))
    }
}

/// Rules made on two computers before they met: the watch-lists are joined, none is lost.
fn join_alerts(tx: &Connection, remote: Option<&Payload>, now: i64) -> Result<bool> {
    let own = Store::read_alerts(tx)?;
    if state_of(tx, Kind::Alerts, ALERTS_ID)?.is_some() || own == AlertSettings::default() {
        return Ok(false);
    }
    let theirs = remote.and_then(|r| r.find(Kind::Alerts, ALERTS_ID));
    let Some(record) = theirs else {
        put_state(tx, Kind::Alerts, ALERTS_ID, now, None, None)?;
        return Ok(false);
    };
    let raw = record.value.clone().unwrap_or_default();
    let mut joined = alerts_from(&raw, &own);
    let mut seen = HashSet::new();
    joined.keywords.extend(own.keywords.iter().cloned());
    joined.keywords.retain(|k| !fold(k).is_empty() && seen.insert(fold(k)));
    for source in &own.sources {
        if !joined.sources.contains(source) {
            joined.sources.push(source.clone());
        }
    }
    Store::write_setting(tx, alerts::KEY, &serde_json::to_string(&joined)?)?;
    put_state(tx, Kind::Alerts, ALERTS_ID, now.max(record.updated_at + 1), None, Some(&raw))?;
    Ok(joined != own)
}

/// Everything on this computer that travels, as records.
fn local_payload(conn: &Connection) -> Result<Payload> {
    let mut states: HashMap<String, HashMap<String, State>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT updated_at, deleted_at, value, kind, key FROM sync_state")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            states.entry(r.get(3)?).or_default().insert(r.get(4)?, read_state(r)?);
        }
    }
    let mut payload = Payload::default();
    for kind in Kind::ALL {
        let mut known = states.remove(kind.key()).unwrap_or_default();
        let mut records = match kind {
            Kind::Saved => shelf(conn, Shelf::Saved, &known)?,
            Kind::History => shelf(conn, Shelf::History, &known)?,
            Kind::Read => reads(conn)?,
            Kind::Source => {
                let sources = Store::read_custom_sources(conn)?;
                let record = |c: CustomSource| {
                    let state = known.remove(&c.id);
                    let updated = state.as_ref().map_or(c.added_at, |s| s.updated);
                    Some(Record::live(&c.id, updated, source_value(&c, state.and_then(|s| s.value))?))
                };
                sources.into_iter().filter_map(record).collect()
            }
            Kind::Folder => {
                let folders = Store::read_folders(conn)?;
                let record = |f: Folder| {
                    let state = known.remove(&f.id);
                    let updated = state.as_ref().map_or(f.created_at, |s| s.updated);
                    Record::live(&f.id, updated, folder_value(&f, state.and_then(|s| s.value)))
                };
                folders.into_iter().map(record).collect()
            }
            Kind::Alerts => match known.remove(ALERTS_ID) {
                Some(state) => vec![Record::live(ALERTS_ID, state.updated, alerts_value(&Store::read_alerts(conn)?, state.value))],
                None => Vec::new(),
            },
            Kind::Setting => {
                let own: HashMap<&str, Value> = shared_settings(conn)?.into_iter().collect();
                // A preference this app does not have goes back as it came.
                let record = |(key, state): (&String, &State)| {
                    let value = match (own.get(key.as_str()), state.value.clone()) {
                        (Some(value), Some(raw)) if key == FONT_SCALE && text_size(&raw) == text_size(value) => Some(raw),
                        (Some(value), _) => Some(value.clone()),
                        (None, raw) => raw,
                    };
                    (state.deleted.is_none()).then(|| value.map(|v| Record::live(key, state.updated, v))).flatten()
                };
                known.iter().filter_map(record).collect()
            }
        };
        let live: HashSet<String> = records.iter().map(|r| r.id.clone()).collect();
        records.extend(known.iter().filter(|(key, _)| !live.contains(*key)).filter_map(|(key, s)| s.deleted.map(|at| Record::deleted(key, at))));
        payload.set(kind, records);
    }
    Ok(payload)
}

fn shelf(conn: &Connection, shelf: Shelf, states: &HashMap<String, State>) -> Result<Vec<Record>> {
    let limit = if shelf == Shelf::Saved { -1 } else { HISTORY_LIMIT as i64 };
    let mut stmt = conn.prepare_cached("SELECT json, at, content, content_at FROM library WHERE shelf = ?1 ORDER BY at DESC LIMIT ?2")?;
    let mut rows = stmt.query(params![shelf.key(), limit])?;
    let mut records = Vec::new();
    while let Some(r) = rows.next()? {
        let (json, at): (String, i64) = (r.get(0)?, r.get(1)?);
        let Ok(article) = serde_json::from_str::<Article>(&json) else { continue };
        let kept = states.get(&article.id).and_then(|s| s.value.as_ref().map(|v| (s.updated, v)));
        let raw_article = kept.filter(|(updated, _)| *updated == at).and_then(|(_, v)| v.get("article").cloned());
        let Some(value) = raw_article.or_else(|| article_value(&article)) else { continue };
        let mut value = json!({ "article": value });
        let content = r.get::<_, Option<String>>(2)?.filter(|_| shelf == Shelf::Saved).and_then(|json| serde_json::from_str(&json).ok());
        if let Some(mut text) = content.as_ref().and_then(content_value) {
            let read_at = r.get::<_, Option<i64>>(3)?.unwrap_or(at);
            if let Some((_, raw)) = kept.filter(|(_, v)| v.get("contentUpdatedAt").and_then(Value::as_i64) == Some(read_at)) {
                text = raw.get("content").cloned().unwrap_or(text);
                if let Some(version) = raw.get("formatVersion") {
                    text["formatVersion"] = version.clone();
                }
            }
            value["content"] = text;
            value["contentUpdatedAt"] = read_at.into();
        }
        records.push(Record::live(&article.id, at, value));
    }
    Ok(records)
}

fn reads(conn: &Connection) -> Result<Vec<Record>> {
    let mut stmt = conn.prepare_cached(&format!("{READS} ORDER BY 2 DESC, 1 DESC LIMIT {HISTORY_LIMIT}"))?;
    let rows = stmt.query_map([], |r| Ok(Record::live(&r.get::<_, String>(0)?, r.get(1)?, json!({}))))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn text_size(scale: &Value) -> Option<i64> {
    scale.as_f64().filter(|s| s.is_finite()).map(|s| (s.clamp(0.8, 1.6) * TEXT_SIZE).round().clamp(14.0, 28.0) as i64)
}

/// Writes the records that differ, with their own dates: a change received is not a change made.
/// A deletion counts only when it removes something here.
fn apply(tx: &Connection, kind: Kind, merged: &Payload, local: &Payload, now: i64, changes: &mut Changes) -> Result<usize> {
    let known: HashMap<&str, &Record> = local.list(kind).iter().map(|r| (r.id.as_str(), r)).collect();
    let oldest_visit = match kind {
        Kind::History => {
            let (count, oldest): (i64, Option<i64>) = tx.query_row("SELECT COUNT(*), MIN(at) FROM library WHERE shelf = 'history'", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let full = if count >= Shelf::History.cap() { oldest.unwrap_or(0) } else { 0 };
            let cleared = Store::read_setting(tx, HISTORY_CLEARED_KEY)?.and_then(|v| v.parse().ok()).unwrap_or(0);
            full.max(now - HISTORY_WINDOW_MS).max(cleared)
        }
        _ => 0,
    };
    let mut imported = 0;
    for record in merged.list(kind) {
        let existing = known.get(record.id.as_str()).copied();
        if existing == Some(record) {
            continue;
        }
        let written = match record.value.as_ref().filter(|_| !record.is_deleted()) {
            Some(value) => write(tx, kind, record, value, oldest_visit)?,
            None => {
                put_state(tx, kind, &record.id, record.updated_at, Some(record.updated_at), None)?;
                let exists = existing.is_some_and(|r| !r.is_deleted());
                if exists {
                    delete(tx, kind, &record.id)?;
                }
                exists
            }
        };
        imported += usize::from(written);
    }
    if imported > 0 {
        match kind {
            Kind::Saved | Kind::History => changes.library = true,
            Kind::Read => changes.reads = true,
            Kind::Source => changes.sources = true,
            Kind::Folder => changes.folders = true,
            Kind::Alerts => changes.alerts = true,
            Kind::Setting => changes.settings = true,
        }
        if kind == Kind::History {
            Store::trim_shelf(tx, Shelf::History)?;
        }
        if kind == Kind::Read {
            tx.execute(&format!("DELETE FROM read_marks WHERE id NOT IN (SELECT id FROM read_marks ORDER BY read_at DESC, id DESC LIMIT {HISTORY_LIMIT})"), [])?;
        }
    }
    Ok(imported)
}

/// The file comes from outside: only web addresses and ids this app knows are ever stored from it.
/// false when the record stays only in the file.
fn write(tx: &Connection, kind: Kind, record: &Record, value: &Value, oldest_visit: i64) -> Result<bool> {
    let (id, at) = (record.id.as_str(), record.updated_at);
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    match kind {
        Kind::Saved | Kind::History => {
            let is_saved = kind == Kind::Saved;
            let Some(raw) = value.get("article") else { return Ok(false) };
            let Some(article) = article_from(raw).filter(|a| a.id == id && (is_saved || at > oldest_visit)) else { return Ok(false) };
            let content = value.get("content").filter(|_| is_saved);
            let read_at = value.get("contentUpdatedAt").and_then(Value::as_i64).unwrap_or(0);
            // Kept beside the row: only what this app cannot say again in its own words.
            let mut kept = Map::new();
            if article_value(&article).as_ref() != Some(raw) {
                kept.insert("article".into(), raw.clone());
            }
            let own = content.and_then(content_from);
            if let Some(content) = content {
                let mut again = own.as_ref().and_then(content_value).unwrap_or_default();
                if let (Some(version), Some(again)) = (content.get("formatVersion"), again.as_object_mut()) {
                    kept.insert("formatVersion".into(), version.clone());
                    again.insert("formatVersion".into(), version.clone());
                }
                if &again != content {
                    kept.insert("content".into(), content.clone());
                }
                kept.insert("contentUpdatedAt".into(), read_at.into());
            }
            Store::write_library(tx, if is_saved { Shelf::Saved } else { Shelf::History }, &article, at)?;
            if let Some(own) = own {
                Store::write_offline_copy(tx, &article, &own, read_at)?;
            }
            if kept.is_empty() {
                tx.execute("DELETE FROM sync_state WHERE kind = ?1 AND key = ?2", params![kind.key(), id])?;
            } else {
                put_state(tx, kind, id, at, None, Some(&Value::Object(kept)))?;
            }
            return Ok(true);
        }
        Kind::Read => {
            tx.execute("UPDATE articles SET read_at = ?2 WHERE id = ?1", params![id, at])?;
            if tx.changes() == 0 {
                tx.execute("INSERT OR REPLACE INTO read_marks (id, read_at) VALUES (?1, ?2)", params![id, at])?;
            }
            tx.execute("DELETE FROM sync_state WHERE kind = ?1 AND key = ?2", params![kind.key(), id])?;
            return Ok(true);
        }
        Kind::Source => {
            let (feed_url, site_url) = (text("feedURL"), text("siteURL"));
            if value.get("id").and_then(Value::as_str) != Some(id) || !custom::is_custom_id(id) || !is_web(&feed_url) || !is_web(&site_url) {
                return Ok(false);
            }
            let old = Store::read_custom_sources(tx)?.into_iter().find(|c| c.id == id);
            let source = CustomSource {
                id: id.into(),
                name: text("name"),
                feed_url,
                site_url,
                logo: old.as_ref().and_then(|c| c.logo.clone()),
                logo_is_light: old.is_some_and(|c| c.logo_is_light),
                is_wordpress: value.get("isWordPress").and_then(Value::as_bool).unwrap_or(false),
                is_enabled: value.get("isEnabled").and_then(Value::as_bool).unwrap_or(true),
                added_at: value.get("addedAt").and_then(date_from_mac).unwrap_or(at),
            };
            Store::write_custom_source(tx, &source)?;
        }
        Kind::Folder => {
            let list = |key: &str| value.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            let folder = Folder {
                id: id.into(),
                name: text("name"),
                query: text("query"),
                author: value.get("authorFilter").and_then(Value::as_str).map(str::to_string),
                sources: list("sourceIDs"),
                categories: list("categories"),
                created_at: value.get("createdAt").and_then(date_from_mac).unwrap_or(at),
                sort_order: value.get("sortOrder").and_then(Value::as_i64).unwrap_or(0),
            };
            if value.get("id").and_then(Value::as_str) != Some(id) {
                return Ok(false);
            }
            Store::write_folder(tx, &folder)?;
            tx.execute("UPDATE smart_folders SET sort_order = ?2 WHERE id = ?1", params![id, folder.sort_order])?;
        }
        Kind::Alerts => {
            let settings = alerts_from(value, &Store::read_alerts(tx)?);
            Store::write_setting(tx, alerts::KEY, &serde_json::to_string(&settings)?)?;
        }
        Kind::Setting => match id {
            FONT_SCALE => {
                if let Some(size) = text_size(value) {
                    Store::write_setting(tx, "readerSize", &size.to_string())?;
                }
            }
            HIDE_CLICKBAIT => {
                let old = Store::read_setting(tx, "quickFilters")?.and_then(|j| serde_json::from_str::<Value>(&j).ok()).filter(Value::is_object);
                let mut filters = old.unwrap_or_else(|| json!({}));
                filters["clickbait"] = value.clone();
                Store::write_setting(tx, "quickFilters", &filters.to_string())?;
            }
            // Only remembered, so it goes back as it came.
            _ => {
                put_state(tx, kind, id, at, None, Some(value))?;
                return Ok(false);
            }
        },
    }
    put_state(tx, kind, id, at, None, Some(value))?;
    Ok(true)
}

fn delete(tx: &Connection, kind: Kind, id: &str) -> Result<()> {
    match kind {
        Kind::Saved => Store::take_off_shelf(tx, Shelf::Saved, id)?,
        Kind::History => Store::take_off_shelf(tx, Shelf::History, id)?,
        Kind::Read => Store::unmark_read(tx, id)?,
        Kind::Source => Store::remove_custom_source(tx, id)?,
        Kind::Folder => {
            tx.execute("DELETE FROM smart_folders WHERE id = ?1", params![id])?;
        }
        Kind::Alerts | Kind::Setting => {}
    }
    Ok(())
}
