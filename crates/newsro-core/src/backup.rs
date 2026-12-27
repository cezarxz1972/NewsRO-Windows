//! The NewsRO backup file, the same on Windows and Mac (docs/BACKUP-FORMAT.md in the StiriRo
//! repository): one JSON document with the saved articles and their text, own sites, folders,
//! alerts, settings and read marks. A file is checked whole before anything changes.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::alerts::{self, AlertMode, AlertSettings, QuietHours};
use crate::author::normalize_author;
use crate::custom::{self, CustomSource};
use crate::dates::{now_ms, CalendarDay};
use crate::external::article_id;
use crate::folders::Folder;
use crate::maintenance::{AutoClearInterval, StorageLimit};
use crate::model::{Article, Block, Category, ExtractedArticle, ExtractionMethod, Precision, Source};
use crate::store::{Result, Shelf, Store, READS};
use crate::sync::{Kind, ALERTS_ID};
use crate::sync_store::{note_change, write_shared_setting};
use crate::text::{canonical, counted, fold};

pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
const VERSION: i64 = 1;
const READ_LIMIT: usize = 2000;
/// The Reader's normal text size, in pixels.
pub(crate) const TEXT_SIZE: f64 = 19.0;

// ---------- The document ----------

/// ISO 8601 with a time zone in the file, milliseconds in the app.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Date(pub i64);

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let at = Utc.timestamp_millis_opt(self.0).single().unwrap_or_default();
        s.serialize_str(&at.to_rfc3339_opts(SecondsFormat::Millis, true))
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Date, D::Error> {
        let text = String::deserialize(d)?;
        DateTime::parse_from_rfc3339(&text).map(|t| Date(t.timestamp_millis())).map_err(|_| serde::de::Error::custom("dată invalidă"))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backup {
    pub schema_version: i64,
    pub app: String,
    pub exported_at: Date,
    pub platform: String,
    pub settings: Settings,
    pub alerts: Alerts,
    pub custom_sources: Vec<Site>,
    pub saved_articles: Vec<SavedArticle>,
    pub read_history: Vec<ReadMark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_folders: Option<Vec<SmartFolder>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader_font_scale: Option<f64>,
    #[serde(rename = "maxStorageMB", skip_serializing_if = "Option::is_none")]
    pub max_storage_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_clear_interval: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quick_filters: Option<QuickFilters>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickFilters {
    pub hard_news_only: bool,
    pub hide_read: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_clickbait: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alerts {
    pub is_enabled: bool,
    pub keywords: Vec<String>,
    pub watched_sources: Vec<String>,
    pub match_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<Quiet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_check_minutes: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quiet {
    pub start_hour: u32,
    pub end_hour: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Site {
    pub id: String,
    pub name: String,
    #[serde(rename = "feedURL")]
    pub feed_url: String,
    #[serde(rename = "siteURL")]
    pub site_url: String,
    pub is_word_press: bool,
    pub is_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartFolder {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_filter: Option<String>,
    #[serde(rename = "sourceIDs")]
    pub source_ids: Vec<String>,
    pub categories: Vec<String>,
    pub created_at: Date,
    pub sort_order: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadMark {
    pub url: String,
    pub read_at: Date,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedArticle {
    #[serde(rename = "canonicalURL")]
    pub canonical_url: String,
    pub url: String,
    pub source: String,
    pub title: String,
    pub summary: String,
    #[serde(rename = "imageURL", default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_noise: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub published_at: Date,
    pub has_verified_date: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_precision: Option<String>,
    pub saved_at: Date,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Vec<FileBlock>>,
    #[serde(rename = "leadImageURL", default, skip_serializing_if = "Option::is_none")]
    pub lead_image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gallery: Option<Vec<String>>,
}

/// One block of text as a flat object with a `type`; unknown types are skipped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileBlock {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Vec<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

impl FileBlock {
    fn new(block: &Block) -> FileBlock {
        let of = |kind: &str, text: &str| FileBlock { kind: kind.into(), text: Some(text.into()), ..Default::default() };
        match block {
            Block::Paragraph { text } => of("paragraph", text),
            Block::Heading { text } => of("heading", text),
            Block::Quote { text } => of("quote", text),
            Block::ListItem { text } => of("listItem", text),
            Block::Image { url, caption } => FileBlock { kind: "image".into(), url: Some(url.clone()), caption: caption.clone(), ..Default::default() },
            Block::Table { headers, rows } => FileBlock { kind: "table".into(), headers: Some(headers.clone()), rows: Some(rows.clone()), ..Default::default() },
            Block::Callout { title, lines } => FileBlock { kind: "callout".into(), title: title.clone(), lines: Some(lines.clone()), ..Default::default() },
            Block::EmbedCard { platform, title, excerpt, url } => FileBlock {
                kind: "embedCard".into(),
                platform: serde_json::to_value(platform).ok().and_then(|v| v.as_str().map(str::to_string)),
                title: Some(title.clone()),
                excerpt: Some(excerpt.clone()),
                url: Some(url.clone()),
                ..Default::default()
            },
        }
    }

    /// A table without rows, an empty box or a post without an address is no block at all.
    pub(crate) fn blocks(self) -> Vec<Block> {
        let text = |t: String| if t.trim().is_empty() { None } else { Some(t) };
        match self.kind.as_str() {
            "paragraph" => self.text.and_then(text).map(|text| Block::Paragraph { text }).into_iter().collect(),
            "heading" => self.text.and_then(text).map(|text| Block::Heading { text }).into_iter().collect(),
            "quote" => self.text.and_then(text).map(|text| Block::Quote { text }).into_iter().collect(),
            "listItem" => self.text.and_then(text).map(|text| Block::ListItem { text }).into_iter().collect(),
            "image" => self.url.filter(|u| is_web(u)).map(|url| Block::Image { url, caption: self.caption }).into_iter().collect(),
            "table" => {
                let mut rows = self.rows.unwrap_or_default();
                let headers = self.headers.unwrap_or_default();
                // Every row as wide as the widest: the Reader counts on it.
                let width = rows.iter().map(Vec::len).chain([headers.len()]).max().unwrap_or(0);
                rows.iter_mut().for_each(|r| r.resize(width, String::new()));
                (width > 0 && !rows.is_empty()).then_some(Block::Table { headers, rows }).into_iter().collect()
            }
            "callout" => {
                let lines: Vec<String> = self.lines.unwrap_or_default().into_iter().filter_map(text).collect();
                (!lines.is_empty()).then_some(Block::Callout { title: self.title.and_then(text), lines }).into_iter().collect()
            }
            "embedCard" => {
                let platform = self.platform.and_then(|p| serde_json::from_value(p.into()).ok());
                let url = self.url.filter(|u| is_web(u));
                let (title, excerpt) = (self.title.unwrap_or_default(), self.excerpt.unwrap_or_default());
                platform.zip(url).map(|(platform, url)| Block::EmbedCard { platform, title, excerpt, url }).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }
}

pub(crate) fn is_web(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
}

impl SavedArticle {
    fn is_valid(&self) -> bool {
        is_web(&self.url) && !self.title.trim().is_empty() && (Source::from_id(&self.source).is_some() || is_site_id(&self.source))
    }

    fn article(&self, ids: &HashMap<String, String>) -> Option<Article> {
        let id = ids.get(&self.source).unwrap_or(&self.source).to_lowercase();
        let precision = match self.date_precision.as_deref() {
            _ if !self.has_verified_date => Precision::Unknown,
            Some("unknown") => Precision::Unknown,
            Some("day") => Precision::Day,
            Some("minute") => Precision::Minute,
            _ => Precision::Second,
        };
        Some(Article {
            id: article_id(&self.url),
            source: Source::from_id(&id)?,
            title: self.title.clone(),
            summary: self.summary.clone(),
            url: self.url.clone(),
            image_url: self.image_url.clone().filter(|u| is_web(u)),
            published_at: self.published_at.0,
            category: Category::from_id(&self.category),
            is_noise: self.is_noise.unwrap_or(false),
            author: self.author.as_deref().and_then(normalize_author),
            video: crate::parse::has_video_hint(&self.url, &self.title),
            precision: Some(precision),
            previous_title: None,
            previous_summary: None,
            content_updated_at: None,
            outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        })
    }

    fn content(&self, article: &Article) -> Option<ExtractedArticle> {
        let mut blocks: Vec<Block> = self.blocks.clone().unwrap_or_default().into_iter().flat_map(FileBlock::blocks).collect();
        if blocks.is_empty() {
            blocks = self.body_text.as_deref().unwrap_or("").lines().filter(|l| !l.trim().is_empty()).map(|l| Block::Paragraph { text: l.trim().into() }).collect();
        }
        (!blocks.is_empty()).then(|| ExtractedArticle {
            title: self.title.clone(),
            author: article.author.clone(),
            published_at: self.has_verified_date.then_some(self.published_at.0),
            lead_image: self.lead_image_url.clone().filter(|u| is_web(u)).or_else(|| article.image_url.clone()),
            blocks,
            gallery: self.gallery.clone().unwrap_or_default().into_iter().filter(|u| is_web(u)).collect(),
            video: None,
            method: ExtractionMethod::SourceRules,
            published_precision: article.precision.filter(|_| self.has_verified_date),
            archived_copy_url: None,
        })
    }
}

/// The format allows capital letters in an id; NewsRO for Windows does not use them.
fn is_site_id(id: &str) -> bool {
    id.len() <= 80 && id.strip_prefix("custom:").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

impl Site {
    fn is_valid(&self) -> bool {
        is_site_id(&self.id) && !self.name.trim().is_empty() && is_web(&self.feed_url) && is_web(&self.site_url)
    }
}

/// "NewsRO-Backup-2026-12-20.json".
pub fn file_name(now: i64) -> String {
    format!("NewsRO-Backup-{}.json", CalendarDay::containing(now).iso())
}

impl Backup {
    pub fn encode(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Reads and checks a whole file; the error is a sentence for the user.
    pub fn decode(bytes: &[u8]) -> std::result::Result<Backup, String> {
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Fișierul este prea mare pentru un backup NewsRO.".into());
        }
        // Some Windows editors add a byte-order mark.
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let root: Value = serde_json::from_slice(bytes).map_err(|_| "Fișierul nu este un document JSON valid.")?;
        let version = root.get("schemaVersion").and_then(Value::as_i64);
        let Some(version) = version.filter(|_| root.get("app").and_then(Value::as_str) == Some("NewsRO")) else {
            return Err("Fișierul nu este un backup NewsRO.".into());
        };
        if version > VERSION {
            return Err(format!("Backupul este făcut cu o versiune mai nouă a aplicației (format {version}). Actualizează NewsRO și încearcă din nou."));
        }
        let damaged = |detail: String| format!("Backupul este deteriorat: {detail}.");
        if version < 1 {
            return Err(damaged("versiune de format necunoscută".into()));
        }
        let backup: Backup = serde_json::from_value(root).map_err(|e| {
            let text = e.to_string();
            let field = text.strip_prefix("missing field `").and_then(|t| t.split('`').next());
            damaged(field.map_or_else(|| "un câmp nu este valid".into(), |f| format!("lipsește câmpul „{f}”")))
        })?;
        if let Some(bad) = backup.custom_sources.iter().find(|s| !s.is_valid()) {
            return Err(damaged(format!("sursa „{}” nu este validă", bad.name)));
        }
        if let Some(bad) = backup.saved_articles.iter().find(|a| !a.is_valid()) {
            return Err(damaged(format!("articolul „{}” nu este valid", bad.title)));
        }
        Ok(backup)
    }

    /// "14 articole salvate, 3 site-uri proprii, 6 cuvinte urmărite, 820 de articole citite, setări".
    pub fn contents(&self) -> String {
        [
            (self.saved_articles.len(), "articol salvat", "articole salvate"),
            (self.custom_sources.len(), "site propriu", "site-uri proprii"),
            (self.smart_folders.as_ref().map_or(0, Vec::len), "dosar", "dosare"),
            (self.alerts.keywords.len(), "cuvânt urmărit", "cuvinte urmărite"),
            (self.read_history.len(), "articol citit", "articole citite"),
        ]
        .into_iter()
        .filter(|(n, _, _)| *n > 0)
        .map(|(n, one, many)| counted(n, one, many))
        .chain(["setări".to_string()])
        .collect::<Vec<_>>()
        .join(", ")
    }
}

// ---------- Export and import ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Adds what is missing; nothing already here changes.
    Merge,
    /// Also takes the settings, the alert rules, the sites and the folders of the file. Saved
    /// articles and read marks are still only added to.
    ReplaceSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub saved_added: usize,
    /// Saved here already; a missing offline text is still filled in.
    pub saved_kept: usize,
    pub sources_added: usize,
    pub folders_added: usize,
    pub reads_added: usize,
}

impl Imported {
    pub fn summary(&self) -> String {
        let mut parts = vec![
            counted(self.saved_added, "articol salvat nou", "articole salvate noi"),
            counted(self.sources_added, "site nou", "site-uri noi"),
            counted(self.reads_added, "marcaj de citire", "marcaje de citire"),
        ];
        if self.folders_added > 0 {
            parts.push(counted(self.folders_added, "dosar nou", "dosare noi"));
        }
        if self.saved_kept > 0 {
            parts.push(counted(self.saved_kept, "articol era deja salvat", "articole erau deja salvate"));
        }
        format!("Import reușit: {}.", parts.join(", "))
    }
}

fn mode_id(mode: AlertMode) -> &'static str {
    match mode {
        AlertMode::KeywordOrSource => "keywordOrSource",
        AlertMode::KeywordInSources => "keywordInSources",
    }
}

impl Store {
    pub fn backup(&self, now: i64) -> Result<Backup> {
        let alerts = self.alert_settings();
        let number = |key: &str| self.setting(key).ok().flatten().and_then(|v| v.parse::<f64>().ok());
        let settings = Settings {
            reader_font_scale: number("readerSize").map(|px| (px / TEXT_SIZE).clamp(0.8, 1.6)),
            max_storage_mb: number("storageLimitMb").map(|mb| mb as u64),
            auto_clear_interval: self.setting("cleanupInterval")?,
            quick_filters: self.setting("quickFilters")?.and_then(|j| serde_json::from_str::<Value>(&j).ok()).map(|v| {
                let on = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
                QuickFilters { hard_news_only: on("hardNews"), hide_read: on("hideRead"), hide_clickbait: Some(on("clickbait")) }
            }),
        };
        let mut saved_articles = Vec::new();
        for (a, at) in self.list_with_time(Shelf::Saved)? {
            let content = self.offline_copy(&a.id)?;
            let author = self.author(&a.id)?.flatten().or_else(|| a.author.clone());
            let precision = a.precision.unwrap_or(Precision::Second);
            saved_articles.push(SavedArticle {
                canonical_url: a.id.clone(),
                source: a.source.id().into(),
                title: a.title,
                summary: a.summary,
                image_url: a.image_url,
                category: a.category.id().into(),
                is_noise: Some(a.is_noise),
                author,
                published_at: Date(a.published_at),
                has_verified_date: precision != Precision::Unknown,
                date_precision: serde_json::to_value(precision)?.as_str().map(str::to_string),
                saved_at: Date(at),
                body_text: content.as_ref().map(|c| c.blocks.iter().flat_map(Block::text_parts).collect::<Vec<_>>().join("\n")),
                blocks: content.as_ref().map(|c| c.blocks.iter().map(FileBlock::new).collect()),
                lead_image_url: content.as_ref().and_then(|c| c.lead_image.clone()),
                gallery: content.map(|c| c.gallery),
                url: a.url,
            });
        }
        let read_history = {
            let conn = self.conn();
            let mut stmt = conn.prepare(&format!("{READS} ORDER BY 2 DESC LIMIT ?1"))?;
            let rows = stmt.query_map(params![READ_LIMIT as i64], |r| Ok(ReadMark { url: r.get(0)?, read_at: Date(r.get(1)?) }))?;
            rows.flatten().collect()
        };
        Ok(Backup {
            schema_version: VERSION,
            app: "NewsRO".into(),
            exported_at: Date(now),
            platform: "windows".into(),
            settings,
            alerts: Alerts {
                is_enabled: alerts.is_enabled,
                keywords: alerts.keywords,
                watched_sources: alerts.sources,
                match_mode: mode_id(alerts.mode).into(),
                quiet_hours: alerts.quiet.map(|q| Quiet { start_hour: q.start, end_hour: q.end }),
                // The Mac app knows 0, 15 and 30.
                background_check_minutes: Some(alerts.background_minutes.min(30)),
            },
            custom_sources: self
                .custom_sources()?
                .into_iter()
                .map(|c| Site { id: c.id, name: c.name, feed_url: c.feed_url, site_url: c.site_url, is_word_press: c.is_wordpress, is_enabled: c.is_enabled })
                .collect(),
            saved_articles,
            read_history,
            smart_folders: Some(
                self.folders()?
                    .into_iter()
                    .map(|f| SmartFolder {
                        id: f.id,
                        name: f.name,
                        icon: "folder".into(),
                        query: f.query,
                        author_filter: f.author,
                        source_ids: f.sources,
                        categories: f.categories,
                        created_at: Date(f.created_at),
                        sort_order: f.sort_order,
                    })
                    .collect(),
            ),
        })
    }

    /// Applies a checked file in one transaction: all of it or nothing. It is a change made by
    /// the person, so it outlives deletions made before it on every synced computer.
    pub fn import_backup(&self, backup: &Backup, mode: Mode, now: i64) -> Result<Imported> {
        let (sites, folders, current) = (self.custom_sources()?, self.folders()?, self.alert_settings());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut done = Imported::default();
        let ids = import_sites(&tx, &backup.custom_sources, sites, mode, now, &mut done)?;
        for item in &backup.saved_articles {
            import_saved(&tx, item, &ids, now, &mut done)?;
        }
        for mark in backup.read_history.iter().take(READ_LIMIT).filter(|m| is_web(&m.url)) {
            import_read(&tx, mark, now, &mut done)?;
        }
        import_folders(&tx, backup.smart_folders.as_deref().unwrap_or(&[]), folders, &ids, mode, now, &mut done)?;
        let rules = merged_alerts(&backup.alerts, current.clone(), &ids, mode);
        if rules != current {
            Self::write_setting(&tx, alerts::KEY, &serde_json::to_string(&rules)?)?;
            note_change(&tx, Kind::Alerts, ALERTS_ID, now)?;
        }
        if mode == Mode::ReplaceSettings {
            import_settings(&tx, &backup.settings, now)?;
        }
        tx.commit()?;
        drop(conn);
        self.changed_by_person();
        Ok(done)
    }
}

/// Backup site id → id on this computer: a feed already added keeps its local id.
fn import_sites(tx: &Connection, sites: &[Site], mut local: Vec<CustomSource>, mode: Mode, now: i64, done: &mut Imported) -> Result<HashMap<String, String>> {
    let mut ids = HashMap::new();
    for (offset, s) in sites.iter().enumerate() {
        let key = custom::feed_key(&s.feed_url);
        let name: String = s.name.trim().chars().take(60).collect();
        if let Some(known) = local.iter_mut().find(|c| custom::feed_key(&c.feed_url) == key) {
            ids.insert(s.id.clone(), known.id.clone());
            if mode == Mode::ReplaceSettings {
                (known.name, known.is_wordpress, known.is_enabled) = (name, s.is_word_press, s.is_enabled);
                Store::write_custom_source(tx, known)?;
                note_change(tx, Kind::Source, &known.id, now)?;
            }
            continue;
        }
        let free = custom::is_custom_id(&s.id) && !local.iter().any(|c| c.id == s.id);
        let site = CustomSource {
            id: if free { s.id.clone() } else { custom::make_id(&s.site_url, &local) },
            name,
            feed_url: s.feed_url.clone(),
            site_url: s.site_url.clone(),
            logo: None,
            logo_is_light: false,
            is_wordpress: s.is_word_press,
            is_enabled: s.is_enabled,
            // A moment apart, so the order of the file is kept in the sidebar.
            added_at: now + offset as i64,
        };
        ids.insert(s.id.clone(), site.id.clone());
        Store::write_custom_source(tx, &site)?;
        note_change(tx, Kind::Source, &site.id, now)?;
        local.push(site);
        done.sources_added += 1;
    }
    Ok(ids)
}

fn import_saved(tx: &Connection, item: &SavedArticle, ids: &HashMap<String, String>, now: i64, done: &mut Imported) -> Result<()> {
    let Some(a) = item.article(ids) else { return Ok(()) };
    let saved_at = item.saved_at.0.min(now);
    let has_text: Option<bool> = tx.query_row("SELECT content IS NOT NULL FROM library WHERE shelf = 'saved' AND id = ?1", params![a.id], |r| r.get(0)).optional()?;
    if has_text.is_none() {
        Store::write_library(tx, Shelf::Saved, &a, saved_at)?;
        note_change(tx, Kind::Saved, &a.id, saved_at)?;
        done.saved_added += 1;
    } else {
        done.saved_kept += 1;
    }
    match item.content(&a) {
        Some(content) if has_text != Some(true) => Store::write_offline_copy(tx, &a, &content, saved_at),
        _ => Ok(()),
    }
}

/// A mark for an article not in this archive waits aside, so it is already read when it arrives.
fn import_read(tx: &Connection, mark: &ReadMark, now: i64, done: &mut Imported) -> Result<()> {
    let at = mark.read_at.0.min(now);
    let known = |id: &str| tx.query_row("SELECT read_at FROM articles WHERE id = ?1", params![id], |r| r.get::<_, Option<i64>>(0)).optional();
    let mut id = canonical(&mark.url);
    let mut row = known(&id)?;
    if row.is_none() {
        id = article_id(&mark.url);
        row = known(&id)?;
    }
    let added = match row {
        Some(Some(_)) => 0,
        Some(None) => tx.execute("UPDATE articles SET read_at = ?2 WHERE id = ?1", params![id, at])?,
        None => tx.execute("INSERT OR IGNORE INTO read_marks (id, read_at) VALUES (?1, ?2)", params![id, at])?,
    };
    if added > 0 {
        note_change(tx, Kind::Read, &id, at)?;
        done.reads_added += added;
    }
    Ok(())
}

fn import_folders(tx: &Connection, folders: &[SmartFolder], mut local: Vec<Folder>, ids: &HashMap<String, String>, mode: Mode, now: i64, done: &mut Imported) -> Result<()> {
    let sorted = |list: &[String]| {
        let mut list = list.to_vec();
        list.sort();
        list
    };
    for f in folders {
        let mut folder = Folder {
            id: f.id.clone(),
            name: f.name.trim().to_string(),
            query: f.query.trim().to_string(),
            author: f.author_filter.clone().filter(|a| !a.trim().is_empty()),
            sources: f.source_ids.iter().map(|s| ids.get(s).unwrap_or(s).clone()).collect(),
            categories: f.categories.clone(),
            created_at: f.created_at.0.min(now),
            sort_order: f.sort_order,
        };
        if folder.id.is_empty() || folder.is_empty() {
            continue;
        }
        if let Some(known) = local.iter().find(|k| k.id == folder.id) {
            if mode == Mode::Merge {
                continue;
            }
            folder.sort_order = known.sort_order;
        } else {
            // The same folder made by hand on both computers.
            let same = |k: &Folder| k.name == folder.name && k.query == folder.query && k.author == folder.author && sorted(&k.sources) == sorted(&folder.sources) && sorted(&k.categories) == sorted(&folder.categories);
            if local.iter().any(same) {
                continue;
            }
            folder.sort_order = local.iter().map(|k| k.sort_order).max().unwrap_or(-1) + 1;
            done.folders_added += 1;
        }
        Store::write_folder(tx, &folder)?;
        note_change(tx, Kind::Folder, &folder.id, now)?;
        local.push(folder);
    }
    Ok(())
}

/// The main switch stays as it is on this computer.
fn merged_alerts(file: &Alerts, mut current: AlertSettings, ids: &HashMap<String, String>, mode: Mode) -> AlertSettings {
    let watched: Vec<String> = file.watched_sources.iter().map(|s| ids.get(s).unwrap_or(s).clone()).filter(|s| Source::from_id(s).is_some()).collect();
    if mode == Mode::ReplaceSettings {
        current.keywords = file.keywords.clone();
        current.sources = watched;
        current.mode = if file.match_mode == mode_id(AlertMode::KeywordInSources) { AlertMode::KeywordInSources } else { AlertMode::KeywordOrSource };
        current.quiet = file.quiet_hours.filter(|q| q.start_hour < 24 && q.end_hour < 24).map(|q| QuietHours { start: q.start_hour, end: q.end_hour });
        // "La o oră" is written as 30, the longest the Mac app knows.
        current.background_minutes = file.background_check_minutes.filter(|m| *m != 30 || current.background_minutes < 30).unwrap_or(current.background_minutes);
    } else {
        current.keywords.extend(file.keywords.iter().cloned());
        let known: HashSet<String> = current.sources.iter().cloned().collect();
        current.sources.extend(watched.into_iter().filter(|s| !known.contains(s)));
    }
    let mut seen = HashSet::new();
    current.keywords.retain(|k| !fold(k).is_empty() && seen.insert(fold(k)));
    let previous = current.clone();
    current.cleaned(&previous, now_ms())
}

fn import_settings(tx: &Connection, s: &Settings, now: i64) -> Result<()> {
    if let Some(scale) = s.reader_font_scale.filter(|s| s.is_finite()) {
        write_shared_setting(tx, "readerSize", &((scale * TEXT_SIZE).round().clamp(14.0, 28.0) as i64).to_string(), now)?;
    }
    if let Some(mb) = s.max_storage_mb {
        Store::write_setting(tx, "storageLimitMb", &StorageLimit::from_mb(mb).mb().to_string())?;
    }
    if let Some(interval) = &s.auto_clear_interval {
        Store::write_setting(tx, "cleanupInterval", AutoClearInterval::from_id(interval).id())?;
    }
    if let Some(q) = s.quick_filters {
        let filters = serde_json::json!({ "hardNews": q.hard_news_only, "hideRead": q.hide_read, "clickbait": q.hide_clickbait.unwrap_or(false) });
        write_shared_setting(tx, "quickFilters", &filters.to_string(), now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;

    /// Written the way the Mac app writes it, with fields this app does not know.
    const FROM_MAC: &str = r##"{
      "alerts": { "isEnabled": true, "keywords": ["buget", "Autostrada"], "matchMode": "keywordInSources", "watchedSources": ["custom:Alt-ro"], "quietHours": { "startHour": 23, "endHour": 7 }, "backgroundCheckMinutes": 15 },
      "app": "NewsRO",
      "customSources": [ { "accentHex": "#112233", "feedURL": "https://www.alt.ro/feed", "id": "custom:Alt-ro", "isEnabled": true, "isWordPress": true, "name": "Alt", "siteURL": "https://www.alt.ro/" } ],
      "exportedAt": "2026-12-20T12:00:00.123456Z",
      "platform": "macos",
      "readHistory": [ { "readAt": "2026-12-20T12:00:00+02:00", "url": "https://digi24.ro/citit" } ],
      "savedArticles": [ {
        "blocks": [ { "type": "paragraph", "text": "Un paragraf despre pensii." }, { "type": "table", "headers": ["An", "Sumă"], "rows": [["2026", "10"]] }, { "type": "viitor", "x": 1 } ],
        "canonicalURL": "https://alt.ro/a", "category": "economie", "datePrecision": "minute", "hasVerifiedDate": true, "publishedAt": "2026-12-19T08:00:00.000Z",
        "savedAt": "2026-12-19T09:00:00.000Z", "source": "custom:Alt-ro", "summary": "S", "title": "Pensiile cresc", "url": "https://www.alt.ro/a/" },
        { "bodyText": "Text de departe.\nAl doilea rând.", "canonicalURL": "https://nytimes.com/x?id=1", "category": "nu-exista", "hasVerifiedDate": false, "publishedAt": "2026-12-19T08:00:00Z",
        "savedAt": "2026-12-19T10:00:00Z", "source": "web:nytimes.com", "summary": "", "title": "Far", "url": "https://www.nytimes.com/x?id=1" } ],
      "schemaVersion": 1,
      "settings": { "readerFontScale": 1.2, "theme": "dark", "maxStorageMB": 100, "quickFilters": { "hardNewsOnly": true, "hideRead": false } },
      "smartFolders": [ { "categories": [], "createdAt": "2026-12-01T00:00:00Z", "icon": "star", "id": "F1", "name": "Pensii", "query": "pensii", "sortOrder": 4, "sourceIDs": ["custom:Alt-ro"] } ]
    }"##;

    #[test]
    fn a_mac_backup_is_restored_and_searchable() {
        let store = Store::in_memory().unwrap();
        let backup = Backup::decode(FROM_MAC.as_bytes()).unwrap();
        assert_eq!(backup.contents(), "2 articole salvate, 1 site propriu, 1 dosar, 2 cuvinte urmărite, 1 articol citit, setări");
        let now = now_ms();
        let done = store.import_backup(&backup, Mode::ReplaceSettings, now).unwrap();
        assert_eq!(done, Imported { saved_added: 2, saved_kept: 0, sources_added: 1, folders_added: 1, reads_added: 1 });
        let saved = store.list(Shelf::Saved).unwrap();
        assert_eq!(saved.iter().map(|a| (a.id.as_str(), a.source.id())).collect::<Vec<_>>(), [("https://nytimes.com/x?id=1", "web:nytimes.com"), ("https://alt.ro/a", "custom:alt-ro")]);
        assert_eq!(saved[0].precision, Some(Precision::Unknown));
        let copy = store.offline_copy("https://alt.ro/a").unwrap().unwrap();
        let row = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        assert_eq!(copy.blocks, [Block::Paragraph { text: "Un paragraf despre pensii.".into() }, Block::Table { headers: row("An", "Sumă"), rows: vec![row("2026", "10")] }]);
        assert_eq!(store.search("departe rand", Default::default(), &[], 10, 0).unwrap().len(), 1);
        let folder = &store.folders().unwrap()[0];
        assert_eq!(folder.sources, ["custom:alt-ro"]);
        assert_eq!(store.folder_count(folder).unwrap(), 1, "found through the text of the article");
        let alerts = store.alert_settings();
        assert!(!alerts.is_enabled, "the switch stays as it was here");
        assert_eq!((alerts.sources, alerts.mode, alerts.background_minutes), (vec!["custom:alt-ro".to_string()], AlertMode::KeywordInSources, 15));
        assert_eq!(store.setting("readerSize").unwrap().as_deref(), Some("23"));
        assert!(store.read_ids(10).unwrap().contains("https://digi24.ro/citit"));
        store.set_read("https://digi24.ro/citit", false, now).unwrap();
        assert!(store.read_ids(10).unwrap().is_empty());

        // Again: nothing new, nothing lost.
        let again = store.import_backup(&backup, Mode::Merge, now).unwrap();
        assert_eq!((again.saved_added, again.saved_kept, again.sources_added, again.folders_added), (0, 2, 0, 0));
    }

    #[test]
    fn a_round_trip_keeps_everything() {
        let (a, b) = (Store::in_memory().unwrap(), Store::in_memory().unwrap());
        let mut article = sample("Un articol salvat", Source::Hotnews, 1_766_000_000_000);
        article.author = Some("Ana Pop".into());
        a.upsert_articles(std::slice::from_mut(&mut article)).unwrap();
        a.set_read(&article.id, true, 1_766_000_001_000).unwrap();
        a.add(Shelf::Saved, &article, 1_766_000_002_000).unwrap();
        let content = ExtractedArticle {
            title: article.title.clone(),
            author: article.author.clone(),
            published_at: Some(article.published_at),
            lead_image: None,
            blocks: vec![Block::Heading { text: "Titlu mic".into() }, Block::Paragraph { text: "Textul.".into() }, Block::Image { url: "https://a.ro/i.jpg".into(), caption: None }],
            gallery: vec![],
            video: None,
            method: ExtractionMethod::SourceRules,
            published_precision: article.precision,
            archived_copy_url: None,
        };
        a.save_content(&article.id, &content).unwrap();
        a.put_folder(Folder { query: "buget".into(), ..Default::default() }, 5).unwrap();
        let file = a.backup(1_766_000_003_000).unwrap();
        let text = file.encode().unwrap();
        assert!(text.contains("\"canonicalURL\"") && text.contains("\"exportedAt\": \"2025-12-17T") && text.contains("\"sourceIDs\""));
        b.import_backup(&Backup::decode(text.as_bytes()).unwrap(), Mode::Merge, now_ms()).unwrap();
        assert_eq!(b.offline_copy(&article.id).unwrap().unwrap(), content);
        let mut back = b.backup(1_766_000_003_000).unwrap();
        back.settings = file.settings.clone();
        assert_eq!(back, file);
    }

    #[test]
    fn wrong_files_are_refused_with_a_reason() {
        let refuse = |text: &str, part: &str| {
            let e = Backup::decode(text.as_bytes()).unwrap_err();
            assert!(e.contains(part), "{e}");
        };
        refuse("salut", "JSON");
        refuse(r#"{"app":"Altceva","schemaVersion":1}"#, "nu este un backup NewsRO");
        refuse(r#"{"app":"NewsRO","schemaVersion":9}"#, "versiune mai nouă");
        refuse(r#"{"app":"NewsRO","schemaVersion":1}"#, "lipsește câmpul „exportedAt”");
        refuse(&FROM_MAC.replace("https://www.alt.ro/a/", "file:///c:/x"), "articolul „Pensiile cresc” nu este valid");
        refuse(&FROM_MAC.replace("2026-12-19T09:00:00.000Z", "ieri"), "un câmp nu este valid");
        assert!(Backup::decode(format!("\u{feff}{FROM_MAC}").as_bytes()).is_ok());
    }
}
