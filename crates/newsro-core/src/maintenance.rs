//! `CacheMaintenanceService`: keeps NewsRO's disk footprint bounded — image thumbnails (25 MB,
//! 3-day TTL), transient WebView2 caches, the search database (cap, rolling unsaved bodies, WAL
//! truncation, incremental vacuum) and stale temporary files. Saved articles, custom logos,
//! custom sources, alert rules and settings are never deleted.
//!
//! It never runs on a timer: only piggy-backed on launch (deferred by the caller, +5 s, low
//! priority) and on window hide / close, so there are no wakeups and no idle drain. On Battery
//! Saver it is skipped unless storage is well over the cap (> 120 %).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::service::{SITEMAP_FOLDER, THUMBNAIL_FOLDER};
use crate::side_index::INDEX_FOLDER;
use crate::store::{IndexStats, Store};

pub const KEY_INTERVAL: &str = "cleanupInterval";
pub const KEY_LIMIT: &str = "storageLimitMb";
pub const KEY_LAST_RUN: &str = "lastCacheCleanupAt";

/// "Curățare automată cache".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoClearInterval {
    Daily,
    #[default]
    Every3Days,
    Weekly,
    Manual,
}

impl AutoClearInterval {
    pub fn label(self) -> &'static str {
        match self {
            AutoClearInterval::Daily => "Zilnic",
            AutoClearInterval::Every3Days => "La 3 zile",
            AutoClearInterval::Weekly => "Săptămânal",
            AutoClearInterval::Manual => "Doar manual",
        }
    }

    /// None = never on a schedule (the storage cap still applies).
    pub fn millis(self) -> Option<i64> {
        const DAY: i64 = 24 * 3600 * 1000;
        match self {
            AutoClearInterval::Daily => Some(DAY),
            AutoClearInterval::Every3Days => Some(3 * DAY),
            AutoClearInterval::Weekly => Some(7 * DAY),
            AutoClearInterval::Manual => None,
        }
    }

    pub fn from_id(id: &str) -> AutoClearInterval {
        match id {
            "daily" => AutoClearInterval::Daily,
            "weekly" => AutoClearInterval::Weekly,
            "manual" => AutoClearInterval::Manual,
            _ => AutoClearInterval::Every3Days,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            AutoClearInterval::Daily => "daily",
            AutoClearInterval::Every3Days => "every3Days",
            AutoClearInterval::Weekly => "weekly",
            AutoClearInterval::Manual => "manual",
        }
    }
}

/// "Limită maximă storage": everything NewsRO keeps on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageLimit {
    Mb40,
    #[default]
    Mb60,
    Mb100,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBudget {
    pub total_bytes: u64,
    pub database_bytes: u64,
    pub image_bytes: u64,
}

const MB: u64 = 1024 * 1024;
/// Thumbnails not used for 3 days are deleted.
pub const IMAGE_TTL_MS: i64 = 3 * 24 * 3600 * 1000;

impl StorageLimit {
    pub fn mb(self) -> u64 {
        match self {
            StorageLimit::Mb40 => 40,
            StorageLimit::Mb60 => 60,
            StorageLimit::Mb100 => 100,
        }
    }

    pub fn from_mb(mb: u64) -> StorageLimit {
        match mb {
            40 => StorageLimit::Mb40,
            100 => StorageLimit::Mb100,
            _ => StorageLimit::Mb60,
        }
    }

    /// The database gets 35 of 60 MB (the default); images at most 25 MB; the rest is web cache.
    pub fn budget(self) -> StorageBudget {
        let total = self.mb() * MB;
        let database = self.mb() * 35 / 60 * MB;
        StorageBudget { total_bytes: total, database_bytes: database, image_bytes: (25 * MB).min(total - database) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Launch,
    /// Window hidden, minimized or closed.
    Hide,
    Manual,
}

/// Whether an automatic cleanup is due.
pub fn should_run(trigger: Trigger, interval: AutoClearInterval, last_run: Option<i64>, now: i64, usage: u64, cap: u64, battery_saver: bool) -> bool {
    if trigger == Trigger::Manual {
        return true;
    }
    // Battery Saver: only an emergency (well over the cap) is worth the disk work.
    if battery_saver && (usage as f64) <= (cap as f64) * 1.2 {
        return false;
    }
    if usage > cap {
        return true;
    }
    let Some(every) = interval.millis() else { return false };
    match last_run {
        None => true,
        Some(last) => now - last >= every,
    }
}

// ---------- Directory helpers ----------

fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, i64)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        if meta.is_dir() {
            walk(&e.path(), out);
        } else {
            out.push((e.path(), meta.len(), mtime_ms(&meta)));
        }
    }
}

