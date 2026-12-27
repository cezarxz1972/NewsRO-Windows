//! A database with its own file, for what can always be gathered again (the headline archive, the
//! name index). The file is made at the first write, never by looking something up; a damaged one is
//! thrown away. The cache cleanup leaves the folder alone: only the person deletes these.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

/// Sub-folder of the app's cache folder.
pub const INDEX_FOLDER: &str = "index";

pub(crate) struct SideIndex {
    path: PathBuf,
    schema: &'static str,
    open: Mutex<Option<Connection>>,
}

fn is_damage(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(error.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase))
}

impl SideIndex {
    pub fn new(path: &Path, schema: &'static str) -> SideIndex {
        SideIndex { path: path.to_path_buf(), schema, open: Mutex::new(None) }
    }

    fn slot(&self) -> MutexGuard<'_, Option<Connection>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn connect(&self) -> rusqlite::Result<Connection> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder).map_err(|_| rusqlite::Error::InvalidPath(folder.to_path_buf()))?;
        }
        let conn = Connection::open(&self.path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS progress (key TEXT PRIMARY KEY, value TEXT NOT NULL, at INTEGER NOT NULL) WITHOUT ROWID;")?;
        conn.execute_batch(self.schema)?;
        Ok(conn)
    }

    fn remove_files(&self) {
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", self.path.display()));
        }
    }

    pub fn run<T>(&self, work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let mut slot = self.slot();
        if slot.is_none() {
            *slot = Some(match self.connect() {
                Err(e) if is_damage(&e) => {
                    self.remove_files();
                    self.connect()?
                }
                other => other?,
            });
        }
        let Some(conn) = slot.as_mut() else { return Err(rusqlite::Error::InvalidQuery) };
        let done = work(conn);
        if done.as_ref().is_err_and(is_damage) {
            *slot = None;
            self.remove_files();
        }
        done
    }

    /// Looks something up; None when nothing was gathered yet.
    pub fn look<T>(&self, work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Option<T> {
        let is_there = self.slot().is_some() || self.path.is_file();
        if is_there { self.run(work).ok() } else { None }
    }

    pub fn bytes(&self) -> u64 {
        self.look(|c| {
            let read = |name: &str| c.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
            Ok((read("page_count")? * read("page_size")?) as u64)
        })
        .unwrap_or(0)
    }

    /// What was noted under a key, and when.
    pub fn progress(&self, key: &str) -> Option<(String, i64)> {
        self.look(|c| c.prepare_cached("SELECT value, at FROM progress WHERE key = ?1")?.query_row([key], |r| Ok((r.get(0)?, r.get(1)?))).optional()).flatten()
    }

    /// Empties the tables and gives their room back to the disk.
    pub fn clear(&self, statements: &str) {
        let _ = self.look(|c| c.execute_batch(&format!("{statements} DELETE FROM progress; VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")));
    }
}

pub(crate) fn note_progress(conn: &Connection, key: &str, value: &str, now: i64) -> rusqlite::Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO progress (key, value, at) VALUES (?1, ?2, ?3)")?.execute(params![key, value, now])?;
    Ok(())
}

/// `"cutrem"* AND "vrancea"*`: every word starts some word of the text.
pub(crate) fn every_word(words: &[String]) -> String {
    words.iter().map(|w| format!("\"{w}\"*")).collect::<Vec<_>>().join(" AND ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_makes_no_file_and_a_damaged_one_is_started_again() {
        let folder = std::env::temp_dir().join(format!("newsro-side-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let path = folder.join("a.sqlite");
        let index = SideIndex::new(&path, "CREATE TABLE IF NOT EXISTS t (x INTEGER);");
        assert_eq!((index.progress("k"), index.bytes()), (None, 0));
        assert!(!path.exists());

        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&path, "nu este o bază de date, ci un text destul de lung ca să fie citit drept antet".repeat(20)).unwrap();
        index.run(|c| note_progress(c, "k", "3", 5)).unwrap();
        assert_eq!(index.progress("k"), Some(("3".into(), 5)));
        index.clear("DELETE FROM t;");
        assert_eq!(index.progress("k"), None);
        drop(index);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
