//! Outlet sitemaps kept on disk in a compact form, so searching ten years of headlines downloads
//! each month once.
//!
//! One small gzip file per sitemap: a header (when it was read, `ETag`, `Last-Modified`), then one
//! line per article: seconds, address, headline when the sitemap has one. The folder is chosen by
//! the app; without one nothing is kept.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::archive::SitemapEntry;

const FORMAT: &str = "newsro-sitemap 1";
pub const MAX_BYTES: u64 = 12 << 20;
const HOUR: i64 = 3_600_000;
/// A period that is over does not change; one still being written is read again after an hour.
const CLOSED_TTL: i64 = 30 * 24 * HOUR;
const OPEN_TTL: i64 = HOUR;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub validators: Validators,
    pub read_at: i64,
    pub entries: Vec<SitemapEntry>,
}

impl Stored {
    /// Good enough to answer without asking the outlet. A copy taken before the period was over
    /// (plus a day of late edits) is still an open one.
    pub fn is_fresh(&self, closed_since: Option<i64>, now: i64) -> bool {
        let is_final = closed_since.is_some_and(|c| self.read_at > c + 24 * HOUR);
        (now - self.read_at).abs() < if is_final { CLOSED_TTL } else { OPEN_TTL }
    }
}

#[derive(Debug, Clone)]
pub struct SitemapCache {
    folder: Option<PathBuf>,
    max_bytes: u64,
}

impl SitemapCache {
    pub fn new(folder: Option<PathBuf>) -> SitemapCache {
        let folder = folder.filter(|f| fs::create_dir_all(f).is_ok());
        SitemapCache { folder, max_bytes: MAX_BYTES }
    }

    fn file(&self, url: &str) -> Option<PathBuf> {
        // FNV-1a: stable across launches, unlike the standard hasher.
        let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        Some(self.folder.as_ref()?.join(format!("{hash:016x}.sitemap")))
    }

    pub fn read(&self, url: &str) -> Option<Stored> {
        let file = self.file(url)?;
        let mut text = String::new();
        flate2::read::GzDecoder::new(fs::File::open(&file).ok()?).take(80 << 20).read_to_string(&mut text).ok()?;
        let mut parts = text.splitn(5, '\n');
        if parts.next()? != FORMAT {
            return None;
        }
        let read_at = parts.next()?.parse().ok()?;
        let mut header = || parts.next().map(|v| (!v.is_empty()).then(|| v.to_string()));
        let validators = Validators { etag: header()?, last_modified: header()? };
        let entries = parts.next()?.lines().filter_map(entry).collect();
        // Used now: the last to go when the folder is full.
        let _ = fs::File::options().write(true).open(&file).and_then(|f| f.set_modified(SystemTime::now()));
        Some(Stored { validators, read_at, entries })
    }

    pub fn write(&self, url: &str, stored: &Stored) {
        let Some(file) = self.file(url) else { return };
        let mut text = format!(
            "{FORMAT}\n{}\n{}\n{}\n",
            stored.read_at,
            stored.validators.etag.as_deref().unwrap_or(""),
            stored.validators.last_modified.as_deref().unwrap_or("")
        );
        for e in &stored.entries {
            let title = e.title.as_deref().map(crate::text::collapse_whitespace).unwrap_or_default();
            text += &format!("{}\t{}\t{title}\n", e.date.map(|d| (d / 1000).to_string()).unwrap_or_default(), e.url);
        }
        // Written beside and renamed, so a stopped app never leaves half a file.
        let part = file.with_extension(format!("{:x}.part", std::process::id()));
        let packed = fs::File::create(&part).and_then(|f| {
            let mut out = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            out.write_all(text.as_bytes())?;
            out.finish().map(drop)
        });
        if packed.and_then(|()| fs::rename(&part, &file)).is_err() {
            let _ = fs::remove_file(&part);
        }
        self.trim();
    }

    /// Over the limit the files not used for the longest time go, down to 90 %.
    fn trim(&self) {
        let Some(folder) = &self.folder else { return };
        if crate::maintenance::dir_bytes(folder) > self.max_bytes {
            crate::maintenance::evict_dir(folder, self.max_bytes / 10 * 9, None, 0);
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }
}

fn entry(line: &str) -> Option<SitemapEntry> {
    let mut fields = line.splitn(3, '\t');
    let date = fields.next()?.parse::<i64>().ok().map(|s| s * 1000);
    let url = fields.next()?.to_string();
    let title = fields.next().filter(|t| !t.is_empty()).map(str::to_string);
    Some(SitemapEntry { url, date, is_publication: false, title, image_url: None })
}
