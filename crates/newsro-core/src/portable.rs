//! The data folder of the portable app: `data`, next to NewsRO.exe. Versions up to 1.2 called it
//! `NewsRO-Date`; such a folder is taken over whole and nothing in it is ever deleted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::backup::Mode;
use crate::store::{Shelf, Store, StoreError};

const FOLDER: &str = "data";
const OLD_FOLDER: &str = "NewsRO-Date";
const DATABASE: &str = "newsro.sqlite";
const JOURNAL: &str = "jurnal.txt";
const JOURNAL_MAX: u64 = 256 * 1024;
/// What a data folder holds besides the database can be made again.
const DISPOSABLE: [&str; 3] = ["cache", "web", "temp"];

/// The database is what marks a folder as NewsRO's own.
fn is_ours(dir: &Path) -> bool {
    dir.join(DATABASE).is_file()
}

fn is_free(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

/// The data folder in `base`, as it is now. A `data` folder with somebody else's files in it is
/// left alone and the older name is used.
fn find(base: &Path) -> PathBuf {
    let (new, old) = (base.join(FOLDER), base.join(OLD_FOLDER));
    if is_ours(&new) || (is_free(&new) && !is_ours(&old)) { new } else { old }
}

/// Creates the data folder if needed and proves that the database can be written. Changes nothing
/// that exists, so a second copy of NewsRO may ask while the first one runs.
pub fn prepare(base: &Path) -> io::Result<PathBuf> {
    let dir = find(base);
    fs::create_dir_all(&dir)?;
    OpenOptions::new().append(true).create(true).open(dir.join(DATABASE))?;
    let probe = dir.join(".scriere");
    fs::write(&probe, b"")?;
    fs::remove_file(probe)?;
    Ok(dir)
}

/// Gives an older folder its new name, then returns the one to use. The rename keeps every file
/// where it is on the disk. While Windows refuses it (something in the folder is still open) the
/// old name stays in use and the next start tries again.
pub fn settle(base: &Path) -> io::Result<PathBuf> {
    let (new, old) = (base.join(FOLDER), base.join(OLD_FOLDER));
    if is_ours(&old) && !is_ours(&new) && is_free(&new) {
        let _ = fs::remove_dir(&new);
        let _ = fs::rename(&old, &new);
    }
    prepare(base)
}

/// Keeps the folder for this copy of NewsRO until the file is closed. Two at once, from another
/// computer on a shared drive or from another account, would damage the database.
pub fn hold(dir: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options.share_mode(0).custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    options.open(dir.join("in-folosinta"))
}

/// Opens the database. A damaged file (a stick pulled out while writing) is set aside under the
/// name returned, never deleted, and a new one begins.
pub fn open_store(dir: &Path, stamp: &str) -> Result<(Store, Option<PathBuf>), StoreError> {
    let database = dir.join(DATABASE);
    match Store::open(&database) {
        Err(StoreError::Sqlite(e)) if is_damage(&e) => {
            let aside = dir.join(format!("newsro-deteriorat-{stamp}.sqlite"));
            for end in ["-wal", "-shm", ""] {
                let with = |p: &Path| PathBuf::from(format!("{}{end}", p.display()));
                match fs::rename(with(&database), with(&aside)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(rusqlite::Error::InvalidPath(aside).into()),
                    _ => {}
                }
            }
            Ok((Store::open(&database)?, Some(aside)))
        }
        other => Ok((other?, None)),
    }
}

fn is_damage(e: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase))
}

/// What came out of a second folder; see [`absorb`].
#[derive(Debug, PartialEq)]
pub enum Absorbed {
    /// The sentence that says what was added.
    Added(String),
    /// It could not be read. It is kept at this place.
    Unreadable(PathBuf),
}

/// Takes over a `NewsRO-Date` that appeared next to the `data` in use: the person copied it from an
/// older NewsRO, or opened an older version again. Its saved articles, sites, folders, alerts and
/// read marks are added to the ones here, and the folder itself is kept inside `data`.
pub fn absorb(base: &Path, dir: &Path, store: &Store, now: i64) -> Option<Absorbed> {
    let old = base.join(OLD_FOLDER);
    if dir == old || !is_ours(&old) {
        return None;
    }
    let kept = (1..).map(|n| dir.join(if n == 1 { OLD_FOLDER.into() } else { format!("{OLD_FOLDER}-{n}") })).find(|p| !p.exists())?;
    // Still open somewhere: the next start tries again.
    fs::rename(&old, &kept).ok()?;
    let brought = Store::open(&kept.join(DATABASE)).and_then(|other| other.backup(now)).and_then(|backup| {
        // Until the person made something here, the older settings are the ones they chose.
        let untouched = store.list(Shelf::Saved)?.is_empty() && store.custom_sources()?.is_empty() && store.folders()?.is_empty();
        store.import_backup(&backup, if untouched { Mode::ReplaceSettings } else { Mode::Merge }, now)
    });
    Some(match brought {
        Ok(done) => {
            for part in DISPOSABLE {
                let _ = fs::remove_dir_all(kept.join(part));
            }
            Absorbed::Added(done.summary())
        }
        Err(_) => Absorbed::Unreadable(kept),
    })
}

