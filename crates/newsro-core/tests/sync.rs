//! Folder sync between two computers, through a real folder, and with a file the Mac app wrote.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use newsro_core::alerts::AlertSettings;
use newsro_core::custom::CustomSource;
use newsro_core::dates::now_ms;
use newsro_core::folders::Folder;
use newsro_core::model::{Article, Block, Category, ExtractedArticle, ExtractionMethod, Precision, Source};
use newsro_core::store::{Shelf, Store};
use newsro_core::sync::{synchronize, Changes, Report, SyncError, FILE_NAME};
use serde_json::Value;

const DAY: i64 = 24 * 3_600_000;

struct TempFolder(PathBuf);
impl TempFolder {
    fn new(name: &str) -> TempFolder {
        let path = std::env::temp_dir().join(format!("newsro-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempFolder(path)
    }
    fn file(&self) -> PathBuf {
        self.0.join(FILE_NAME)
    }
    fn text(&self) -> String {
        std::fs::read_to_string(self.file()).unwrap()
    }
}
impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store() -> Store {
    Store::in_memory().unwrap()
}

fn article(n: u32) -> Article {
    Article {
        id: format!("https://digi24.ro/stiri/a-{n}"),
        source: Source::Digi24,
        title: format!("Știrea numărul {n} despre buget"),
        summary: "Rezumat".into(),
        url: format!("https://www.digi24.ro/stiri/a-{n}"),
        image_url: Some("https://s.ro/poză mare.jpg".into()),
        published_at: 1_766_000_000_123,
        category: Category::from_id("politica"),
        is_noise: false,
        author: Some("Ana Pop".into()),
        video: false,
        precision: Some(Precision::Second),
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

fn text(line: &str) -> ExtractedArticle {
    ExtractedArticle {
        title: "T".into(),
        author: None,
        published_at: None,
        lead_image: None,
        blocks: vec![Block::Paragraph { text: line.into() }],
        gallery: vec![],
        video: None,
        method: ExtractionMethod::SourceRules, published_precision: None, archived_copy_url: None,
    }
}

fn site(id: &str) -> CustomSource {
    CustomSource {
        id: id.into(),
        name: "Alt".into(),
        feed_url: "https://alt.ro/feed".into(),
        site_url: "https://alt.ro/".into(),
        logo: Some("data:x".into()),
        logo_is_light: true,
        is_wordpress: true,
        is_enabled: true,
        added_at: now_ms() - 5,
    }
}

fn run(store: &Store, folder: &Path) -> Report {
    synchronize(store, folder, now_ms()).unwrap()
}

fn ids(store: &Store, shelf: Shelf) -> Vec<String> {
    store.list(shelf).unwrap().into_iter().map(|a| a.id).collect()
}

#[test]
fn two_computers_meet_and_the_third_run_writes_nothing() {
    let dir = TempFolder::new("meet");
    let (a, b) = (store(), store());
    let now = now_ms();
    a.add(Shelf::Saved, &article(1), now - 50).unwrap();
    a.save_content(&article(1).id, &text("Textul salvat pe primul calculator")).unwrap();
    a.add(Shelf::History, &article(2), now - 40).unwrap();
    a.set_read(&article(3).id, true, now).unwrap();
    a.put_custom_source(&site("custom:alt-ro")).unwrap();
    let folder = a.put_folder(Folder { query: "buget".into(), sources: vec!["custom:alt-ro".into()], ..Default::default() }, now).unwrap();
    a.set_setting("readerSize", "22").unwrap();
    a.set_setting("quickFilters", r#"{"hardNews":true,"clickbait":true}"#).unwrap();
    b.add(Shelf::Saved, &article(4), now - 30).unwrap();
    // Later, and about another filter: the choice made on the first computer stays.
    std::thread::sleep(std::time::Duration::from_millis(5));
    b.set_setting("quickFilters", r#"{"hideRead":true}"#).unwrap();

    let first = run(&a, &dir.0);
    assert_eq!((first.imported, first.changes), (0, Changes::default()));
    let second = run(&b, &dir.0);
    assert!(second.changes.library && second.changes.sources && second.changes.folders && second.changes.settings, "{second:?}");
    assert_eq!(second.exported, 1);
    let third = run(&a, &dir.0);
    assert_eq!((third.imported, third.exported, third.changes.library), (1, 0, true));

    for s in [&a, &b] {
        assert_eq!(ids(s, Shelf::Saved), [article(4).id, article(1).id]);
        assert_eq!(s.offline_copy(&article(1).id).unwrap().unwrap().blocks, text("Textul salvat pe primul calculator").blocks);
        assert_eq!(s.folders().unwrap(), std::slice::from_ref(&folder));
        assert_eq!(s.setting("readerSize").unwrap().as_deref(), Some("22"));
    }
    let here = b.custom_sources().unwrap();
    assert_eq!((here[0].name.as_str(), here[0].logo.as_deref()), ("Alt", None), "a logo stays where it was made");
    assert_eq!(ids(&b, Shelf::History), [article(2).id]);
    let filters: Value = serde_json::from_str(&b.setting("quickFilters").unwrap().unwrap()).unwrap();
    assert_eq!(filters, serde_json::json!({ "hideRead": true, "clickbait": true }), "only the shared filter travels");
    assert_eq!(b.search("primul calculator", Default::default(), &[], 10, 0).unwrap().len(), 1, "found through its text");
    let (before, stamp) = (dir.text(), std::fs::metadata(dir.file()).unwrap().modified().unwrap());
    for s in [&a, &b] {
        assert_eq!(run(s, &dir.0), Report::default());
    }
    assert_eq!((dir.text(), std::fs::metadata(dir.file()).unwrap().modified().unwrap()), (before, stamp));
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "no temporary file stays behind");
}

#[test]
fn a_deletion_travels_and_a_later_save_brings_it_back() {
    let dir = TempFolder::new("delete");
    let (a, b) = (store(), store());
    let now = now_ms();
    a.add(Shelf::Saved, &article(1), now - 100).unwrap();
    a.add(Shelf::Saved, &article(2), now - 90).unwrap();
    a.set_read(&article(1).id, true, now - 80).unwrap();
    let folder = a.put_folder(Folder { query: "buget".into(), ..Default::default() }, now - 70).unwrap();
    a.put_custom_source(&site("custom:alt-ro")).unwrap();
    run(&a, &dir.0);
    run(&b, &dir.0);
    assert_eq!(b.read_ids(10).unwrap().len(), 1);

    b.remove(Shelf::Saved, &article(1).id).unwrap();
    b.set_read(&article(1).id, false, now_ms()).unwrap();
    b.delete_folder(&folder.id).unwrap();
    b.delete_custom_source("custom:alt-ro").unwrap();
    run(&b, &dir.0);
    let back = run(&a, &dir.0);
    assert_eq!(back.imported, 4);
    assert_eq!(ids(&a, Shelf::Saved), [article(2).id]);
    assert!(a.read_ids(10).unwrap().is_empty() && a.folders().unwrap().is_empty() && a.custom_sources().unwrap().is_empty());

    // Saved again with a clock that runs behind: still newer than the deletion it undoes.
    a.add(Shelf::Saved, &article(1), now - 1000).unwrap();
    run(&a, &dir.0);
    run(&b, &dir.0);
    assert_eq!(ids(&b, Shelf::Saved).len(), 2);
    // Emptied on one computer, emptied on both.
    b.clear(Shelf::Saved).unwrap();
    run(&b, &dir.0);
    run(&a, &dir.0);
    assert!(ids(&a, Shelf::Saved).is_empty());
}

#[test]
fn what_the_app_cleans_by_itself_is_not_deleted_elsewhere() {
    let dir = TempFolder::new("caps");
    let (a, b) = (store(), store());
    let now = now_ms();
    for n in 0..320 {
        a.add(Shelf::History, &article(n), now - 400 + i64::from(n)).unwrap();
    }
    run(&a, &dir.0);
    let file: Value = serde_json::from_str(&dir.text()).unwrap();
    assert!(file["readHistory"].as_array().unwrap().iter().all(|r| r.get("deletedAt").is_none()));
    // Only the last week is brought here, and never past what this computer keeps.
    b.add(Shelf::History, &article(900), now - 8 * DAY).unwrap();
    run(&b, &dir.0);
    assert_eq!(ids(&b, Shelf::History).len(), 300);
    assert_eq!(run(&b, &dir.0).exported, 0);
    // Emptied here: the older visits of the other computer do not come back.
    b.clear(Shelf::History).unwrap();
    run(&b, &dir.0);
    assert!(ids(&b, Shelf::History).is_empty());
}

#[test]
fn alert_rules_made_apart_are_joined() {
    let dir = TempFolder::new("alerts");
    let (a, b) = (store(), store());
    let rules = |words: &[&str], sources: &[&str], minutes| AlertSettings {
        is_enabled: true,
        keywords: words.iter().map(|w| w.to_string()).collect(),
        sources: sources.iter().map(|w| w.to_string()).collect(),
        background_minutes: minutes,
        enabled_at: Some(1_766_000_000_000),
        ..Default::default()
    };
    // Written before the folder was chosen, so without a date.
    a.set_setting("alertSettings", &serde_json::to_string(&rules(&["buget", "Pensii"], &["protv"], 60)).unwrap()).unwrap();
    b.set_setting("alertSettings", &serde_json::to_string(&rules(&["pensii", "vreme"], &["digi24"], 15)).unwrap()).unwrap();
    assert_eq!(b.alert_settings().keywords.len(), 2, "the key of the alerts changed");
    run(&a, &dir.0);
    assert!(dir.text().contains("\"backgroundCheck\":30"), "the Mac app refuses other numbers");
    assert!(run(&b, &dir.0).changes.alerts);
    run(&a, &dir.0);
    for s in [&a, &b] {
        assert_eq!(s.alert_settings().keywords, ["buget", "Pensii", "vreme"]);
        assert_eq!(s.alert_settings().sources.len(), 2);
    }
    assert_eq!(a.alert_settings().background_minutes, 60, "„la o oră” stays on this computer");
    b.set_alert_settings(&rules(&["vreme"], &[], 0)).unwrap();
    run(&b, &dir.0);
    run(&a, &dir.0);
    assert_eq!((a.alert_settings().keywords, a.alert_settings().background_minutes), (vec!["vreme".to_string()], 0));
    assert_eq!(run(&a, &dir.0), Report::default());
}

/// Written as `JSONEncoder` writes it for the Mac app: dates in seconds since 2001 with their
/// fractions, sets in any order, kinds of text this app has no block for.
fn mac_file(now: i64) -> String {
    let seconds = now as f64 / 1000.0 - 978_307_200.0;
    format!(
        r##"{{"alerts":[{{"id":"alerts","updatedAt":{at},"value":{{"backgroundCheck":15,"enabledAt":{seconds},"isEnabled":true,"keywords":["buget"],"matchMode":"keywordInSources","quietHours":{{"endHour":7,"startHour":23}},"watchedSources":["protv","digi24"]}}}}],
"customSources":[{{"id":"custom:alt-ro","updatedAt":{at},"value":{{"accentHex":"#112233","addedAt":{seconds},"feedURL":"https://www.alt.ro/feed","id":"custom:alt-ro","isEnabled":true,"isWordPress":false,"logoURL":"https://www.alt.ro/logo.png","name":"Alt","siteURL":"https://www.alt.ro"}}}}],
"formatVersion":1,
"readHistory":[{{"id":"https://digi24.ro/vechi","updatedAt":{old},"value":{{"article":{{"category":"sport","id":"https://digi24.ro/vechi","isNoise":false,"publishedAt":700000000,"source":"digi24","summary":"","title":"Vechi","url":"https://www.digi24.ro/vechi"}}}}}}],
"readMarks":[{{"id":"https://digi24.ro/citit","updatedAt":{at},"value":{{}}}}],
"savedArticles":[{{"id":"https://alt.ro/a","updatedAt":{at},"value":{{"article":{{"author":"Ana Pop","bodyUpdatedAt":{seconds},"category":"economie","datePrecision":"minute","id":"https://alt.ro/a","imageURL":"https://www.alt.ro/i.jpg","isNoise":false,"publishedAt":788000000.5,"rawCategory":"Bani","source":"custom:alt-ro","summary":"S","title":"Pensiile cresc","url":"https://www.alt.ro/a/","videoDuration":93.4}},
"content":{{"blocks":[{{"paragraph":{{"_0":"Un paragraf despre pensii."}}}},{{"table":{{"headers":["An","Sumă"],"rows":[["2026","10"]]}}}},{{"callout":{{"lines":["Pe scurt."],"title":"De știut"}}}},{{"image":{{"_0":"https://www.alt.ro/i.jpg","caption":"Foto"}}}}],"formatVersion":5,"gallery":["https://www.alt.ro/i.jpg"],"leadImageURL":"https://www.alt.ro/i.jpg","method":"sourceRules","publishedAt":788000000,"title":"Pensiile cresc","video":{{"alternateURLs":["https://v.ro/b.mp4"],"kind":"stream","posterURL":"https://v.ro/p.jpg","url":"https://v.ro/a.mp4"}}}},"contentUpdatedAt":{at}}}}},
{{"deletedAt":{at},"id":"https://digi24.ro/sters","updatedAt":{at}}}],
"settings":[{{"id":"disabledSources","updatedAt":{at},"value":["kanald"]}},{{"id":"hideClickbait","updatedAt":{at},"value":true}},{{"id":"readerFontScale","updatedAt":{at},"value":1.15}},{{"id":"refreshInterval","updatedAt":{at},"value":10}}],
"smartFolders":[{{"id":"F1","updatedAt":{at},"value":{{"categories":[],"createdAt":{seconds},"icon":"star","id":"F1","name":"Pensii","query":"pensii","sortOrder":4,"sourceIDs":["custom:alt-ro"]}}}}]}}"##,
        at = now - 1000,
        old = now - 20 * DAY,
    )
}

#[test]
fn a_file_from_the_mac_is_taken_over_and_goes_back_untouched() {
    let dir = TempFolder::new("mac");
    let now = now_ms();
    let written = mac_file(now);
    std::fs::write(dir.file(), &written).unwrap();
    let s = store();
    let report = run(&s, &dir.0);
    assert_eq!((report.imported, report.exported), (7, 0), "{report:?}");
    assert_eq!(dir.text(), written, "nothing new here: the file is not written");

    let saved = &s.list(Shelf::Saved).unwrap()[0];
    assert_eq!((saved.published_at, saved.precision, saved.video_duration, saved.category.id()), (788_000_000_500 + 978_307_200_000, Some(Precision::Minute), Some(93), "economie"));
    let copy = s.offline_copy(&saved.id).unwrap().unwrap();
    assert_eq!(copy.blocks.iter().flat_map(Block::text_parts).collect::<Vec<_>>(), ["Un paragraf despre pensii.", "An", "Sumă", "2026", "10", "De știut", "Pe scurt.", "Foto"]);
    assert_eq!(copy.video.unwrap().url, "https://v.ro/a.mp4");
    assert!(ids(&s, Shelf::History).is_empty(), "an old visit stays in the file");
    assert!(s.read_ids(10).unwrap().contains("https://digi24.ro/citit"));
    assert_eq!((s.setting("readerSize").unwrap().as_deref(), s.setting("refreshInterval").unwrap()), (Some("22"), None));
    let folder = &s.folders().unwrap()[0];
    assert_eq!((folder.name.as_str(), folder.sort_order), ("Pensii", 4));
    let alerts = s.alert_settings();
    assert_eq!((alerts.background_minutes, alerts.quiet.map(|q| (q.start, q.end))), (15, Some((23, 7))));

    // One change here: everything the Mac wrote besides it is given back whole.
    s.put_folder(Folder { name: "Pensii și ajutoare".into(), ..folder.clone() }, now_ms()).unwrap();
    assert_eq!(run(&s, &dir.0).exported, 1);
    let mut expected: Value = serde_json::from_str(&written).unwrap();
    let mut actual: Value = serde_json::from_str(&dir.text()).unwrap();
    assert_eq!(actual["smartFolders"][0]["value"]["name"], "Pensii și ajutoare");
    assert_eq!(actual["smartFolders"][0]["value"]["icon"], "star");
    for file in [&mut expected, &mut actual] {
        file["smartFolders"] = Value::Null;
        file["alerts"][0]["value"]["watchedSources"].as_array_mut().unwrap().sort_by_key(|v| v.to_string());
    }
    assert_eq!(actual, expected);
}

/// The Mac app refuses a whole file over one value it does not understand.
#[test]
fn what_this_app_writes_can_be_read_by_the_mac() {
    let dir = TempFolder::new("strict");
    let s = store();
    let mut a = article(1);
    a.outlet_updated_at = Some(1_766_000_100_000);
    s.add(Shelf::Saved, &a, now_ms()).unwrap();
    let mut content = text("Rând");
    content.blocks.push(Block::Image { url: "https://a.ro/i.jpg".into(), caption: None });
    s.save_content(&a.id, &content).unwrap();
    s.put_custom_source(&site("custom:alt-ro")).unwrap();
    s.put_folder(Folder { query: "x".into(), ..Default::default() }, now_ms()).unwrap();
    s.set_setting("readerSize", "19").unwrap();
    run(&s, &dir.0);
    let file: Value = serde_json::from_str(&dir.text()).unwrap();
    let saved = &file["savedArticles"][0]["value"];
    assert_eq!(saved["article"]["imageURL"], "https://s.ro/poz%C4%83%20mare.jpg");
    assert!((saved["article"]["publishedAt"].as_f64().unwrap() - 787_692_800.123).abs() < 1e-6);
    assert_eq!(saved["article"]["datePrecision"], "second");
    assert_eq!(saved["content"]["blocks"], serde_json::json!([{ "paragraph": { "_0": "Rând" } }, { "image": { "_0": "https://a.ro/i.jpg" } }]));
    assert!(saved["content"].get("formatVersion").is_none() && saved["contentUpdatedAt"].is_i64(), "the Mac reads it again when it can");
    let source = &file["customSources"][0]["value"];
    assert!(source.get("logoFilename").is_none() && source["accentHex"].as_str().is_some_and(|h| h.len() == 7 && h.starts_with('#')));
    assert_eq!(file["smartFolders"][0]["value"]["icon"], "folder.badge.gearshape");
    assert_eq!(file["settings"], serde_json::json!([{ "id": "readerFontScale", "updatedAt": file["settings"][0]["updatedAt"], "value": 1 }]));
    let text = dir.text();
    assert!(!text.contains("null") && ["alerts", "customSources", "readHistory", "readMarks", "savedArticles", "settings", "smartFolders"].iter().all(|k| file[k].is_array()));
}

#[test]
fn a_damaged_or_newer_file_and_a_missing_folder_change_nothing() {
    let dir = TempFolder::new("damaged");
    let s = store();
    s.add(Shelf::Saved, &article(1), now_ms()).unwrap();
    for (bytes, reason) in [("{\"formatVersion\":1,\"sav", "nu poate fi citit"), ("", "nu poate fi citit"), ("{\"formatVersion\":9}", "versiune mai nouă")] {
        std::fs::write(dir.file(), bytes).unwrap();
        let error = synchronize(&s, &dir.0, now_ms()).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
        assert_eq!(dir.text(), bytes);
    }
    assert!(matches!(synchronize(&s, &dir.0.join("lipsește"), now_ms()), Err(SyncError::FolderMissing)));
    assert_eq!(ids(&s, Shelf::Saved).len(), 1);
}

#[test]
fn hostile_values_are_not_stored() {
    let dir = TempFolder::new("hostile");
    let now = now_ms();
    let file = mac_file(now)
        .replace("https://www.alt.ro/feed", "file:///c:/x")
        .replace("\"url\":\"https://www.alt.ro/a/\"", "\"url\":\"javascript:alert(1)\"")
        .replace("\"id\":\"F1\",\"name\"", "\"id\":\"F2\",\"name\"")
        .replace("\"value\":1.15", "\"value\":900");
    std::fs::write(dir.file(), file).unwrap();
    let s = store();
    run(&s, &dir.0);
    assert!(ids(&s, Shelf::Saved).is_empty() && s.custom_sources().unwrap().is_empty() && s.folders().unwrap().is_empty());
    assert_eq!(s.setting("readerSize").unwrap().as_deref(), Some("28"));
}

#[test]
fn a_conflict_copy_is_merged_once_and_left_in_place() {
    let dir = TempFolder::new("conflict");
    let (a, b) = (store(), store());
    a.add(Shelf::Saved, &article(1), now_ms()).unwrap();
    run(&a, &dir.0);
    let copy = dir.0.join("NewsRO-Sync (copie în conflict).json");
    std::fs::rename(dir.file(), &copy).unwrap();
    b.add(Shelf::Saved, &article(2), now_ms()).unwrap();
    let report = run(&b, &dir.0);
    assert_eq!((report.conflicts, ids(&b, Shelf::Saved).len()), (1, 2));
    assert!(copy.exists());
    b.remove(Shelf::Saved, &article(1).id).unwrap();
    assert_eq!(run(&b, &dir.0).conflicts, 0, "already merged");
    assert_eq!(ids(&b, Shelf::Saved), [article(2).id]);
}

#[test]
fn only_what_the_person_does_is_announced() {
    let dir = TempFolder::new("observer");
    let (a, b) = (store(), store());
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    b.set_sync_observer(Some(Arc::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    })));
    a.add(Shelf::Saved, &article(1), now_ms()).unwrap();
    a.set_setting("readerSize", "24").unwrap();
    run(&a, &dir.0);
    run(&b, &dir.0);
    b.set_setting("feedLayout", "list").unwrap();
    b.remove(Shelf::History, "https://digi24.ro/nimic").unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 0);
    b.set_read(&article(1).id, true, now_ms()).unwrap();
    b.set_setting("readerSize", "20").unwrap();
    b.add(Shelf::Saved, &article(2), now_ms()).unwrap();
    b.put_folder(Folder { query: "x".into(), ..Default::default() }, now_ms()).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 4);
}