pub fn dir_bytes(dir: &Path) -> u64 {
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.iter().map(|f| f.1).sum()
}

/// LRU + TTL eviction by modification time; returns the number of files removed.
pub fn evict_dir(dir: &Path, max_bytes: u64, ttl_ms: Option<i64>, now: i64) -> usize {
    let mut files = Vec::new();
    walk(dir, &mut files);
    let mut removed = 0;
    files.retain(|(path, _, mtime)| {
        if ttl_ms.is_some_and(|ttl| now - mtime > ttl) && fs::remove_file(path).is_ok() {
            removed += 1;
            return false;
        }
        true
    });
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.2);
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total -= len;
            removed += 1;
        }
    }
    removed
}

/// Empties a directory but keeps the directory itself.
pub fn clear_dir(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
    }
}

/// Removes loose files in `root` (not in the `keep` sub-folders) untouched for `older_than_ms`.
pub fn remove_stale(root: &Path, keep: &[&str], older_than_ms: i64, now: i64) -> usize {
    let Ok(entries) = fs::read_dir(root) else { return 0 };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(meta) = e.metadata() else { continue };
        if keep.contains(&name.as_str()) || now - mtime_ms(&meta) <= older_than_ms {
            continue;
        }
        let ok = if meta.is_dir() { fs::remove_dir_all(e.path()).is_ok() } else { fs::remove_file(e.path()).is_ok() };
        if ok {
            removed += 1;
        }
    }
    removed
}

// ---------- Service ----------

