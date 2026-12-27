//! The folder of a real NewsRO 1.2 (its database was written by that version's code) opened by
//! this one: everything the person had is there.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use newsro_core::folders::Folder;
use newsro_core::model::Block;
use newsro_core::portable::{absorb, settle, Absorbed, DATABASE};
use newsro_core::search::MatchMode;
use newsro_core::store::{Shelf, Store};

struct Base(PathBuf);

impl Base {
    /// Beside NewsRO.exe: a `NewsRO-Date` as version 1.2 left it.
    fn new(name: &str) -> Base {
        let base = Base(std::env::temp_dir().join(format!("newsro-1.2-{name}-{}", std::process::id())));
        let _ = fs::remove_dir_all(&base.0);
        let old = base.0.join("NewsRO-Date");
        fs::create_dir_all(old.join("cache/thumbs")).unwrap();
        fs::write(old.join("cache/thumbs/a.jpg"), b"x").unwrap();
        let packed = include_bytes!("fixtures/portabil-1.2.sqlite.gz");
        let mut database = Vec::new();
        flate2::read::GzDecoder::new(packed.as_slice()).read_to_end(&mut database).unwrap();
        fs::write(old.join(DATABASE), database).unwrap();
        base
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Path) -> Store {
    let opened = Store::open_or_recover(&dir.join(DATABASE), 1).unwrap();
    assert!(opened.damaged_copy.is_none());
    opened.store
}

/// What the person made in 1.2.
fn has_everything(store: &Store) {
    let mut saved: Vec<String> = store.list(Shelf::Saved).unwrap().into_iter().map(|a| a.title).collect();
    saved.sort();
    assert_eq!(saved, ["Știrea 1 despre ședința de guvern", "Știrea 2 despre ședința de guvern", "Știrea 3 despre ședința de guvern"]);
    let offline = store.offline_copy("https://stirileprotv.ro/stire-2.html").unwrap().unwrap();
    assert_eq!(offline.blocks, [Block::Paragraph { text: "Paragraf păstrat pentru citit fără internet.".into() }]);
    assert_eq!(store.read_ids(100).unwrap().len(), 5);
    assert_eq!(store.setting("readerSize").unwrap().as_deref(), Some("23"));
    assert_eq!(store.custom_sources().unwrap()[0].name, "Exemplu");
    assert_eq!(store.folders().unwrap()[0].query, "guvern SAU ministru");
    let alerts = store.alert_settings();
    assert!(alerts.is_enabled && alerts.keywords == ["cutremur"] && alerts.background_minutes == 30);
}

/// The local archive came along too: headlines and the texts read before.
fn has_the_archive(store: &Store) {
    assert_eq!(store.list(Shelf::History).unwrap().len(), 1);
    assert_eq!(store.article_count().unwrap(), 40);
    assert_eq!(store.search("sedinta guvern", MatchMode::All, &[], 100, 0).unwrap().len(), 40);
    assert_eq!(store.search("balaur", MatchMode::All, &[], 100, 0).unwrap().len(), 1);
}

#[test]
fn the_folder_of_version_1_2_opens_with_everything() {
    let base = Base::new("intreg");
    let dir = settle(&base.0).unwrap();
    assert!(dir.ends_with("data") && dir.join("cache/thumbs/a.jpg").exists() && !base.0.join("NewsRO-Date").exists());
    let store = open(&dir);
    has_everything(&store);
    has_the_archive(&store);
}

#[test]
fn it_takes_the_place_of_a_folder_where_nothing_was_saved() {
    let base = Base::new("nou");
    let dir = base.0.join("data");
    fs::create_dir_all(&dir).unwrap();
    let store = open(&dir);
    assert_eq!(settle(&base.0).unwrap(), dir);
    let (store, said) = absorb(&base.0, &dir, store, 5).unwrap();
    assert!(matches!(said, Some(Absorbed::Added(_))));
    has_everything(&store);
    has_the_archive(&store);
}

#[test]
fn it_is_added_to_a_folder_in_use() {
    let base = Base::new("langa");
    let dir = base.0.join("data");
    fs::create_dir_all(&dir).unwrap();
    let store = open(&dir);
    store.put_folder(Folder { id: "f2".into(), name: "Vreme".into(), query: "vreme".into(), ..Folder::default() }, 1).unwrap();
    store.set_setting("readerSize", "15").unwrap();
    let (store, said) = absorb(&base.0, &dir, store, 5).unwrap();
    assert!(matches!(said, Some(Absorbed::Added(_))));
    assert_eq!((store.list(Shelf::Saved).unwrap().len(), store.list(Shelf::History).unwrap().len(), store.folders().unwrap().len()), (3, 1, 2));
    assert_eq!(store.setting("readerSize").unwrap().as_deref(), Some("15"), "the choice made here stays");
    assert!(dir.join("NewsRO-Date").join(DATABASE).exists(), "the older database is kept too");
}
