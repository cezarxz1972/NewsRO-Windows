//! Publication time vs last edit, checked against what the outlets really print (Dec 24 2026).

use std::collections::HashMap;
use std::sync::Arc;

use newsro_core::dates::parse_romanian_date;
use newsro_core::extract::{extract_article, extract_page_meta};
use newsro_core::parse::{article_from_listing, edit_stamped, homepage_articles, listing_items, make_article, wordpress_articles, ArticleInput};
use newsro_core::search::{is_undated, merge_wire, sort_wire, Format};
use newsro_core::service::{Engine, EngineConfig};
use newsro_core::store::{Hydrated, Shelf, Store};
use newsro_core::{Article, Precision, Source};

const TRAM: &str = "https://www.digi24.ro/stiri/actualitate/social/video-imagini-cu-un-tanar-intr-un-tramvai-din-rahova-4093557";
const PACE: &str = "https://www.digi24.ro/stiri/externe/doua-saptamani-de-pace-moscova-acuza-incalcari-4093561";

fn at(text: &str) -> i64 {
    parse_romanian_date(text).unwrap().0
}

fn now() -> i64 {
    at("2026-12-24T15:30:00+02:00")
}

fn article(url: &str, source: Source, published_at: i64, precision: Precision) -> Article {
    let mut a = make_article(ArticleInput {
        url,
        title: "Un titlu destul de lung".into(),
        summary: String::new(),
        image_url: None,
        published_at,
        source,
        raw_category: None,
        author: Some("Ana Pop".into()),
    });
    a.precision = Some(precision);
    a
}

fn feed() -> String {
    format!(
        "<rss><channel><item><title>Imagini cu un tânăr într-un tramvai</title><link>{TRAM}</link><pubDate>Thu, 24 Dec 2026 14:09:26 +0200</pubDate></item>
         <item><title>Două săptămâni de pace</title><link>{PACE}</link><pubDate>Thu, 24 Dec 2026 13:05:42 +0200</pubDate></item></channel></rss>"
    )
}

#[test]
fn digi24_feed_dates_are_edits_and_the_sitemap_gives_the_publication() {
    let row = |url: &str, date: &str| format!("<url><loc>{url}</loc><news:news><news:publication_date>{date}</news:publication_date></news:news></url>");
    let times = edit_stamped::publication_times(&format!("<urlset>{}{}</urlset>", row(TRAM, "2026-12-24T13:07:42+02:00"), row(PACE, "2026-12-24T13:05:42+02:00")));
    let mut list = Engine::latest_from_rss(Source::Digi24, &feed(), now());
    edit_stamped::corrected(&mut list, &times, now());
    let rows = merge_wire(list, Vec::new(), now());
    let tram = rows.iter().find(|a| a.url == TRAM).unwrap();
    assert_eq!((tram.published_at, tram.outlet_edit()), (at("2026-12-24T13:07:42+02:00"), Some(at("2026-12-24T14:09:26+02:00"))));
    assert!(rows.iter().find(|a| a.url == PACE).unwrap().outlet_edit().is_none());
}

#[test]
fn without_the_sitemap_the_edit_time_is_never_shown_and_the_page_gives_the_real_one() {
    let mut list = Engine::latest_from_rss(Source::Digi24, &feed(), now());
    edit_stamped::corrected(&mut list, &HashMap::new(), now());
    assert!(list.iter().all(|a| !a.has_verified_date() && a.outlet_edit().is_none() && !is_undated(a)));
    let store = Store::in_memory().unwrap();
    store.upsert_articles_at(&mut list, now()).unwrap();
    assert_eq!(store.needs_hydration(&list).len(), 2);
    let html = r#"<script type="application/ld+json">{"@type":"NewsArticle","datePublished":"2026-12-24 13:07:42","dateModified":"2026-12-24 14:09:26"}</script>"#;
    let meta = extract_page_meta(html, TRAM);
    let page = Hydrated { published: meta.published, modified: meta.modified, ..Default::default() };
    let read = store.record_page(&list[0].id, &page, now()).unwrap().unwrap();
    assert_eq!((read.published_at, read.outlet_edit()), (at("2026-12-24T13:07:42+02:00"), Some(at("2026-12-24T14:09:26+02:00"))));
}