/// Storage breakdown for Settings › Stocare & Curățare automată.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    pub database_bytes: u64,
    pub index: IndexStats,
    pub image_bytes: u64,
    pub web_bytes: u64,
    /// Archive listings kept so that a repeated search asks the outlets less.
    pub archive_bytes: u64,
    pub total_bytes: u64,
    pub last_cleanup: Option<i64>,
    pub limit_mb: u64,
    pub interval: AutoClearInterval,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceReport {
    pub ran_at: i64,
    pub images_removed: usize,
    pub bodies_stripped: usize,
    pub rows_deleted: usize,
    pub stale_files_removed: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub struct CacheMaintenanceService {
    store: Arc<Store>,
    images: Option<PathBuf>,
    web: Vec<PathBuf>,
    /// The app's cache folder; the thumbnails and the archive listings live inside it.
    cache_root: Option<PathBuf>,
    running: AtomicBool,
}

impl CacheMaintenanceService {
    pub fn new(store: Arc<Store>, images: Option<PathBuf>, web: Vec<PathBuf>, cache_root: Option<PathBuf>) -> CacheMaintenanceService {
        CacheMaintenanceService { store, images, web, cache_root, running: AtomicBool::new(false) }
    }

    fn sitemaps(&self) -> Option<PathBuf> {
        self.cache_root.as_ref().map(|root| root.join(SITEMAP_FOLDER))
    }

    pub fn interval(&self) -> AutoClearInterval {
        AutoClearInterval::from_id(&self.store.setting(KEY_INTERVAL).ok().flatten().unwrap_or_default())
    }

    pub fn limit(&self) -> StorageLimit {
        StorageLimit::from_mb(self.store.setting(KEY_LIMIT).ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(60))
    }

    pub fn usage(&self) -> StorageUsage {
        let index = self.store.index_stats();
        let image_bytes = self.images.as_deref().map(dir_bytes).unwrap_or(0);
        let web_bytes = self.web.iter().map(|d| dir_bytes(d)).sum();
        let archive_bytes = self.sitemaps().as_deref().map(dir_bytes).unwrap_or(0);
        StorageUsage {
            database_bytes: index.file_bytes,
            image_bytes,
            web_bytes,
            archive_bytes,
            total_bytes: index.file_bytes + image_bytes + web_bytes + archive_bytes,
            last_cleanup: self.store.meta_i64(KEY_LAST_RUN),
            limit_mb: self.limit().mb(),
            interval: self.interval(),
            index,
        }
    }

    /// Runs a cleanup only when the policy says it is due. Returns None when skipped.
    /// `video_active` keeps the WebView2 cache untouched while a video plays.
    pub fn run_if_due(&self, trigger: Trigger, battery_saver: bool, video_active: bool, now: i64) -> Option<MaintenanceReport> {
        if self.running.load(Ordering::SeqCst) {
            return None;
        }
        let usage = self.usage();
        let cap = self.limit().budget().total_bytes;
        if !should_run(trigger, self.interval(), usage.last_cleanup, now, usage.total_bytes, cap, battery_saver) {
            return None;
        }
        Some(self.run(false, video_active, now))
    }

    /// One cleanup pass. `clear_everything` (the manual "Curăță cache-ul acum" button) empties the
    /// image and web caches outright; the periodic pass only trims them to their budgets.
    pub fn run(&self, clear_everything: bool, video_active: bool, now: i64) -> MaintenanceReport {
        if self.running.swap(true, Ordering::SeqCst) {
            return MaintenanceReport { ran_at: now, ..Default::default() };
        }
        // Also given back when a pass fails half-way, or no cleanup would ever run again.
        let _running = Running(&self.running);
        let budget = self.limit().budget();
        let mut report = MaintenanceReport { ran_at: now, bytes_before: self.usage().total_bytes, ..Default::default() };
        let sitemaps = self.sitemaps();
        if let Some(folder) = sitemaps.as_deref().filter(|_| clear_everything) {
            clear_dir(folder);
        }
        if let Some(images) = &self.images {
            // Archive listings (bounded by their own cache) take their room from the pictures.
            let room = budget.total_bytes - budget.database_bytes;
            let image_budget = budget.image_bytes.min(room.saturating_sub(sitemaps.as_deref().map(dir_bytes).unwrap_or(0)));
            if clear_everything {
                clear_dir(images);
            } else {
                report.images_removed = evict_dir(images, image_budget, Some(IMAGE_TTL_MS), now);
            }
        }
        // Transient WebView2 caches are worth nothing between sessions, but never under a playing video.
        if !video_active {
            for dir in &self.web {
                clear_dir(dir);
            }
        }
        report.bodies_stripped = self.store.prune_bodies(now).unwrap_or(0);
        let _ = self.store.prune();
        let cap = self.store.enforce_cap(budget.database_bytes, now);
        report.bodies_stripped += cap.bodies_stripped;
        report.rows_deleted = cap.rows_deleted;
        self.store.set_meta_i64(KEY_LAST_RUN, now);
        // Last write of the pass, so the WAL is folded back and truncated to zero.
        self.store.compact();
        if let Some(root) = &self.cache_root {
            report.stale_files_removed = remove_stale(root, &[THUMBNAIL_FOLDER, SITEMAP_FOLDER, INDEX_FOLDER], Duration::from_secs(24 * 3600).as_millis() as i64, now);
        }
        report.bytes_after = self.usage().total_bytes;
        report
    }
}

/// Wall clock helper for callers without a `now`.
pub fn system_now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Article, Category, Source};
    use crate::store::Shelf;

    const DAY: i64 = 24 * 3600 * 1000;

    #[test]
    fn intervals_and_limits_match_the_settings_ui() {
        assert_eq!(AutoClearInterval::default(), AutoClearInterval::Every3Days);
        assert_eq!(AutoClearInterval::Every3Days.millis(), Some(3 * DAY));
        assert_eq!(AutoClearInterval::Manual.millis(), None);
        assert_eq!(StorageLimit::default().mb(), 60);
        let b = StorageLimit::Mb60.budget();
        assert_eq!((b.total_bytes, b.database_bytes, b.image_bytes), (60 * MB, 35 * MB, 25 * MB));
        assert_eq!(StorageLimit::Mb40.budget().image_bytes, (40 - 23) * MB, "images get what the database leaves, max 25 MB");
        assert_eq!(StorageLimit::from_mb(100).budget().total_bytes, 100 * MB);
    }

    #[test]
    fn policy_runs_on_schedule_never_manual_only_and_respects_battery_saver() {
        let cap = 60 * MB;
        let run = |t, i, last, usage, bs| should_run(t, i, last, 10 * DAY, usage, cap, bs);
        assert!(run(Trigger::Launch, AutoClearInterval::Every3Days, None, 0, false), "never ran");
        assert!(!run(Trigger::Launch, AutoClearInterval::Every3Days, Some(9 * DAY), 0, false), "1 day ago");
        assert!(run(Trigger::Hide, AutoClearInterval::Every3Days, Some(6 * DAY), 0, false), "4 days ago");
        assert!(!run(Trigger::Launch, AutoClearInterval::Manual, None, 0, false), "manual only");
        assert!(run(Trigger::Launch, AutoClearInterval::Manual, None, cap + 1, false), "over the cap always runs");
        assert!(!run(Trigger::Launch, AutoClearInterval::Daily, None, cap + 1, true), "battery saver: only > 120 %");
        assert!(run(Trigger::Hide, AutoClearInterval::Daily, None, cap * 13 / 10, true));
        assert!(run(Trigger::Manual, AutoClearInterval::Manual, Some(10 * DAY), 0, true), "manual button always works");
    }

    fn article(i: usize) -> Article {
        Article {
            id: format!("https://hotnews.ro/a-{i}"),
            source: Source::Hotnews,
            title: format!("Titlu destul de lung numărul {i} despre guvern, buget și multe altele"),
            summary: "Rezumat".into(),
            url: format!("https://hotnews.ro/a-{i}"),
            image_url: None,
            published_at: i as i64,
            category: Category::Politica,
            is_noise: false,
            author: None,
            video: false,
            precision: None,
            previous_title: None,
            previous_summary: None,
            content_updated_at: None, outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        }
    }

    #[test]
    fn cleanup_trims_images_clears_web_cache_shrinks_the_database_and_protects_user_data() {
        let root = std::env::temp_dir().join(format!("newsro-maint-{}", system_now_ms()));
        let (thumbs, web) = (root.join("thumbs"), root.join("web"));
        fs::create_dir_all(&thumbs).unwrap();
        fs::create_dir_all(&web).unwrap();
        let sitemaps = root.join("sitemaps");
        fs::create_dir_all(&sitemaps).unwrap();
        let now = 100 * DAY;
        let write = |dir: &Path, name: &str, bytes: usize, age_days: i64| {
            let path = dir.join(name);
            fs::write(&path, vec![7u8; bytes]).unwrap();
            let t = UNIX_EPOCH + Duration::from_millis((now - age_days * DAY) as u64);
            fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();
        };
        write(&thumbs, "old.jpg", 1000, 5);
        write(&thumbs, "fresh.jpg", 1000, 1);
        write(&web, "cache.bin", 5000, 0);
        write(&sitemaps, "2019.xml", 300, 40);
        write(&root, "stale.tmp", 10, 3);
        write(&root, "recent.tmp", 10, 0);

        let store = Arc::new(Store::open(&root.join("t.sqlite")).unwrap());
        let mut list: Vec<Article> = (0..4000).map(article).collect();
        store.upsert_articles(&mut list).unwrap();
        store.add(Shelf::Saved, &list[0], 1).unwrap();
        store.set_setting("custom", "kept").unwrap();
        store.set_setting(KEY_LIMIT, "40").unwrap();
        let service = CacheMaintenanceService::new(store.clone(), Some(thumbs.clone()), vec![web.clone()], Some(root.clone()));
        let before = service.usage();
        assert!(before.image_bytes == 2000 && before.web_bytes == 5000 && before.archive_bytes == 300 && before.index.articles == 4000);

        // A video is playing: the web cache must stay.
        let report = service.run_if_due(Trigger::Launch, false, true, now).expect("never ran, so due");
        assert_eq!(report.images_removed, 1, "3-day TTL removes the 5-day-old thumbnail only");
        assert!(thumbs.join("fresh.jpg").exists() && !thumbs.join("old.jpg").exists());
        assert!(web.join("cache.bin").exists(), "web cache kept while a video is active");
        assert!(!root.join("stale.tmp").exists() && root.join("recent.tmp").exists() && thumbs.exists());
        assert!(sitemaps.join("2019.xml").exists(), "archive listings stay between cleanups");
        assert_eq!(store.meta_i64(KEY_LAST_RUN), Some(now));
        assert!(service.run_if_due(Trigger::Launch, false, false, now + DAY).is_none(), "not due again for 3 days");

        // Manual "Curăță cache-ul acum" empties images and web cache.
        let manual = service.run(true, false, now + DAY);
        assert!(manual.bytes_after <= manual.bytes_before);
        assert_eq!(dir_bytes(&thumbs) + dir_bytes(&web) + dir_bytes(&sitemaps), 0);
        // Protected data survives.
        assert!(store.get(&list[0].id).unwrap().is_some() && store.contains(Shelf::Saved, &list[0].id).unwrap());
        assert_eq!(store.setting("custom").unwrap().as_deref(), Some("kept"));
        assert_eq!(service.limit(), StorageLimit::Mb40);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn eviction_is_lru_by_modification_time() {
        let dir = std::env::temp_dir().join(format!("newsro-evict-{}", system_now_ms()));
        fs::create_dir_all(&dir).unwrap();
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            let p = dir.join(name);
            fs::write(&p, vec![0u8; 100]).unwrap();
            fs::File::options().write(true).open(&p).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(1000 + i as u64)).unwrap();
        }
        assert_eq!(evict_dir(&dir, 150, None, 0), 2);
        assert!(dir.join("c").exists() && !dir.join("a").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
