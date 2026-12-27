//! The data folder of the portable app: `data`, next to NewsRO.exe. Versions up to 1.2 called it
//! `NewsRO-Date`; such a folder is taken over whole and nothing in it is ever deleted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::backup::Mode;
use crate::store::{Shelf, Store, StoreError};

const FOLDER: &str = "data";
const OLD_FOLDER: &str = "NewsRO-Date";
pub const DATABASE: &str = "newsro.sqlite";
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

/// What came out of a second folder; see [`absorb`].
#[derive(Debug, PartialEq)]
pub enum Absorbed {
    /// The sentence that says what was added.
    Added(String),
    /// The same, from a damaged database: what could still be read. It is kept at this place.
    Damaged(String, PathBuf),
    /// It could not be read. It is kept at this place.
    Unreadable(PathBuf),
}

/// Takes over a `NewsRO-Date` that appeared next to the `data` in use: the person copied it from an
/// older NewsRO, or opened an older version again. When nothing was saved here yet, the older
/// database takes the place of this one, whole. Otherwise its saved articles, sites, folders,
/// alerts, history and read marks are added to the ones here. The folder itself is kept inside
/// `data`. Returns the store to go on with.
pub fn absorb(base: &Path, dir: &Path, store: Store, now: i64) -> Result<(Store, Option<Absorbed>), StoreError> {
    let old = base.join(OLD_FOLDER);
    if dir == old || !is_ours(&old) {
        return Ok((store, None));
    }
    let free = (1..).map(|n| dir.join(if n == 1 { OLD_FOLDER.into() } else { format!("{OLD_FOLDER}-{n}") })).find(|p| !p.exists());
    let Some(kept) = free.filter(|kept| fs::rename(&old, kept).is_ok()) else {
        // Still open somewhere: the next start tries again.
        return Ok((store, None));
    };
    let database = kept.join(DATABASE);
    let Ok(older) = Store::open_or_recover(&database, now) else { return Ok((store, Some(Absorbed::Unreadable(kept)))) };
    let whole = older.damaged_copy.is_none();
    let Ok((said, is_unused)) = add(&older.store, &store, now) else { return Ok((store, Some(Absorbed::Unreadable(kept)))) };
    drop(older);
    let mut store = store;
    if is_unused {
        let here = dir.join(DATABASE);
        drop(store);
        // The rename replaces in one step. Refused, what was added above is still there.
        if fs::copy(&here, kept.join("newsro-inlocuit.sqlite")).is_ok() {
            let _ = fs::rename(&database, &here);
        }
        store = Store::open(&here)?;
    }
    for part in DISPOSABLE {
        let _ = fs::remove_dir_all(kept.join(part));
    }
    Ok((store, Some(if whole { Absorbed::Added(said) } else { Absorbed::Damaged(said, kept) })))
}

/// Adds what the person had in `older` to `store`, and the history of `store` to `older`. The
/// sentence about it, and whether `store` was still unused.
fn add(older: &Store, store: &Store, now: i64) -> Result<(String, bool), StoreError> {
    let is_unused = store.list(Shelf::Saved)?.is_empty() && store.custom_sources()?.is_empty() && store.folders()?.is_empty();
    // Until the person made something here, the older settings are the ones they chose.
    let done = store.import_backup(&older.backup(now)?, if is_unused { Mode::ReplaceSettings } else { Mode::Merge }, now)?;
    if is_unused {
        // An import never switches the alerts on; here they were on already.
        store.set_alert_settings(&older.alert_settings())?;
    }
    for (from, to) in [(older, store), (store, older)] {
        for (article, at) in from.list_with_time(Shelf::History)? {
            if !to.contains(Shelf::History, &article.id)? {
                to.add(Shelf::History, &article, at)?;
            }
        }
    }
    Ok((done.summary(), is_unused))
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
            let store = self.open(folder);
            store.add(Shelf::Saved, &saved(article), 1).unwrap();
            store.set_setting("readerSize", "23").unwrap();
        }
        fn open(&self, folder: &str) -> Store {
            Store::open(&self.path(folder).join(DATABASE)).unwrap()
        }
        fn absorb(&self, now: i64) -> Option<Absorbed> {
            absorb(&self.0, &self.path("data"), self.open("data"), now).unwrap().1
        }
        fn saved(&self, folder: &str) -> Vec<String> {
            let store = self.open(folder);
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
            tagged_person: None,
            archived_copy_url: None,
        }
    }

    #[test]
    fn a_new_copy_begins_in_data_and_stays_there() {
        let base = Base::new("nou");
        assert_eq!(settle(&base.0).unwrap(), base.path("data"));
        assert_eq!(settle(&base.0).unwrap(), base.path("data"));
        assert!(base.absorb(1).is_none());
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
        assert!(matches!(base.absorb(5), Some(Absorbed::Added(_))));
        assert!(base.absorb(6).is_none(), "taken over once");
        assert_eq!(base.saved("data"), ["nou", "vechi"]);
        assert_eq!(base.saved("data/NewsRO-Date"), ["vechi"], "the original is kept");
        assert!(!base.path("NewsRO-Date").exists() && !base.path("data/NewsRO-Date/cache").exists());
        // Once more, after the older version was opened again.
        base.used("NewsRO-Date", "iar");
        assert!(matches!(base.absorb(7), Some(Absorbed::Added(_))));
        assert_eq!(base.saved("data"), ["iar", "nou", "vechi"]);
        assert!(base.path("data/NewsRO-Date-2").exists());
    }

    #[test]
    fn older_settings_come_along_only_into_an_unused_folder() {
        let base = Base::new("setari");
        base.used("NewsRO-Date", "vechi");
        fs::create_dir_all(base.path("data")).unwrap();
        assert!(matches!(base.absorb(5), Some(Absorbed::Added(_))));
        assert_eq!(base.open("data").setting("readerSize").unwrap().as_deref(), Some("23"));
    }

    #[test]
    fn a_damaged_older_folder_is_kept_as_it_was() {
        let base = Base::new("ilizibil");
        base.used("data", "nou");
        fs::create_dir_all(base.path("NewsRO-Date")).unwrap();
        fs::write(base.path("NewsRO-Date").join(DATABASE), vec![7u8; 8192]).unwrap();
        let kept = base.path("data/NewsRO-Date");
        assert!(matches!(base.absorb(5), Some(Absorbed::Damaged(_, at)) if at == kept));
        let still = fs::read_dir(&kept).unwrap().flatten().any(|f| fs::read(f.path()).is_ok_and(|b| b == [7u8; 8192]));
        assert!(still, "the damaged file itself is not lost");
        assert_eq!(base.saved("data"), ["nou"]);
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