#[test]
fn a_card_without_a_date_never_takes_its_neighbours() {
    let above = "https://www.digi24.ro/stiri/actualitate/sanatate/p-cum-previi-infectiile-urinare-4092685";
    let digi = format!(
        r#"<article class="article"><h3><a href="{above}">Cum previi infecțiile urinare?</a></h3><span><time datetime="2026-12-24T11:00:19+02:00">acum 5 ore</time></span></article>
           <article class="article"><h3><a href="{TRAM}">Imagini cu un tânăr într-un tramvai din Rahova</a></h3></article>"#
    );
    let items = listing_items(&digi, Source::Digi24);
    let date = |url: &str| items.iter().find(|i| i.url == url).unwrap().published.map(|p| p.0);
    assert_eq!((date(above), date(TRAM)), (Some(at("2026-12-24T11:00:19+02:00")), None));

    let agerpres = r#"
        <div class="card card-overlay-bottom"><a class="badge">Politic Ex</a> 24-12-2026 12:00 <h3><a href="https://agerpres.ro/politic-extern/2026/12/24/retrospectiva-2026-ostilitatea-sua--1625382">RETROSPECTIVĂ 2026/Ostilitatea SUA</a></h3></div>
        <div class="card card-overlay-bottom"><a class="badge">Economic</a> 24-12-2026 13:59 <h3><a href="https://agerpres.ro/economic/2026/12/24/consumatorii-casnici-de-gaze-naturale--1625396">Consumatorii casnici de gaze naturale</a></h3></div>
        <div class="row"><div class="col-12"> 13:09 - <a href="https://agerpres.ro/comunicate/2026/12/24/comunicat-de-presa---ministerul-finantelor--1625384">Comunicat de presă - Ministerul Finanțelor</a></div></div>"#;
    let cards: Vec<_> = listing_items(agerpres, Source::Agerpres).iter().map(|i| i.published.unwrap().0).collect();
    assert_eq!(cards, [at("2026-12-24T12:00:00+02:00"), at("2026-12-24T13:59:00+02:00"), at("2026-12-24T13:09:00+02:00")]);
    let home: Vec<_> = homepage_articles(agerpres, Source::Agerpres, now()).iter().take(2).map(|a| a.published_at).collect();
    assert_eq!(home, cards[..2]);
}

#[test]
fn a_date_in_the_headline_is_not_the_publication_date() {
    let html = r#"<li><a href="https://hotnews.ro/cu-cat-cresc-pensiile-de-la-1-ianuarie-2026-2441521">Cu cât cresc pensiile de la 1 ianuarie 2026</a>
        <p>Pensiile cresc de la 1 ianuarie 2026 pentru toți cei care au muncit cel puțin 15 ani în România.</p><span>24.12.2026 10:15</span></li>"#;
    let now = newsro_core::dates::now_ms();
    let published = listing_items(html, Source::Hotnews)[0].published.map(|p| p.0);
    // The card's own label counts (once that day has come); the 1 January in the text never does.
    assert_eq!(published, (now >= at("2026-12-24T10:15:00+02:00") - 11 * 3_600_000).then(|| at("2026-12-24T10:15:00+02:00")));
}

#[test]
fn a_feeds_time_beats_a_cards_and_of_two_equal_ones_the_earlier_is_the_publication() {
    let url = "https://observatornews.ro/social/un-titlu-destul-de-lung-pentru-test-676631.html";
    let real = article(url, Source::Observator, now() - 3_600_000, Precision::Minute);
    let card = article(url, Source::Observator, now() - 9_000_000, Precision::Second);
    assert_eq!(merge_wire(vec![real.clone()], vec![card.clone()], now())[0].published_at, real.published_at);
    let real = Article { precision: Some(Precision::Second), ..real };
    for feeds in [vec![real.clone(), card.clone()], vec![card.clone(), real.clone()]] {
        let row = &merge_wire(feeds, Vec::new(), now())[0];
        assert_eq!((row.published_at, row.outlet_edit()), (card.published_at, Some(real.published_at)));
    }
    // ProTV lists one story under two sections.
    let a = article("https://stirileprotv.ro/stiri/actualitate/un-titlu-destul-de-lung-pentru-test.html", Source::Protv, now() - 60_000, Precision::Second);
    let b = article("https://stirileprotv.ro/stiri/social/un-titlu-destul-de-lung-pentru-test.html", Source::Protv, now() - 60_000, Precision::Minute);
    assert_eq!(merge_wire(vec![a], vec![b], now()).len(), 1);
}