/// Adds a line to `jurnal.txt`, for problems that nobody was there to see. Kept short.
pub fn note(dir: &Path, stamp: &str, text: &str) {
    let path = dir.join(JOURNAL);
    if fs::metadata(&path).is_ok_and(|m| m.len() > JOURNAL_MAX) {
        let _ = fs::rename(&path, path.with_extension("vechi.txt"));
    }
    if let Ok(mut file) = OpenOptions::new().append(true).create(true).open(path) {
        let _ = writeln!(file, "{stamp} {}", text.replace('\n', " "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Article, Category, Source};

    /// An empty folder of its own for each test, removed at the end.
    struct Base(PathBuf);

    impl Base {
        fn new(name: &str) -> Base {
            let dir = std::env::temp_dir().join(format!("newsro-portabil-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Base(dir)
        }
        fn path(&self, part: &str) -> PathBuf {
            self.0.join(part)
        }
        /// A data folder with one saved article, the way NewsRO leaves it.
        fn used(&self, folder: &str, article: &str) {
            let dir = self.path(folder);
            fs::create_dir_all(dir.join("cache/thumbs")).unwrap();
            fs::write(dir.join("cache/thumbs/a.jpg"), b"x").unwrap();
            let store = Store::open(&dir.join(DATABASE)).unwrap();
            store.add(Shelf::Saved, &saved(article), 1).unwrap();
            store.set_setting("readerSize", "23").unwrap();
        }
        fn saved(&self, folder: &str) -> Vec<String> {
            let store = Store::open(&self.path(folder).join(DATABASE)).unwrap();
            let mut names: Vec<String> = store.list(Shelf::Saved).unwrap().into_iter().map(|a| a.title).collect();
            names.sort();
            names
        }
    }

    impl Drop for Base {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn saved(name: &str) -> Article {
        let url = format!("https://hotnews.ro/{name}");
        Article {
            id: url.clone(),
            source: Source::Hotnews,
            title: name.into(),
            summary: String::new(),
            url,
            image_url: None,
            published_at: 1,
            category: Category::Politica,
            is_noise: false,
            author: None,
            video: false,
            precision: None,
            previous_title: None,
            previous_summary: None,
            content_updated_at: None,
            outlet_updated_at: None,
            has_video: None,
            video_duration: None,
        }
    }

    #[test]
    fn a_new_copy_begins_in_data_and_stays_there() {
        let base = Base::new("nou");
        assert_eq!(settle(&base.0).unwrap(), base.path("data"));
        assert_eq!(settle(&base.0).unwrap(), base.path("data"));
        let (store, aside) = open_store(&base.path("data"), "x").unwrap();
        assert!(aside.is_none() && absorb(&base.0, &base.path("data"), &store, 1).is_none());
        assert_eq!(fs::read_dir(&base.0).unwrap().count(), 1, "one folder and nothing else");
    }

    #[test]
    fn an_older_folder_becomes_data_with_everything_in_it() {
        let base = Base::new("vechi");
        base.used("NewsRO-Date", "vechi");
        // Asking first, as a second copy does, moves nothing.
        assert_eq!(prepare(&base.0).unwrap(), base.path("NewsRO-Date"));
        assert_eq!(settle(&base.0).unwrap(), base.path("data"));
        assert!(!base.path("NewsRO-Date").exists() && base.path("data/cache/thumbs/a.jpg").exists());
        assert_eq!(base.saved("data"), ["vechi"]);
    }

    #[test]
    fn a_data_folder_of_another_program_is_not_touched() {
        let base = Base::new("strain");
        fs::create_dir_all(base.path("data/temp")).unwrap();
        fs::write(base.path("data/temp/lucrare.docx"), b"x").unwrap();
        assert_eq!(settle(&base.0).unwrap(), base.path("NewsRO-Date"));
        base.used("NewsRO-Date", "a");
        assert_eq!(settle(&base.0).unwrap(), base.path("NewsRO-Date"));
        assert!(base.path("data/temp/lucrare.docx").exists());
        assert_eq!(base.saved("NewsRO-Date"), ["a"]);
    }

    #[test]
    fn an_older_folder_copied_beside_a_used_one_is_added_to_it() {
        let base = Base::new("doua");
        base.used("data", "nou");
        base.used("NewsRO-Date", "vechi");
        let dir = settle(&base.0).unwrap();
        assert_eq!(dir, base.path("data"));
        {
            let (store, _) = open_store(&dir, "x").unwrap();
            assert!(matches!(absorb(&base.0, &dir, &store, 5), Some(Absorbed::Added(_))));
            assert!(absorb(&base.0, &dir, &store, 6).is_none(), "taken over once");
        }
        assert_eq!(base.saved("data"), ["nou", "vechi"]);
        assert_eq!(base.saved("data/NewsRO-Date"), ["vechi"], "the original is kept");
        assert!(!base.path("NewsRO-Date").exists() && !base.path("data/NewsRO-Date/cache").exists());
        // Once more, after the older version was opened again.
        base.used("NewsRO-Date", "iar");
        {
            let (store, _) = open_store(&dir, "x").unwrap();
            assert!(matches!(absorb(&base.0, &dir, &store, 7), Some(Absorbed::Added(_))));
        }
        assert_eq!(base.saved("data"), ["iar", "nou", "vechi"]);
        assert!(base.path("data/NewsRO-Date-2").exists());
    }

    #[test]
    fn older_settings_come_along_only_into_an_unused_folder() {
        let base = Base::new("setari");
        base.used("NewsRO-Date", "vechi");
        fs::create_dir_all(base.path("data")).unwrap();
        let store = Store::open(&base.path("data").join(DATABASE)).unwrap();
        assert!(matches!(absorb(&base.0, &base.path("data"), &store, 5), Some(Absorbed::Added(_))));
        assert_eq!(store.setting("readerSize").unwrap().as_deref(), Some("23"));
    }

    #[test]
    fn a_damaged_database_is_set_aside_and_a_new_one_begins() {
        let base = Base::new("deteriorat");
        let dir = settle(&base.0).unwrap();
        fs::write(dir.join(DATABASE), vec![7u8; 8192]).unwrap();
        let (store, aside) = open_store(&dir, "20261227").unwrap();
        let aside = aside.expect("set aside");
        assert_eq!(fs::read(&aside).unwrap(), vec![7u8; 8192], "kept as it was");
        store.add(Shelf::Saved, &saved("nou"), 1).unwrap();
    }

    #[test]
    fn an_unreadable_older_folder_is_kept() {
        let base = Base::new("ilizibil");
        base.used("data", "nou");
        fs::create_dir_all(base.path("NewsRO-Date")).unwrap();
        fs::write(base.path("NewsRO-Date").join(DATABASE), vec![7u8; 8192]).unwrap();
        let (store, _) = open_store(&base.path("data"), "x").unwrap();
        let kept = base.path("data/NewsRO-Date");
        assert_eq!(absorb(&base.0, &base.path("data"), &store, 5), Some(Absorbed::Unreadable(kept.clone())));
        assert!(kept.join(DATABASE).exists());
    }

    #[test]
    fn a_folder_without_write_access_says_so() {
        let base = Base::new("citire");
        fs::write(base.path("fisier"), b"").unwrap();
        // A file where the folder should be: works the same for every account, root included.
        assert!(prepare(&base.path("fisier")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn only_one_copy_holds_the_folder() {
        let base = Base::new("tine");
        let first = hold(&base.0).unwrap();
        assert!(hold(&base.0).is_err());
        drop(first);
        assert!(!base.path("in-folosinta").exists() && hold(&base.0).is_ok());
    }

    #[test]
    fn the_journal_stays_short() {
        let base = Base::new("jurnal");
        for i in 0..5000 {
            note(&base.0, "2026-12-27", &format!("{i} {}", "x".repeat(120)));
        }
        let size = |name: &str| fs::metadata(base.path(name)).unwrap().len();
        assert!(size(JOURNAL) < JOURNAL_MAX + 200 && size("jurnal.vechi.txt") < JOURNAL_MAX + 200);
        assert!(fs::read_to_string(base.path(JOURNAL)).unwrap().trim_end().ends_with('x'));
    }
}
