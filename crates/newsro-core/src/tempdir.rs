//! Where SQLite puts the temporary files of large sorts. Its default is the account's Temp folder;
//! the portable app gives it one inside its own folder.

use std::path::Path;

/// Applies to every connection of the process opened afterwards, so call it before `Store::open`.
pub fn set_sqlite_temp_dir(dir: &Path) -> rusqlite::Result<()> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(&format!("PRAGMA temp_store_directory = '{}';", dir.display().to_string().replace('\'', "''")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_folder_applies_to_the_whole_process() {
        let dir = std::env::temp_dir().join(format!("newsro 'temp' ă {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        super::set_sqlite_temp_dir(&dir).unwrap();
        let other = rusqlite::Connection::open_in_memory().unwrap();
        let used: String = other.query_row("PRAGMA temp_store_directory", [], |r| r.get(0)).unwrap();
        assert_eq!(used, dir.display().to_string());
        // Back to the default for the other tests.
        other.execute_batch("PRAGMA temp_store_directory = '';").unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