#[test]
fn a_story_dated_again_keeps_its_first_time() {
    let url = "https://stirileprotv.ro/stiri/actualitate/un-titlu-destul-de-lung-pentru-test.html";
    let store = Store::in_memory().unwrap();
    let first = article(url, Source::Protv, now() - 20 * 3_600_000, Precision::Second);
    store.add(Shelf::Saved, &article(url, Source::Protv, now() - 60_000, Precision::Second), 1).unwrap();
    store.upsert_articles_at(&mut [first.clone()], now()).unwrap();
    let mut again = [article(url, Source::Protv, now() - 60_000, Precision::Second)];
    store.upsert_articles_at(&mut again, now()).unwrap();
    assert_eq!((again[0].published_at, again[0].outlet_edit()), (first.published_at, Some(now() - 60_000)));
    let stored = store.get(&first.id).unwrap().unwrap();
    assert_eq!((stored.published_at, stored.outlet_edit()), (first.published_at, Some(now() - 60_000)));
    assert_eq!(store.list(Shelf::Saved).unwrap()[0].published_at, first.published_at, "saved stories are corrected too");
    // An earlier, equally exact time corrects the stored one; the same minute is one time, no edit.
    let mut earlier = [article(url, Source::Protv, now() - 30 * 3_600_000, Precision::Second)];
    store.upsert_articles_at(&mut earlier, now()).unwrap();
    assert_eq!(store.get(&first.id).unwrap().unwrap().published_at, now() - 30 * 3_600_000);
    let fresh = Store::in_memory().unwrap();
    fresh.upsert_articles_at(&mut [first.clone()], now()).unwrap();
    let mut same = [article(url, Source::Protv, first.published_at + 31_000, Precision::Second)];
    fresh.upsert_articles_at(&mut same, now()).unwrap();
    assert!(same[0].outlet_updated_at.is_none());
    // A page's "updated" stamp never moves a story to a later day.
    let page = Hydrated { published: Some((now(), Precision::Second)), ..Default::default() };
    assert_eq!(fresh.record_page(&first.id, &page, now()).unwrap().unwrap().published_at, first.published_at);
}

