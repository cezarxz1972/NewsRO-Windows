//! Thumbnail pipeline: never hand WebView2 a multi-megabyte original. Images are decoded with
//! strict limits, downsampled in Rust to at most 640 px, re-encoded as JPEG and kept in a bounded
//! in-memory LRU (15 MB) plus a bounded on-disk LRU (50 MB).

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageReader, Limits};

pub const MAX_EDGE: u32 = 640;
pub const MEMORY_BUDGET: usize = 15 * 1024 * 1024;
pub const DISK_BUDGET: u64 = 25 * 1024 * 1024;
/// Originals above this are refused before decoding.
pub const MAX_SOURCE_BYTES: usize = 12 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("imagine prea mare")]
    TooLarge,
    #[error(transparent)]
    Decode(#[from] image::ImageError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Decodes (≤ 64 MB of pixels), scales the longest edge down to `max_edge` and encodes JPEG q78.
pub fn downsample(bytes: &[u8], max_edge: u32) -> Result<Vec<u8>, ImageError> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(ImageError::TooLarge);
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    reader.limits(limits);
    let img = reader.decode()?;
    let img = if img.width() > max_edge || img.height() > max_edge { img.thumbnail(max_edge, max_edge) } else { img };
    let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
    let mut out = Vec::with_capacity(64 * 1024);
    JpegEncoder::new_with_quality(&mut out, 78).encode_image(&rgb)?;
    Ok(out)
}

/// Stable 64-bit FNV-1a hash (cache file names must survive restarts).
pub fn cache_key(url: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Byte-budgeted LRU.
pub struct MemoryCache {
    inner: Mutex<MemoryInner>,
    budget: usize,
}

struct MemoryInner {
    map: HashMap<String, std::sync::Arc<Vec<u8>>>,
    order: VecDeque<String>,
    bytes: usize,
}

impl MemoryCache {
    pub fn new(budget: usize) -> MemoryCache {
        MemoryCache { inner: Mutex::new(MemoryInner { map: HashMap::new(), order: VecDeque::new(), bytes: 0 }), budget }
    }

    pub fn get(&self, key: &str) -> Option<std::sync::Arc<Vec<u8>>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let value = inner.map.get(key).cloned()?;
        if let Some(pos) = inner.order.iter().position(|k| k == key) {
            let k = inner.order.remove(pos).unwrap();
            inner.order.push_back(k);
        }
        Some(value)
    }

    pub fn insert(&self, key: String, value: Vec<u8>) -> std::sync::Arc<Vec<u8>> {
        let value = std::sync::Arc::new(value);
        if value.len() > self.budget / 4 {
            return value;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = inner.map.insert(key.clone(), value.clone()) {
            inner.bytes -= old.len();
            inner.order.retain(|k| k != &key);
        }
        inner.bytes += value.len();
        inner.order.push_back(key);
        while inner.bytes > self.budget {
            let Some(oldest) = inner.order.pop_front() else { break };
            if let Some(v) = inner.map.remove(&oldest) {
                inner.bytes -= v.len();
            }
        }
        value
    }

    pub fn bytes(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }

    /// Drops everything (window minimized: give the memory back).
    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.map.clear();
        inner.order.clear();
        inner.bytes = 0;
        inner.map.shrink_to_fit();
        inner.order.shrink_to_fit();
    }
}

/// On-disk LRU by modification time (touched on every hit).
pub struct DiskCache {
    dir: PathBuf,
    budget: u64,
    writes: Mutex<u32>,
}

impl DiskCache {
    pub fn new(dir: &Path, budget: u64) -> std::io::Result<DiskCache> {
        fs::create_dir_all(dir)?;
        let cache = DiskCache { dir: dir.to_path_buf(), budget, writes: Mutex::new(0) };
        cache.evict();
        Ok(cache)
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.jpg"))
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key);
        let data = fs::read(&path).ok()?;
        if let Ok(file) = fs::File::options().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(data)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.path(key).exists()
    }

    pub fn put(&self, key: &str, data: &[u8]) {
        let tmp = self.dir.join(format!("{key}.tmp"));
        if fs::write(&tmp, data).is_ok() {
            let _ = fs::rename(&tmp, self.path(key));
        }
        let mut writes = self.writes.lock().unwrap_or_else(|e| e.into_inner());
        *writes += 1;
        if (*writes).is_multiple_of(25) {
            drop(writes);
            self.evict();
        }
    }

    /// Deletes the least recently used files until the directory fits the budget.
    pub fn evict(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                meta.is_file().then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), e.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= self.budget {
            return;
        }
        files.sort_by_key(|f| f.0);
        for (_, len, path) in files {
            if total <= self.budget * 9 / 10 {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
    }

    pub fn size(&self) -> u64 {
        fs::read_dir(&self.dir).map(|e| e.flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255]));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn downsamples_large_images_to_at_most_640px_jpeg() {
        let out = downsample(&png(2000, 1000), MAX_EDGE).unwrap();
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (640, 320));
        assert_eq!(&out[..2], &[0xFF, 0xD8], "JPEG");
        let small = image::load_from_memory(&downsample(&png(300, 200), MAX_EDGE).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (300, 200), "never upscaled");
        assert!(downsample(b"not an image", MAX_EDGE).is_err());
    }

    #[test]
    fn memory_cache_respects_its_byte_budget() {
        let cache = MemoryCache::new(1000);
        for i in 0..10 {
            cache.insert(format!("k{i}"), vec![0; 200]);
        }
        assert!(cache.bytes() <= 1000);
        assert!(cache.get("k0").is_none());
        assert!(cache.get("k9").is_some());
        cache.insert("huge".into(), vec![0; 900]);
        assert!(cache.get("huge").is_none(), "oversized entries are not cached");
        cache.clear();
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn disk_cache_evicts_least_recently_used() {
        let dir = std::env::temp_dir().join(format!("newsro-disk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = DiskCache::new(&dir, 1000).unwrap();
        for i in 0..8 {
            cache.put(&format!("k{i}"), &[1u8; 200]);
        }
        cache.evict();
        assert!(cache.size() <= 1000);
        assert_eq!(cache_key("https://a.ro/x.jpg"), cache_key("https://a.ro/x.jpg"));
        assert_ne!(cache_key("https://a.ro/x.jpg"), cache_key("https://a.ro/y.jpg"));
        let _ = fs::remove_dir_all(&dir);
    }
}