#[test]
fn a_restored_backup_outlives_the_deletions_before_it() {
    use newsro_core::backup::Mode;
    let dir = TempFolder::new("backup");
    let (a, b) = (store(), store());
    a.add(Shelf::Saved, &article(1), now_ms() - 5000).unwrap();
    let backup = a.backup(now_ms()).unwrap();
    run(&a, &dir.0);
    run(&b, &dir.0);
    b.remove(Shelf::Saved, &article(1).id).unwrap();
    run(&b, &dir.0);
    run(&a, &dir.0);
    assert!(ids(&a, Shelf::Saved).is_empty());
    a.import_backup(&backup, Mode::Merge, now_ms()).unwrap();
    run(&a, &dir.0);
    run(&b, &dir.0);
    assert_eq!((ids(&a, Shelf::Saved).len(), ids(&b, Shelf::Saved).len()), (1, 1));
}

/// A story of a part of the ProTV site, read from a copy because the site lost it, arrives with
/// everything the searches of the other computer ask about.
#[test]
fn a_recovered_protv_story_arrives_whole() {
    let dir = TempFolder::new("recovered");
    let (a, b) = (store(), store());
    let url = "https://stirileprotv.ro/emisiuni/inspectorul-pro/reportaj-vechi.html";
    let copy = format!("https://web.archive.org/web/20130105101010id_/{url}");
    let story = Article {
        id: url.into(),
        source: Source::Protv,
        url: url.into(),
        title: "Reportaj vechi despre spitale".into(),
        published_at: 1_357_300_000_000,
        precision: Some(Precision::Day),
        has_video: Some(true),
        video_duration: Some(95),
        archived_copy_url: Some(copy.clone()),
        ..article(1)
    };
    let part = newsro_core::subsites::of_url(url).expect("a known part of the site").id;
    a.upsert_articles(&mut [story.clone()]).unwrap();
    a.add(Shelf::Saved, &story, now_ms()).unwrap();
    let words = ExtractedArticle { published_at: Some(story.published_at), published_precision: Some(Precision::Day), archived_copy_url: Some(copy.clone()), ..text("Textul din copie") };
    a.save_content(&story.id, &words).unwrap();
    run(&a, &dir.0);
    run(&b, &dir.0);

    let here = b.get(&story.id).unwrap().unwrap();
    assert_eq!((here.has_video, here.video_duration, here.archived_copy_url.as_deref(), here.precision), (Some(true), Some(95), Some(copy.as_str()), Some(Precision::Day)));
    assert_eq!(b.subsite_counts().unwrap().get(part), Some(&1), "found under its part of the site");
    let kept = b.offline_copy(&story.id).unwrap().unwrap();
    assert_eq!((kept.published_precision, kept.archived_copy_url), (Some(Precision::Day), Some(copy)), "the reader says it is a copy, and only the day");
    let before = dir.text();
    for s in [&a, &b] {
        assert_eq!(run(s, &dir.0), Report::default());
    }
    assert_eq!(dir.text(), before);
}

/// Only a page of the Wayback Machine is ever taken for a copy.
#[test]
fn another_address_is_not_a_copy() {
    let dir = TempFolder::new("fake-copy");
    let now = now_ms();
    let file = mac_file(now).replace(r#""title":"Pensiile cresc","url""#, r#""archivedCopyURL":"https://alt.example/web/20130105101010id_/https://www.alt.ro/a","title":"Pensiile cresc","url""#);
    assert!(file.contains("alt.example"));
    std::fs::write(dir.file(), &file).unwrap();
    let s = store();
    run(&s, &dir.0);
    assert_eq!(s.list(Shelf::Saved).unwrap()[0].archived_copy_url, None);
    assert_eq!(dir.text(), file, "and the file keeps what the Mac wrote");
}