#[test]
fn updating_the_app_reopens_recent_digi24_times_and_keeps_them_as_the_edit() {
    let dir = std::env::temp_dir().join(format!("newsro-times-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.sqlite");
    let recent = newsro_core::dates::now_ms() - 3_600_000;
    let edited = article(TRAM, Source::Digi24, recent, Precision::Second);
    let other = article("https://stirileprotv.ro/stiri/actualitate/alt-titlu-destul-de-lung.html", Source::Protv, recent, Precision::Second);
    {
        let store = Store::open(&file).unwrap();
        store.upsert_articles(&mut [edited.clone(), other.clone()]).unwrap();
        store.set_author(&edited.id, Some("Ana Pop"), recent).unwrap();
    }
    let conn = rusqlite::Connection::open(&file).unwrap();
    conn.execute_batch("DROP INDEX articles_video; DROP INDEX articles_seen; ALTER TABLE articles DROP COLUMN has_video; ALTER TABLE articles DROP COLUMN video_duration;
         ALTER TABLE articles DROP COLUMN seen_at; DROP TRIGGER articles_entities_ad; DROP TRIGGER articles_entities_au; DROP TABLE article_entities; DROP INDEX articles_entities_pending;
         DROP INDEX articles_body_updated; ALTER TABLE articles DROP COLUMN previous_body; ALTER TABLE articles DROP COLUMN body_updated_at;
         ALTER TABLE library DROP COLUMN content; DROP TABLE read_marks; ALTER TABLE articles DROP COLUMN entities_v; ALTER TABLE articles DROP COLUMN outlet_updated_at; PRAGMA user_version = 3;").unwrap();
    drop(conn);
    let store = Store::open(&file).unwrap();
    let row = store.get(&edited.id).unwrap().unwrap();
    assert_eq!((row.precision, row.outlet_updated_at), (Some(Precision::Unknown), Some(recent)));
    assert_eq!(store.get(&other.id).unwrap().unwrap().precision, Some(Precision::Second));
    assert_eq!(store.needs_hydration(&[row]).len(), 1, "its page is read again");
    let mut real = [article(TRAM, Source::Digi24, recent - 7_200_000, Precision::Second)];
    store.upsert_articles(&mut real).unwrap();
    assert_eq!((real[0].published_at, real[0].outlet_edit()), (recent - 7_200_000, Some(recent)));
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn edits_in_the_first_minutes_are_still_publishing_and_wordpress_gives_its_own() {
    let posted = now() - 3_600_000;
    let mut story = article("https://hotnews.ro/un-titlu-destul-de-lung-pentru-test-2441521", Source::Hotnews, posted, Precision::Second);
    story.add_outlet_update(Some(posted + 2_000));
    assert!(story.outlet_edit().is_none() && !story.is_updated());
    story.add_outlet_update(Some(posted + 1_800_000));
    assert_eq!(story.last_revised_at(), Some(posted + 1_800_000));
    let json = r#"[{"date":"2026-12-24T13:11:34","date_gmt":"2026-12-24T11:11:34","modified_gmt":"2026-12-24T13:09:33","link":"https://hotnews.ro/propunerea-majora-a-lui-zelenski-2441362","title":{"rendered":"Propunerea majoră a lui Zelenski"}}]"#;
    let post = &wordpress_articles(json, Source::Hotnews, now())[0];
    assert_eq!((post.published_at, post.outlet_edit()), (at("2026-12-24T13:11:34+02:00"), Some(at("2026-12-24T15:09:33+02:00"))));
}

#[test]
fn agerpres_pages_print_their_hour_as_text_in_three_languages() {
    let page = |label: &str| extract_page_meta(&format!("<ul><li class=\"nav-item\">{label}</li></ul>"), "https://agerpres.ro/x").published;
    assert_eq!(page("Data: 24-12-2026 14:32"), Some((at("2026-12-24T14:32:00+02:00"), Precision::Minute)));
    assert_eq!(page("Date: 2026-12-24 15:15:16"), Some((at("2026-12-24T15:15:16+02:00"), Precision::Second)));
    assert_eq!(page("Dátum: 2026-12-24 13:59:34").unwrap().1, Precision::Second);
    let clip = r#"<script type="application/ld+json">{"@type":"VideoObject","uploadDate":"2026-12-24 15:32:22"}</script>"#;
    assert_eq!(extract_page_meta(clip, "https://www.digi24.ro/video/x").published, Some((at("2026-12-24T15:32:22+02:00"), Precision::Second)));
}

#[test]
fn a_story_without_any_date_waits_at_the_end_of_latest() {
    let clip = "https://www.digi24.ro/stiri/avertisment-de-la-bce-europenii-sfatuiti-sa-pastreze-bani-cash-acasa-4091461";
    let html = format!("<article><h3><a href=\"{clip}\">Avertisment de la BCE: Europenii, sfătuiți să păstreze bani cash</a></h3></article>");
    assert!(Engine::latest_from_listing(Source::Digi24, &html, Format::Html, false, now()).is_empty());
    let undated = Engine::latest_from_listing(Source::Digi24, &html, Format::Html, true, now());
    let story = article("https://hotnews.ro/un-titlu-destul-de-lung-pentru-test-2441521", Source::Hotnews, now() - 7_200_000, Precision::Second);
    let mut rows = merge_wire(vec![story.clone()], undated, now());
    assert_eq!((rows[0].id.as_str(), rows.len()), (story.id.as_str(), 2));
    // Its page then gives the time and the row takes its place.
    rows[1].published_at = now() - 60_000;
    rows[1].precision = Some(Precision::Second);
    sort_wire(&mut rows);
    assert_eq!(rows[1].id, story.id);
}

#[test]
fn observators_video_of_the_day_is_never_the_storys_video() {
    let day = r#"<div class="videoofday"><div class="ivmWrapper" id="videoofday-vid" data-guid="Mk5IrJdtzgk"></div></div>"#;
    let own = r#"<div class="ivmWrapper" data-guid="oppvNSpvW33"></div>"#;
    let video = |html: &str| extract_article(html, "https://observatornews.ro/social/x-676631.html", "T", "S").video.map(|v| v.url);
    assert!(video(day).is_none(), "only the photo is shown");
    assert!(video(&format!("{day}{own}")).unwrap().contains("oppvNSpvW33"));
}

#[test]
fn an_opened_homepage_fills_the_archive_and_a_check_page_gives_nothing() {
    let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
    let html = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/home_agerpres.html")).unwrap();
    assert!(engine.import_homepage(Source::Agerpres, &html) >= 10);
    assert_eq!(engine.import_homepage(Source::Agerpres, "<html><title>Just a moment...</title><body></body></html>"), 0);
    let item = &listing_items(&html, Source::Agerpres)[0];
    assert!(engine.store().get(&article_from_listing(item, Source::Agerpres, now()).id).unwrap().is_some());
}
