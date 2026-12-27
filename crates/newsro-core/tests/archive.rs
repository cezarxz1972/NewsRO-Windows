//! The archive of all years: names, periods, Știrile ProTV's pages and videos, and whole searches
//! answered without a network. Pages in `fixtures/protv_*.html` were captured in December 2026.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use newsro_core::archive::{sitemap_entries, SitemapEntry};
use newsro_core::author::is_desk;
use newsro_core::dates::{now_ms, parse_romanian_date, CalendarDay};
use newsro_core::extract::{duration_seconds, extract_article, extract_page_meta};
use newsro_core::hygiene::main_content;
use newsro_core::model::{Article, ExtractionMethod, Precision, Source};
use newsro_core::net::Http;
use newsro_core::parse::{article_from_listing, make_article, search_listing_items, ArticleInput};
use newsro_core::period::{older_years, recent_years, Period, PeriodQuery};
use newsro_core::plan::{Cursor, Query};
use newsro_core::protv::{self, author_slugs, author_url, is_foreign, sitemap_volumes, Volume};
use newsro_core::reader::{ArchiveReader, Fetch, Refusal, State};
use newsro_core::research::{self, build, progress_line, Command, Results, Snapshot, Status};
use newsro_core::resolver::{attribute, heading, known_slugs, matches, slugs, ListingPager};
use newsro_core::search::{MatchMode, Sort};
use newsro_core::seeker::{seek, Probe};
use newsro_core::service::{Engine, EngineConfig, Fetchers};
use newsro_core::signoff::{journalist, of_bulletin};
use newsro_core::sitemap_cache::Validators;
use newsro_core::store::{Filter, Hydrated, Shelf, Store};

fn at(text: &str) -> i64 {
    parse_romanian_date(text).unwrap().0
}

fn now() -> i64 {
    at("2026-12-24T12:00:00+02:00")
}

fn day(year: i32, month: u32, day: u32) -> CalendarDay {
    CalendarDay::new(year, month, day).unwrap()
}

fn range(a: (i32, u32, u32), b: (i32, u32, u32)) -> Period {
    Period::Range { from: day(a.0, a.1, a.2), to: day(b.0, b.1, b.2) }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn story(slug: &str, source: Source, author: Option<&str>, published: i64, precision: Precision) -> Article {
    let mut a = make_article(ArticleInput {
        url: &format!("{}/stiri/actualitate/{slug}.html", source.home()),
        title: format!("Bugetul pe anul viitor, {slug}"),
        summary: String::new(),
        image_url: None,
        published_at: published,
        source,
        raw_category: None,
        author: author.map(str::to_string),
    });
    a.precision = Some(precision);
    a
}

fn query(text: &str, mode: MatchMode, period: Period) -> Query {
    Query { text: text.into(), mode, period, ..Default::default() }
}

fn block_on<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap().block_on(work)
}

// ---------- Names ----------

#[test]
fn author_slugs_in_every_order_of_the_names() {
    for (name, first, second) in [
        ("Rareș Năstase", "rares-nastase", "nastase-rares"),
        ("NĂSTASE Rareș", "nastase-rares", "rares-nastase"),
        ("ștefan țăranu", "stefan-taranu", "taranu-stefan"),
    ] {
        assert_eq!(slugs(name), [first, second]);
    }
    let three = slugs("Popescu Andrei Luca");
    assert_eq!(three[0], "popescu-andrei-luca");
    assert!(three.contains(&"andrei-luca-popescu".to_string()));
    assert!(slugs("Saghin").is_empty());
    let known: Vec<String> = ["sabrina-saghin", "silviu-paraschiv", "ana-tudoran"].map(str::to_string).into();
    assert_eq!(known_slugs(&known, "Săghin"), ["sabrina-saghin"]);
    assert_eq!(known_slugs(&known, "Paraschiv Silviu"), ["silviu-paraschiv"]);
    assert!(known_slugs(&known, "Ion Pop").is_empty());
}

#[test]
fn bylines_match_in_any_order_and_a_verified_page_signs_its_stories() {
    assert!(matches(Some("Rareș Năstase"), "nastase rares"));
    assert!(matches(Some("Paula Herlo, Cosmin Savu"), "cosmin savu"));
    assert!(!matches(Some("Paula Pop, Cosmin Savu"), "Paula Savu"));
    assert!(!matches(None, "Paula Herlo"));
    let signed_by = |author| story("a", Source::Protv, author, now(), Precision::Second);
    let mut list = [signed_by(None), signed_by(Some("Redacția Știrile ProTV")), signed_by(Some("Cosmin Savu"))];
    attribute(&mut list, "Paula Herlo");
    assert_eq!(list.map(|a| a.author.unwrap()), ["Paula Herlo", "Paula Herlo", "Paula Herlo, Cosmin Savu"]);
}

// ---------- Periods ----------

#[test]
fn typed_periods() {
    let cases = [
        ("mai 2022", Some(range((2022, 5, 1), (2022, 5, 31)))),
        ("Februarie 2024", Some(range((2024, 2, 1), (2024, 2, 29)))),
        ("februarie 2023", Some(range((2023, 2, 1), (2023, 2, 28)))),
        ("14.08.2023", Some(range((2023, 8, 14), (2023, 8, 14)))),
        ("14 august 2023", Some(range((2023, 8, 14), (2023, 8, 14)))),
        ("2021", Some(Period::Year { year: 2021 })),
        ("29.02.2024", Some(range((2024, 2, 29), (2024, 2, 29)))),
        ("mai 2022 – iulie 2022", Some(range((2022, 5, 1), (2022, 7, 31)))),
        ("mai – iulie 2022", Some(range((2022, 5, 1), (2022, 7, 31)))),
        ("1.03.2021 - 15.03.2021", Some(range((2021, 3, 1), (2021, 3, 15)))),
        ("de la 1.03.2021 până la 15.03.2021", Some(range((2021, 3, 1), (2021, 3, 15)))),
        ("ieri", Some(range((2026, 12, 23), (2026, 12, 23)))),
        ("29.02.2023", None),
        ("ceva", None),
        ("", None),
    ];
    for (text, expected) in cases {
        assert_eq!(Period::parse(text, now()), expected, "{text}");
    }
}

#[test]
fn a_period_typed_among_the_words_of_a_search() {
    let cases = [
        ("mai 2012", (2012, 5, 1), (2012, 5, 31), "", "Mai 2012"),
        ("din luna februarie 2012", (2012, 2, 1), (2012, 2, 29), "", "Februarie 2012"),
        ("12.2014", (2014, 12, 1), (2014, 12, 31), "", "Decembrie 2014"),
        ("anul 2009", (2009, 1, 1), (2009, 12, 31), "", "Anul 2009"),
        ("2014", (2014, 1, 1), (2014, 12, 31), "", "Anul 2014"),
        ("inundații mai 2012", (2012, 5, 1), (2012, 5, 31), "inundații", "Mai 2012"),
        ("alegeri prezidențiale noiembrie 2014", (2014, 11, 1), (2014, 11, 30), "alegeri prezidențiale", "Noiembrie 2014"),
        ("Alegeri din anul 2014, Iohannis", (2014, 1, 1), (2014, 12, 31), "Alegeri Iohannis", "Anul 2014"),
        ("buget în 2015", (2015, 1, 1), (2015, 12, 31), "buget", "Anul 2015"),
        ("1.03.2021 - 15.03.2021", (2021, 3, 1), (2021, 3, 15), "", "1 mar 2021 – 15 mar 2021"),
    ];
    for (text, first, last, words, title) in cases {
        let found = PeriodQuery::parse(text, now()).unwrap_or_else(|| panic!("{text}"));
        assert_eq!((found.period.first_day(), found.period.last_day()), (Some(day(first.0, first.1, first.2)), Some(day(last.0, last.1, last.2))), "{text}");
        assert_eq!((found.keywords.as_str(), found.period.title().as_str()), (words, title), "{text}");
    }
    // Words, single days, bare numbers and times to come.
    for text in ["guvern", "buget 2027", "14 mai 2012", "14.05.2012", "ieri", "mai mult", "Generația 2000", "mai 2031", "2012 de lei", "luna mai", "în 1989", ""] {
        assert_eq!(PeriodQuery::parse(text, now()), None, "{text}");
    }
}

#[test]
fn whole_bucharest_days_with_daylight_saving_and_leap_years() {
    let leap = range((2024, 2, 29), (2024, 2, 29));
    assert!(leap.contains(at("2024-02-29T00:00:00+02:00")) && leap.contains(at("2024-02-29T23:59:59+02:00")));
    assert!(!leap.contains(at("2024-03-01T00:00:00+02:00")));
    // The day the clocks go forward has 23 hours.
    let short = range((2024, 3, 31), (2024, 3, 31));
    assert_eq!(short.end().unwrap() - short.start().unwrap(), 23 * 3_600_000);
    let year = Period::Year { year: 2020 };
    assert!(year.contains(at("2020-12-31T23:59:59+02:00")) && !year.contains(at("2021-01-01T00:00:00+02:00")));
    assert!(year.is_past(now()) && !Period::Year { year: 2026 }.is_past(now()) && !Period::All.is_past(now()));
    assert_eq!(recent_years(now()), [2026, 2025, 2024, 2023, 2022]);
    assert!(older_years(now())[0] == 2021 && older_years(now()).contains(&2015));
    // Reversed ends are read the right way round.
    assert_eq!(range((2022, 5, 3), (2022, 5, 1)).first_day(), Some(day(2022, 5, 1)));
    // What the window sends for a day that does not exist is refused, not guessed.
    assert!(serde_json::from_str::<Period>(r#"{"kind":"range","from":{"year":2023,"month":2,"day":30},"to":{"year":2023,"month":3,"day":1}}"#).is_err());
    assert_eq!(serde_json::from_str::<Period>(r#"{"kind":"year","year":2019}"#).unwrap(), Period::Year { year: 2019 });
}

// ---------- Finding a period in a listing ----------

/// A listing of `pages` pages, one per `step` days back from now, the way outlets answer.
fn find_page(pages: u32, step: f64, tells_last: bool, end: i64) -> (newsro_core::seeker::Found, impl Fn(u32) -> i64) {
    let date = move |page: u32| now() - (f64::from(page) * step * 86_400_000.0) as i64;
    let found = block_on(seek(end, None, |page| async move {
        if page > pages { Probe::BeyondEnd } else { Probe::Span { oldest: date(page), last_page: tells_last.then_some(pages) } }
    }));
    (found, date)
}

#[test]
fn the_first_page_of_any_year_takes_at_most_ten_requests() {
    for tells_last in [true, false] {
        for year in [2025, 2023, 2021, 2018] {
            let end = Period::Year { year }.end().unwrap();
            let (found, date) = find_page(50, 60.0, tells_last, end);
            let first = (1..=50).find(|p| date(*p) < end).unwrap();
            assert!(found.reaches_period && found.probes <= 10);
            assert!(found.page <= first && first - found.page <= 3, "{year}: page {} first {first}", found.page);
        }
    }
    let end = Period::Year { year: 2018 }.end().unwrap();
    let (long, date) = find_page(5000, 0.9, true, end);
    assert!(long.reaches_period && long.probes <= 10 && date(long.page) > end - 3 * 86_400_000);
    let (missing, _) = find_page(12, 5.0, false, end);
    assert!(!missing.reaches_period && missing.probes <= 10);
    assert_eq!(block_on(seek(end, None, |_| async { Probe::Failed })).probes, 1);
}

// ---------- Only stirileprotv.ro ----------

#[test]
fn protv_md_is_never_stirile_protv() {
    for url in [
        "https://protv.md/stiri/actualitate/o-stire-de-la-chisinau.html",
        "https://www.protv.md/stiri/a-b-c-d.html",
        "https://stiri.protv.md/a-b-c-d.html",
        "https://PROTV.MD/x",
        "https://protv.md./x",
        "https://stirileprotv.ro.protv.md/stiri/a-b.html",
        "https://stirileprotv.ro/redirect?url=https%3A%2F%2Fprotv.md%2Fstiri%2Fa-b-c.html",
    ] {
        assert!(is_foreign(url), "{url}");
    }
    // Also when a story is about protv.md.
    assert!(!is_foreign("https://stirileprotv.ro/stiri/actualitate/protv-md-a-primit-licenta-noua-in-moldova.html"));
    let html = r#"<article class="article-card"><a href="https://protv.md/stiri/actualitate/o-stire-de-la-chisinau-destul-de-lunga.html"><h2>O știre de la Chișinău destul de lungă</h2></a></article>
        <article class="article-card"><a href="https://stirileprotv.ro/stiri/actualitate/o-stire-de-la-bucuresti-destul-de-lunga.html"><h2>O știre de la București destul de lungă</h2></a></article>"#;
    let listed = search_listing_items(html, Source::Protv);
    assert_eq!(listed.iter().map(|i| i.url.as_str()).collect::<Vec<_>>(), ["https://stirileprotv.ro/stiri/actualitate/o-stire-de-la-bucuresti-destul-de-lunga.html"]);
    let volume = Volume { urls: vec![], first: day(2021, 9, 1), last: day(2021, 9, 30) };
    let entry = |url: &str| SitemapEntry { url: url.into(), date: Some(volume.first.start()), is_publication: false, title: None, image_url: None };
    let entries = ["https://protv.md/stiri/actualitate/alegeri-rezultate-finale.html", "https://stirileprotv.ro/stiri/actualitate/alegeri-rezultate-finale.html"].map(entry);
    let kept = volume.articles(&entries, Source::Protv);
    assert!(kept.len() == 1 && kept[0].url.starts_with("https://stirileprotv.ro/"));
    assert!(author_slugs(&[entry("https://protv.md/autor/ion-pop/")]).is_empty());
}

// ---------- Știrile ProTV's pages ----------

#[test]
fn an_author_page_whose_menu_never_closes_shows_its_stories() {
    let html = fixture("protv_author.html");
    assert!(html.contains("</navbar>"), "the site closes <nav> with </navbar>");
    let found: Vec<Article> = search_listing_items(&html, Source::Protv).iter().map(|i| article_from_listing(i, Source::Protv, now())).collect();
    assert_eq!(found.len(), 8);
    assert!(found.iter().all(Article::has_verified_date));
    assert_eq!(found[0].published_at, at("2026-12-17T15:20:48+02:00"));
    assert_eq!(found[0].title, "Taximetriștii nu vor mai avea voie să poarte trening. Primăria Capitalei pregătește reguli noi pentru șoferi", "no photo credit, no date");
    assert!(!found.iter().any(|a| a.title.contains("VEZI")), "the strip above every page is not the journalist's");
    assert_eq!(found.iter().filter(|a| a.has_video == Some(true)).count(), 2);
    assert_eq!(found.iter().filter(|a| a.has_video == Some(false)).count(), 6);
    assert_eq!(heading(&html, "saghin sabrina").as_deref(), Some("Sabrina Saghin"));
    assert!(ListingPager::read(&html, "page", "sabrina-saghin").last.unwrap() > 31);
    // An element that never closes loses only its opening tag.
    assert!(main_content("<nav class=\"menu\"><a href=\"/a\">Meniu</a><main><p>Rezultate</p></main>").contains("<p>Rezultate</p>"));
    assert!(!main_content("<nav><a>Meniu</a></nav><p>Text</p>").contains("Meniu"));
}

/// Lines in the shape of the real files.
fn sitemap(lines: &[(&str, &str)]) -> String {
    let entry = |(slug, date): &(&str, &str)| format!("<url><loc>https://stirileprotv.ro/{slug}.html</loc><lastmod>{date}</lastmod></url>");
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset>{}</urlset>", lines.iter().map(entry).collect::<String>())
}

#[test]
fn monthly_sitemaps_match_words_and_trust_days_only_inside_the_month() {
    let xml = sitemap(&[
        ("stiri/actualitate/tragedie-pe-drumul-european-584-in-apropiere-de-braila", "2021-09-30T07:52:00+03:00"),
        ("stiri/politic/sedinta-de-guvern-pe-tema-bugetului", "2021-09-12T10:00:00+03:00"),
        ("stiri/politic/sedinta-coalitiei-amanata-din-nou", "2023-02-01T10:00:00+02:00"),
    ]);
    let entries = sitemap_entries(xml.as_bytes());
    let found = |text: &str| -> Vec<SitemapEntry> { entries.iter().filter(|e| Volume::matches(e, &newsro_core::search::terms(text))).cloned().collect() };
    assert_eq!((entries.len(), found("tragedie Brăila").len(), found("Ședința").len()), (3, 1, 2));
    let volume = Volume { urls: vec![], first: day(2021, 9, 1), last: day(2021, 9, 30) };
    let articles = volume.articles(&found("Ședința"), Source::Protv);
    // Edited in 2023: when it appeared is not known, and is never made up.
    assert_eq!([articles[0].precision, articles[1].precision], [Some(Precision::Day), Some(Precision::Unknown)]);
    let all = sitemap_volumes(Period::All, now());
    assert_eq!(all.len(), 120);
    assert_eq!((all[0].urls[0].as_str(), all[119].urls[0].as_str()), ("https://stirileprotv.ro/sitemap/2026.12.xml", "https://stirileprotv.ro/sitemap/2017.01.xml"));
    let days = sitemap_volumes(range((2022, 1, 30), (2022, 2, 2)), now());
    assert_eq!(days.iter().map(|v| v.first).collect::<Vec<_>>(), [day(2022, 2, 1), day(2022, 1, 1)]);
    assert!(sitemap_volumes(Period::Year { year: 2015 }, now()).is_empty());
}

#[test]
fn bylines_and_sign_offs() {
    let author = |file: &str| extract_page_meta(&fixture(file), "https://stirileprotv.ro/stiri/actualitate/a-b-c.html").author;
    assert_eq!(author("protv_2021_video.html").as_deref(), Some("Marius Grama"));
    assert_eq!(author("protv_2021_no_video.html").as_deref(), Some("Alexandra Manta"));
    assert_eq!(author("protv_2025_video.html").as_deref(), Some("Bianca Ghiță"));
    // Signed by the desk; the reporter is named in the text.
    assert_eq!(author("protv_signoff.html").as_deref(), Some("Rareș Năstase"));
    for (text, name) in [
        ("Corespondent Știrile ProTV: Rareș Năstase", "Rareș Năstase"),
        ("Reporter: Paula Herlo", "Paula Herlo"),
        ("Material realizat de Silviu Paraschiv", "Silviu Paraschiv"),
        ("Un reportaj semnat de Paula Herlo, duminică", "Paula Herlo"),
        ("Un reportaj de Cosmin Savu", "Cosmin Savu"),
        ("Rareș Năstase, corespondent Știrile PROTV: „Vedem ani secetoși”", "Rareș Năstase"),
        ("de Cristian Matei", "Cristian Matei"),
        ("Reporter: Paula Herlo, imagine: Ion Pop", "Paula Herlo"),
        ("Cosmin Savu, corespondentul Știrilor PRO TV, transmite de la Kiev", "Cosmin Savu"),
        ("Paula Herlo, reporter:", "Paula Herlo"),
        // The last line of Digi24 stories before 2020.
        ("Vremea se strică de luni.\nRedactor: Adrian Ciucuriţă", "Adrian Ciucuriţă"),
        ("Reporter: Ionuţ Suciu Car Digi Sport Oradea Editor web: Călin Țenche", "Călin Țenche"),
        ("Editare web: Luana Păvălucă", "Luana Păvălucă"),
    ] {
        assert_eq!(journalist(text).as_deref(), Some(name), "{text}");
    }
    for text in [
        "Corespondent ProTV: „De aici a fost șocată anul trecut”",
        "Reporter: Și ea când se întorcea?",
        "Reporter: De ce a fost aprobat masterplanul?",
        "Material realizat de Știrile ProTV",
        "de la București la Iași",
        // Real sentences: who a story is about is not who wrote it.
        "potrivit proiectului prezentat de Impact Developer&Contractor, cu prilejul forumului arab-roman",
        "pensia va fi reprezentată de Numărul Total de Puncte înmulţit cu Valoarea Punctului de Referinţă",
        "Bugetul, prezentat de Ion Popescu în Parlament, va fi votat luni.",
        "Andreea Esca, prezentatoarea Știrilor PRO TV, a povestit cum a început.",
        "„Colegul nostru Ion Popescu va candida”, a spus liderul partidului.",
        "Ion Popescu, reporter Antena 1, a fost agresat în timpul protestului.",
        "Reporter: Ion Popescu, ce părere aveți despre buget?",
        "Editor: Ion Popescu a publicat volumul în 2012.",
        "Editor: Editura Humanitas",
    ] {
        assert_eq!(journalist(text), None, "{text}");
    }
    assert_eq!(of_bulletin("Știrile PRO TV de la ora 19:00, prezentate de Andreea Esca").as_deref(), Some("Andreea Esca"));
    assert_eq!(of_bulletin("Bugetul, prezentat de Ion Popescu în Parlament"), None);
}

#[test]
fn a_storys_own_video_with_its_length_on_pages_of_every_age() {
    let url = "https://stirileprotv.ro/stiri/actualitate/a-b-c.html";
    for (file, seconds) in [("protv_2019_video.html", 108), ("protv_2021_video.html", 40), ("protv_2025_video.html", 82), ("protv_signoff.html", 358)] {
        let html = fixture(file);
        let meta = extract_page_meta(&html, url);
        assert_eq!((meta.has_video, meta.video_duration), (true, Some(seconds)), "{file}");
        let video = serde_json::to_string(&extract_article(&html, url, "", "").video.unwrap()).unwrap();
        assert!(video.contains("mn1.protv.ro") && video.contains(".mp4"), "{video}");
        assert!(video.contains("/video/play/"), "the outlet's player to fall back on: {video}");
    }
    let html = fixture("protv_2021_no_video.html");
    assert!(html.contains("recommended-player") || html.contains("reel-player"));
    assert!(!extract_page_meta(&html, url).has_video, "other stories' clips are not its video");
    for (text, seconds) in [("PT1M48S", 108), ("PT2M45S", 165), ("PT40S", 40), ("PT34M6S", 2046), ("PT1H2M5S", 3725), ("165", 165)] {
        assert_eq!(duration_seconds(text), Some(seconds), "{text}");
    }
    assert!(duration_seconds("PT0S").is_none() && duration_seconds("ceva").is_none());
}

#[test]
fn an_older_database_keeps_every_story_and_finds_videos_again() {
    let dir = std::env::temp_dir().join(format!("newsro-archive-db-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.sqlite");
    let (old, clip) = (story("stire-veche-din-arhiva", Source::Protv, None, now(), Precision::Day), story("stire-cu-videoclip", Source::Protv, None, now(), Precision::Day));
    Store::open(&file).unwrap().upsert_articles(&mut [old, clip.clone()]).unwrap();
    let conn = rusqlite::Connection::open(&file).unwrap();
    conn.execute_batch(
        "DROP INDEX articles_video; DROP INDEX articles_seen; ALTER TABLE articles DROP COLUMN has_video; ALTER TABLE articles DROP COLUMN video_duration;
         ALTER TABLE articles DROP COLUMN seen_at; PRAGMA user_version = 6;",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&file).unwrap();
    assert_eq!(store.search("bugetul", MatchMode::All, &[], 10, 0).unwrap().len(), 2);
    let page = Hydrated { has_video: Some(true), video_duration: Some(165), ..Default::default() };
    store.record_page(&clip.id, &page, now()).unwrap();
    // The same story from a listing that says nothing about videos keeps what is known.
    store.upsert_articles(&mut [clip.clone()]).unwrap();
    let filter = Filter { video_only: true, ..Default::default() };
    let found = store.search_filtered("bugetul", &filter, 10, 0).unwrap();
    assert_eq!(found.iter().map(|a| (a.id.clone(), a.video_duration)).collect::<Vec<_>>(), [(clip.id, Some(165))]);
    let filter = Filter { period: Period::Year { year: 2019 }, ..Default::default() };
    assert!(store.search_filtered("bugetul", &filter, 10, 0).unwrap().is_empty());
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn what_older_versions_had_mistaken_is_set_aside_once_and_nothing_else() {
    let dir = std::env::temp_dir().join(format!("newsro-archive-labels-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.sqlite");
    let may = at("2014-05-26T23:48:00+03:00");
    let labelled = story("cu-data-in-loc-de-nume", Source::Digi24, Some("Ana Ionescu"), may, Precision::Second);
    let signed = story("semnata-de-un-reporter", Source::Digi24, Some("Dataru Ion"), may, Precision::Second);
    let edited = story("editata-in-2022", Source::Kanald, None, may, Precision::Day);
    let exact = story("cu-ora-ei", Source::Kanald, None, may, Precision::Second);
    let mut card = story("cu-poza-redactiei", Source::Hotnews, Some("Ion Pop"), may, Precision::Second);
    card.image_url = Some("https://hotnews.ro/wp-content/uploads/2024/06/poza.jpg".into());
    let section = story("semnata-cu-rubrica", Source::Hotnews, Some("Esențial"), may, Precision::Second);
    let agency = story("semnata-de-agentie", Source::Agerpres, Some("agerpres.ro"), may, Precision::Second);
    let desk = story("semnata-de-redactie", Source::Digi24, Some("Redacția Digi24"), may, Precision::Second);
    let store = Store::open(&file).unwrap();
    store.upsert_articles(&mut [&labelled, &signed, &edited, &exact, &card, &section, &agency, &desk].map(Article::clone)).unwrap();
    for a in [&section, &agency, &desk] {
        store.set_author(&a.id, a.author.as_deref(), now()).unwrap();
    }
    for a in [&labelled, &edited, &card, &section] {
        store.add(Shelf::Saved, a, now()).unwrap();
    }
    store.set_author(&labelled.id, Some("Ana Ionescu"), now()).unwrap();
    drop(store);
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch(
            "UPDATE articles SET author = 'Data publicării' WHERE author = 'Ana Ionescu';
             UPDATE enriched_authors SET author = 'Data publicării' WHERE author = 'Ana Ionescu';
             UPDATE library SET json = replace(replace(json, 'Ana Ionescu', 'Data publicării'), 'poza.jpg', '1200x630.png');
             UPDATE articles SET image_url = replace(image_url, 'poza.jpg', '1200x630.png');
             PRAGMA user_version = 8;",
        )
        .unwrap();
    let store = Store::open(&file).unwrap();
    let get = |a: &Article| store.get(&a.id).unwrap().unwrap();
    assert_eq!((get(&labelled).author, get(&signed).author.as_deref()), (None, Some("Dataru Ion")));
    assert_eq!(get(&labelled).published_at, may);
    assert!(store.author(&labelled.id).unwrap().is_none(), "its page is read again for the name");
    assert_eq!((get(&edited).precision, get(&exact).precision), (Some(Precision::Unknown), Some(Precision::Second)));
    assert_eq!((get(&card).image_url, get(&card).author.as_deref()), (None, Some("Ion Pop")));
    for a in [&section, &agency] {
        assert!(get(a).author.is_none() && store.author(&a.id).unwrap().is_none(), "{}", a.url);
    }
    assert_eq!(get(&desk).author.as_deref(), Some("Redacția Digi24"));
    let saved = store.list(Shelf::Saved).unwrap();
    assert_eq!(saved.len(), 4);
    let kept = |a: &Article| saved.iter().find(|s| s.id == a.id).unwrap();
    assert_eq!(kept(&section).author, None);
    assert_eq!((kept(&labelled).author.as_deref(), kept(&edited).precision, kept(&card).image_url.as_deref()), (None, Some(Precision::Unknown), None));
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

// ---------- What is shown ----------

#[test]
fn the_same_story_twice_keeps_the_richer_facts() {
    let poor = story("a", Source::Protv, None, now(), Precision::Unknown);
    let mut rich = story("a", Source::Protv, Some("Paula Herlo"), at("2021-01-01T00:00:00+02:00"), Precision::Second);
    (rich.has_video, rich.video_duration) = (Some(true), Some(165));
    for (mut first, second) in [(poor.clone(), rich.clone()), (rich.clone(), poor)] {
        first.merge(&second);
        assert_eq!((first.author.as_deref(), first.has_video, first.video_duration), (Some("Paula Herlo"), Some(true), Some(165)));
        assert_eq!((first.has_verified_date(), first.published_at), (true, rich.published_at));
    }
}

fn ids(list: &[Article]) -> Vec<&str> {
    list.iter().map(|a| a.id.as_str()).collect()
}

#[test]
fn results_never_invent_dates_and_count_every_outlet() {
    let undated = story("fara-data", Source::Protv, None, now(), Precision::Unknown);
    let old = story("veche", Source::Protv, None, at("2021-01-01T00:00:00+02:00"), Precision::Second);
    let none = HashSet::new();
    let list = [undated.clone(), old];
    let results = build(list.iter(), &none, &query("bugetul", MatchMode::All, Period::Year { year: 2026 }));
    assert!(results.articles.is_empty());
    assert_eq!(ids(&results.undecided), [undated.id.as_str()]);
    let results = build(list.iter(), &none, &query("bugetul", MatchMode::All, Period::All));
    // The span above the list only counts dates that are known.
    assert_eq!(results.summary(), "2 articole · Ian 2021");

    let mut a = story("a", Source::Protv, None, at("2020-04-10T10:00:00+03:00"), Precision::Second);
    a.has_video = Some(true);
    let (b, c) = (story("b", Source::Protv, None, now(), Precision::Second), story("c", Source::Digi24, None, now(), Precision::Second));
    let list = [a.clone(), b, c.clone()];
    let all = build(list.iter(), &none, &Query { sort: Sort::Oldest, ..query("bugetul", MatchMode::All, Period::All) });
    assert_eq!((all.articles[0].id.as_str(), all.summary().as_str()), (a.id.as_str(), "3 articole · 1 video · Apr 2020 – Dec 2026"));
    let one = build(list.iter(), &none, &Query { sources: vec![Source::Digi24], ..query("bugetul", MatchMode::All, Period::All) });
    assert_eq!((ids(&one.articles), one.total), (vec![c.id.as_str()], 3));
    assert_eq!(one.counts, HashMap::from([(Source::Protv, 2), (Source::Digi24, 1)]));

    // Another journalist's story is out, one signed by the desk waits for its page.
    let desk = story("d", Source::Protv, Some("Redacția Știrile ProTV"), now(), Precision::Second);
    let other = story("e", Source::Protv, Some("Cosmin Savu"), now(), Precision::Second);
    assert!(is_desk(desk.author.as_deref().unwrap()));
    let author = build([&desk, &other].into_iter(), &none, &query("Paula Herlo", MatchMode::Author, Period::All));
    assert!(author.articles.is_empty());
    assert_eq!(ids(&author.undecided), [desk.id.as_str()]);

    // "Doar video": known videos only; pages not read yet wait.
    let mut without = c;
    without.has_video = Some(false);
    let videos = build([&a, &without, &desk].into_iter(), &none, &Query { video_only: true, ..query("bugetul", MatchMode::All, Period::All) });
    assert_eq!((ids(&videos.articles), ids(&videos.undecided), videos.video_count), (vec![a.id.as_str()], vec![desk.id.as_str()], 1));
}

#[test]
fn the_progress_line() {
    let status = |note: &str| Status { state: State::Loading, note: Some(note.into()), ..Default::default() };
    let one = HashMap::from([(Source::Protv, status("pagina 4"))]);
    assert_eq!(progress_line(&one, &Source::ALL, true, &Results::default()), "Cercetare profundă Știrile ProTV · pagina 4 · 0 știri");
    let many: HashMap<Source, Status> = Source::ALL.into_iter().map(|s| (s, status("pagina 2"))).collect();
    assert_eq!(progress_line(&many, &Source::ALL, false, &Results::default()), "Se caută în arhive · Digi24 pagina 2 · Știrile ProTV pagina 2 · încă 4 surse · 0 știri");
}

// ---------- Whole searches, without a network ----------

/// Answers from a table; every other address is a 404.
#[derive(Default)]
struct Stub {
    pages: Mutex<HashMap<String, (u16, String)>>,
    asked: Mutex<Vec<String>>,
    /// Pages written on demand (long lists).
    written: Mutex<Option<Writer>>,
    /// Answers wait this long (a slow outlet).
    delay: Option<Duration>,
    /// Știrile ProTV allows no more pages of single stories for now.
    is_full: AtomicBool,
}

type Writer = Box<dyn Fn(&str) -> Option<String> + Send>;

impl Stub {
    fn set(&self, url: impl Into<String>, status: u16, body: impl Into<String>) {
        self.pages.lock().unwrap().insert(url.into(), (status, body.into()));
    }

    fn answer_with(&self, write: impl Fn(&str) -> Option<String> + Send + 'static) {
        *self.written.lock().unwrap() = Some(Box::new(write));
    }

    fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    async fn answer(&self, url: &str) -> Result<Vec<u8>, Refusal> {
        self.asked.lock().unwrap().push(url.to_string());
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        if let Some(page) = self.written.lock().unwrap().as_ref().and_then(|write| write(url)) {
            return Ok(page.into_bytes());
        }
        match self.pages.lock().unwrap().get(url) {
            Some((200, body)) => Ok(body.clone().into_bytes()),
            Some((code, _)) => Err(Refusal::Status(*code)),
            None => Err(Refusal::Status(404)),
        }
    }
}

type Answer<'a, T> = futures::future::BoxFuture<'a, Result<T, Refusal>>;

impl Fetch for Stub {
    fn page<'a>(&'a self, url: &'a str) -> Answer<'a, Vec<u8>> {
        Box::pin(self.answer(url))
    }
    fn prefix<'a>(&'a self, url: &'a str, _max: usize) -> Answer<'a, Vec<u8>> {
        Box::pin(self.answer(url))
    }
    fn if_changed<'a>(&'a self, url: &'a str, _known: &'a Validators) -> Answer<'a, Option<(Vec<u8>, Validators)>> {
        Box::pin(async move { Ok(Some((self.answer(url).await?, Validators::default()))) })
    }
    fn room(&self, url: &str) -> usize {
        if self.is_full.load(Ordering::SeqCst) && url.contains("stirileprotv.ro") { 0 } else { usize::MAX }
    }
}

/// An author page of the kind ProTV serves: cards with exact times, and links to other pages.
fn author_page(page: u32, last: u32) -> String {
    let cards: String = (0..48)
        .map(|i| {
            let n = (page - 1) * 48 + i;
            let date = day(2026, 12, 20).adding(-i64::from(n)).iso();
            let video = if i == 0 { "<svg class=\"video-icon\"></svg>" } else { "" };
            format!(
                "<article class=\"article-card\"><a href=\"https://stirileprotv.ro/stiri/actualitate/stirea-numarul-{n}-a-jurnalistului.html\">
                 <h2>Știrea numărul {n} a jurnalistului</h2>{video}<time datetime=\"{date}T10:00:00+02:00\">{date}</time></a></article>"
            )
        })
        .collect();
    format!("<html><body><h1>Sabrina Saghin</h1>{cards}<ul class=\"pagination\"><a href=\"/autor/sabrina-saghin/?page=2\">2</a><a href=\"/autor/sabrina-saghin/?page={last}\">{last}</a></ul></body></html>")
}

fn protv_author(pages: u32) -> Stub {
    let stub = Stub::default();
    for page in 1..=pages {
        stub.set(author_url("sabrina-saghin", page), 200, author_page(page, pages));
    }
    stub
}

fn harvest(reader: &ArchiveReader, q: &Query, cursor: &mut Cursor, pages: u32) -> (Vec<Article>, State) {
    let mut all = Vec::new();
    let mut state = State::Idle;
    for _ in 0..pages {
        let step = block_on(reader.step(Source::Protv, q, cursor, true, &[], now()));
        *cursor = step.cursor;
        state = step.state;
        all.extend(step.articles.unwrap());
        if state != State::HasMore {
            break;
        }
    }
    (all, state)
}

#[test]
fn an_author_archive_goes_on_from_the_next_page_until_the_end() {
    let reader = ArchiveReader::new(Arc::new(protv_author(5)), None);
    let (q, mut cursor) = (query("saghin sabrina", MatchMode::Author, Period::All), Cursor::default());
    let (mut all, state) = harvest(&reader, &q, &mut cursor, 2);
    assert_eq!((all.len(), state), (96, State::HasMore));
    let (rest, state) = harvest(&reader, &q, &mut cursor, 10);
    all.extend(rest);
    assert_eq!((all.len(), state), (240, State::Complete));
    assert_eq!(all.iter().map(|a| &a.id).collect::<HashSet<_>>().len(), 240);
    assert!(all.iter().all(|a| a.author.as_deref() == Some("Sabrina Saghin") && a.has_verified_date()));
    assert_eq!(all.iter().filter(|a| a.has_video == Some(true)).count(), 5);
}

#[test]
fn a_year_goes_straight_to_its_pages_and_keeps_only_its_days() {
    let stub = Arc::new(protv_author(50));
    let reader = ArchiveReader::new(stub.clone(), None);
    let q = query("Sabrina Saghin", MatchMode::Author, Period::Year { year: 2023 });
    let (all, _) = harvest(&reader, &q, &mut Cursor::default(), 12);
    assert_eq!(all.len(), 365);
    assert!(all.iter().all(|a| CalendarDay::containing(a.published_at).year == 2023));
    // The seek and the year's nine pages, not the 22 pages before them.
    assert!(stub.count() <= 24, "{} requests", stub.count());
}

#[test]
fn an_unknown_journalist_is_an_empty_answer_and_a_refusal_is_a_failure() {
    let step = |stub: Stub, source, q| block_on(ArchiveReader::new(Arc::new(stub), None).step(source, &q, &Cursor::default(), false, &[], now()));
    let unknown = step(Stub::default(), Source::Protv, query("Nimeni Altcineva", MatchMode::Author, Period::All));
    assert_eq!(unknown.articles, Some(vec![]));
    assert!(!matches!(unknown.state, State::Failed(_)));
    let refusing = Stub::default();
    refusing.set("https://www.digi24.ro/cautare?q=buget", 429, "");
    let failed = step(refusing, Source::Digi24, query("buget", MatchMode::All, Period::All));
    assert!(failed.articles.is_none() && matches!(failed.state, State::Failed(_)));
}

#[test]
fn the_video_archive_gives_the_clips_of_any_year() {
    let page = fixture("protv_video_archive_2013.html");
    let clips = protv::video_archive_articles(&page, now());
    assert_eq!(clips.len(), 8);
    for a in &clips {
        assert!(protv::is_video_page(&a.url) && a.has_video == Some(true) && !a.title.is_empty(), "{a:?}");
        assert_eq!((CalendarDay::containing(a.published_at), a.precision), (day(2013, 2, 19), Some(Precision::Day)), "{}", a.url);
        assert!(a.image_url.as_deref().is_some_and(|u| u.contains("/img/2013/02/19/") && !u.contains("&amp;")));
    }
    assert_eq!(clips[1].title, "Dumitru Sechelariu, condus pe ultimul drum. Gigi Becali si Miron Cozma au participat la inmormantare");
    assert_eq!(protv::headline("Video - Cutremur în Vrancea", &clips[0].url), "Cutremur în Vrancea");
    assert_eq!(protv::headline("Video - Cutremur în Vrancea", "https://stirileprotv.ro/stiri/a/b.html"), "Video - Cutremur în Vrancea");
    assert!(!protv::is_video_page("https://stirileprotv.ro.protv.md/video/play/a/"));

    // A whole year of the archive: straight to its pages, three at a time.
    let stub = Arc::new(Stub::default());
    let pages = 13_000u32;
    let at_page = |n: u32| now() - i64::from(n) * 12 * 3_600_000;
    stub.answer_with(move |url| {
        let n: u32 = url.strip_prefix("https://stirileprotv.ro/video/arhiva/").map(|r| r.trim_start_matches("?page=").parse().unwrap_or(1))?;
        let d = CalendarDay::containing(at_page(n));
        let card = |i| format!("<div class=\"video-card\"><a href=\"https://stirileprotv.ro/video/play/cutremur-in-vrancea-{n}-{i}/\"><img src=\"https://stirileprotv.ro/img/{:04}/{:02}/{:02}/1/2.webp?w=360&amp;h=1\"></a><h3>Cutremur în Vrancea numărul {n} {i}</h3>", d.year, d.month, d.day);
        Some(format!("{}<a href=\"/video/arhiva/?page=2\">2</a><a href=\"/video/arhiva/?page={pages}\">{pages}</a>", (0..23).map(card).collect::<String>()))
    });
    let reader = ArchiveReader::new(stub.clone(), None);
    let q = query("cutremur", MatchMode::All, Period::Year { year: 2014 });
    let mut cursor = Cursor::default();
    let (clips, state) = harvest(&reader, &q, &mut cursor, 4);
    assert_eq!(state, State::HasMore);
    assert!(clips.len() >= 23 && clips.iter().all(|a| CalendarDay::containing(a.published_at).year == 2014), "{} clips", clips.len());
    assert!(stub.count() <= 22, "{} requests", stub.count());
}

#[test]
fn a_topic_list_finds_the_right_topics() {
    let known: Vec<String> = ["traian-basescu", "basescu", "accident", "brasov", "accident-rutier", "cutremur-vrancea", "an"].map(str::to_string).into();
    let find = |text: &str| protv::topics(&known, &newsro_core::search::terms(text));
    assert_eq!(find("Băsescu").whole, ["basescu", "traian-basescu"]);
    let mixed = find("accident brasov");
    assert!(!mixed.is_listed && mixed.whole.is_empty());
    assert_eq!(mixed.partial, ["accident", "brasov"]);
    assert_eq!(find("cutrem vrancea").whole, ["cutremur-vrancea"]);
    let list = sitemap_entries(b"<url><loc>https://stirileprotv.ro/stiri-despre/cutremur/</loc></url><url><loc>https://protv.md/stiri-despre/x/</loc></url><url><loc>https://stirileprotv.ro/stiri/politic/</loc></url>");
    assert_eq!(protv::topic_slugs(&list), ["cutremur"]);
}

#[test]
fn where_a_year_begins_in_the_long_lists_measured_in_december_2026() {
    let page_of = |y, m, d| newsro_core::protv_list::estimate(day(y, m, d).start(), day(2026, 12, 26).start());
    assert!((10_110..=10_126).contains(&page_of(2012, 5, 15)), "{}", page_of(2012, 5, 15));
    assert_eq!(page_of(2008, 7, 1), page_of(2008, 7, 28));
    assert_eq!(page_of(2026, 12, 26), 1);
    let clips = |y| protv::video_archive_page(day(y, 1, 1).start(), day(2026, 12, 24).start());
    assert_eq!(clips(2017), 7020);
    assert!((9_000..9_600).contains(&clips(2014)), "{}", clips(2014));
}

#[test]
fn a_month_that_did_not_answer_is_asked_for_again_before_the_end() {
    let stub = Arc::new(Stub::default());
    let url = |m: u32| format!("https://stirileprotv.ro/sitemap/2021.{m:02}.xml");
    for m in 1..=12u32 {
        let date = format!("2021-{m:02}-12T10:00:00+02:00");
        stub.set(url(m), 200, sitemap(&[(&format!("stiri/politic/bugetul-lunii-{m}"), &date)]));
    }
    stub.set(url(5), 503, "");
    let reader = ArchiveReader::new(stub.clone(), None);
    let q = query("bugetul", MatchMode::All, Period::Year { year: 2021 });
    let (mut cursor, mut all) = (Cursor::default(), Vec::new());
    let mut last = State::Idle;
    for _ in 0..6 {
        let step = block_on(reader.step(Source::Protv, &q, &cursor, true, &[], now()));
        cursor = step.cursor;
        last = step.state;
        all.extend(step.articles.unwrap_or_default());
        if matches!(last, State::Failed(_)) {
            break;
        }
    }
    assert_eq!(all.len(), 11, "the other months are shown");
    assert!(matches!(last, State::Failed(_)), "a hole is never called the end: {last:?}");
    stub.set(url(5), 200, sitemap(&[("stiri/politic/bugetul-lunii-5", "2021-05-12T10:00:00+03:00")]));
    let (rest, state) = harvest(&reader, &q, &mut cursor, 4);
    assert_eq!((rest.len(), state), (1, State::Complete));
}

#[test]
fn a_past_month_is_read_once_survives_a_restart_and_answers_offline() {
    let folder = std::env::temp_dir().join(format!("newsro-sitemaps-{}", std::process::id()));
    let url = "https://stirileprotv.ro/sitemap/2021.09.xml";
    let stub = Arc::new(Stub::default());
    stub.set(url, 200, sitemap(&[("stiri/politic/sedinta-de-guvern-pe-tema-bugetului", "2021-09-12T10:00:00+03:00")]));
    let closed = Some(day(2021, 10, 1).start());
    let read = |fetch: Arc<Stub>, folder, now| block_on(ArchiveReader::new(fetch, folder).sitemap(url, closed, now));
    for _ in 0..2 {
        assert_eq!(read(stub.clone(), Some(folder.clone()), now()).unwrap().len(), 1);
    }
    assert_eq!(stub.count(), 1);
    let offline = Arc::new(Stub::default());
    assert_eq!(read(offline.clone(), Some(folder.clone()), now() + 90 * 86_400_000).unwrap().len(), 1);
    assert!(read(offline, None, now()).is_err());
    let _ = std::fs::remove_dir_all(folder);
}

fn engine(stub: Arc<Stub>) -> Arc<Engine> {
    let config = EngineConfig::default();
    let http = Http::new(config.source_budget);
    Arc::new(Engine::with_fetch(Arc::new(Store::in_memory().unwrap()), None, config, http, Fetchers::only(stub)))
}

struct Running {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    shown: tokio::sync::mpsc::UnboundedReceiver<Snapshot>,
}

impl Running {
    fn start(engine: &Arc<Engine>, q: Query, deep: Option<bool>) -> Running {
        let (commands, inbox) = tokio::sync::mpsc::unbounded_channel();
        let (out, shown) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(research::run(engine.clone(), q, deep, inbox, move |s| {
            let _ = out.send(s);
        }));
        Running { commands, shown }
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let mut last = None;
        let wait = async {
            loop {
                let s = self.shown.recv().await.expect("the search ended");
                if done(&s) {
                    return s;
                }
                last = Some(s);
            }
        };
        let found = tokio::time::timeout(Duration::from_secs(20), wait).await;
        found.unwrap_or_else(|_| panic!("never happened: {what}, only {last:#?}"))
    }
}

#[test]
fn a_whole_search_reads_deep_filters_pauses_and_goes_on() {
    block_on(async {
        let stub = Arc::new(Stub { delay: Some(Duration::from_millis(60)), ..protv_author(40) });
        let engine = engine(stub.clone());
        let q = Query { sort: Sort::Newest, ..query("Sabrina Saghin", MatchMode::Author, Period::All) };
        let mut search = Running::start(&engine, q, None);

        // A hidden window changes nothing for the archives that were asked for.
        search.until("the start", |_| true).await;
        engine.suspend();
        search.commands.send(Command::Hidden(true)).unwrap();
        let behind = search.until("the first pages", |s| s.found > 0).await;
        assert!(behind.progress.is_some(), "still reading");
        search.commands.send(Command::Hidden(false)).unwrap();
        engine.resume();

        // The computer goes to sleep in the middle of the reading: requests stop, and nothing runs.
        search.commands.send(Command::Pause).unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let asked = stub.count();
        while search.shown.try_recv().is_ok() {}
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(stub.count(), asked, "no request while the computer sleeps");
        assert!(search.shown.try_recv().is_err(), "nothing to show while the computer sleeps");
        search.commands.send(Command::Resume).unwrap();

        let done = search.until("the deep reading", |s| s.progress.is_none() && s.found >= 12 * 48).await;
        assert!(done.is_deep && done.can_load_older);
        assert!(done.articles.len() == research::SHOWN_STEP && done.articles[0].published_at > done.articles[1].published_at);
        assert!(done.outlets.iter().any(|o| o.source == Source::Protv && o.state == "hasMore" && o.count == done.found));
        assert!(done.outlets.iter().any(|o| o.source == Source::Hotnews && o.state == "failed"), "a search that answers 404 is a fault: {:?}", done.outlets);

        search.commands.send(Command::Older).unwrap();
        let older = search.until("older pages", |s| !s.is_loading_older && s.found > done.found).await;
        // A pause may have cost one page of the count, never a story.
        assert!((done.found + 48..=done.found + 144).contains(&older.found), "{} then {}", done.found, older.found);

        search.commands.send(Command::Filter { sort: Sort::Oldest, sources: vec![Source::Protv], video_only: true }).unwrap();
        let videos = search.until("the videos", |s| s.found < 100).await;
        assert!(videos.found > 0 && videos.found == videos.video_count);
        assert!(videos.articles.iter().all(|a| a.has_video == Some(true)));
        // What was found is in the local index for the next search.
        let filter = Filter { mode: MatchMode::Author, ..Default::default() };
        assert_eq!(engine.store().search_filtered("Saghin", &filter, 5, 0).unwrap().len(), 5);
    });
}

#[test]
fn a_hit_whose_page_never_mentions_the_words_is_dropped_and_never_stored() {
    block_on(async {
        let stub = Arc::new(Stub::default());
        let post = |slug: &str, title: &str| format!(r#"{{"date":"2025-12-05T10:00:00","link":"https://hotnews.ro/{slug}-1234567","title":{{"rendered":"{title}"}},"excerpt":{{"rendered":""}}}}"#);
        let url = "https://hotnews.ro/wp-json/wp/v2/posts?search=urs&page=1&per_page=100&orderby=relevance&_fields=date,date_gmt,link,title,excerpt,jetpack_featured_media_url,parsely";
        stub.set(url, 200, format!("[{},{},{}]", post("un-urs-la-brasov", "Un urs a coborât la Brașov"), post("a-despre-altceva", "O știre despre altceva"), post("b-cu-ursul-in-text", "Alertă într-o stațiune")));
        let page = |text: &str| format!("<html><head><meta property=\"og:title\" content=\"T\"></head><body><aside>Un urs în bara laterală</aside><article><p>{text}</p></article></body></html>");
        stub.set("https://hotnews.ro/un-urs-la-brasov-1234567", 200, page("Un urs a coborât în oraș."));
        stub.set("https://hotnews.ro/a-despre-altceva-1234567", 200, page("Parlamentul a votat o lege nouă."));
        stub.set("https://hotnews.ro/b-cu-ursul-in-text-1234567", 200, page("Turiștii au văzut un urs lângă pârtie."));
        let engine = engine(stub);
        let mut search = Running::start(&engine, query("urs", MatchMode::All, Period::All), None);
        let done = search.until("the pages read", |s| s.progress.is_none() && s.found == 2).await;
        assert!(!done.articles.iter().any(|a| a.title.contains("altceva")));
        let stored = engine.store().between(0, now_ms(), &[]).unwrap();
        assert_eq!(stored.len(), 2, "{:?}", stored.iter().map(|a| &a.title).collect::<Vec<_>>());
    });
}

/// The page of one story, with or without a video of its own.
fn story_page(title: &str, has_video: bool) -> String {
    let video = if has_video { r#"<script type="application/ld+json">{"@type":"VideoObject","name":"x","contentUrl":"https://mn1.protv.ro/x.mp4"}</script>"# } else { "" };
    format!("<html><head><meta property=\"og:title\" content=\"{title}\">{video}</head><body><article><h1>{title}</h1><p>Un urs a fost văzut lângă drum, spun martorii.</p></article></body></html>")
}

const MONTH: &str = "https://stirileprotv.ro/sitemap/2019.05.xml";

#[test]
fn a_month_of_one_part_of_the_site_needs_no_words_and_asks_only_that_site() {
    block_on(async {
        let stub = Arc::new(Stub::default());
        // The list of the part, with a guest from another part of the site.
        let card = |path: &str, title: &str, date: &str| {
            format!("<article class=\"article-card\"><a href=\"https://stirileprotv.ro/{path}.html\"><h2>{title}</h2><time datetime=\"{date}T10:00:00+03:00\">{date}</time></a></article>")
        };
        let pages = [
            card("stiri/inspectorul-pro/ce-am-gasit-ieri-in-piata-obor", "Ce am găsit ieri în Piața Obor", "2026-12-20"),
            card("stiri/inspectorul-pro/ce-am-gasit-in-carnatii-din-piata", "Ce am găsit în cârnații din piață", "2019-05-14") + &card("stiri/politic/premierul-a-prezentat-noul-buget", "Premierul a prezentat noul buget", "2019-05-13"),
            card("emisiuni-integrale/inspectorul-pro/editia-din-doua-mai", "Ediția din 2 mai", "2019-05-02") + &card("stiri/inspectorul-pro/ce-am-gasit-in-aprilie", "Ce am găsit în aprilie", "2019-04-14"),
        ];
        for (index, cards) in pages.iter().enumerate() {
            let page = index + 1;
            let html = format!("<html><body><h1>Inspectorul PRO</h1>{cards}<ul class=\"pagination\"><a href=\"/stiri/inspectorul-pro/?page=2\">2</a><a href=\"/stiri/inspectorul-pro/?page=3\">3</a></ul></body></html>");
            let first = "https://stirileprotv.ro/stiri/inspectorul-pro/";
            stub.set(if page == 1 { first.to_string() } else { format!("{first}?page={page}") }, 200, html);
        }
        let engine = engine(stub.clone());
        let q = Query { is_browsing: true, subsites: ["inspectorul-pro".to_string()].into(), sources: vec![Source::Protv], sort: Sort::Newest, ..query("", MatchMode::All, range((2019, 5, 1), (2019, 5, 31))) };
        let mut search = Running::start(&engine, q, None);
        let done = search.until("the month", |s| s.progress.is_none() && s.found > 0).await;
        assert_eq!(done.articles.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Ce am găsit în cârnații din piață", "Ediția din 2 mai"]);
        let asked = stub.asked.lock().unwrap();
        assert!(asked.iter().all(|url| url.contains("//stirileprotv.ro/")), "{asked:?}");
    });
}

#[test]
fn hidden_rows_of_a_site_without_room_wait_for_older_and_hold_nobody_up() {
    block_on(async {
        let stub = Arc::new(Stub::default());
        stub.is_full.store(true, Ordering::SeqCst);
        let bear = "https://stirileprotv.ro/stiri/actualitate/un-urs-a-coborat-in-oras-la-brasov.html";
        stub.set(MONTH, 200, sitemap(&[("stiri/actualitate/un-urs-a-coborat-in-oras-la-brasov", "2019-05-14T10:00:00+03:00")]));
        stub.set(bear, 200, story_page("Un urs a coborât în oraș la Brașov", true));
        stub.answer_with(|url| {
            let found = r#"[{"date":"2019-05-14T10:00:00","link":"https://hotnews.ro/urs-1234567","title":{"rendered":"Un urs pe pârtie"},"excerpt":{"rendered":""}}]"#;
            (url.starts_with("https://hotnews.ro/wp-json/") && url.contains("page=1&")).then(|| found.to_string())
        });
        stub.set("https://hotnews.ro/urs-1234567", 200, story_page("Un urs pe pârtie", false));
        let engine = engine(stub.clone());
        let q = Query { video_only: true, sort: Sort::Newest, ..query("urs", MatchMode::All, range((2019, 5, 1), (2019, 5, 31))) };
        let mut search = Running::start(&engine, q, None);
        let was_read = |url: &str| stub.asked.lock().unwrap().iter().any(|u| u == url);
        let done = search.until("the other outlet's page", |s| s.progress.is_none() && s.checking == 0 && was_read("https://hotnews.ro/urs-1234567")).await;
        assert!(done.found == 0 && done.can_load_older && !was_read(bear));
        stub.is_full.store(false, Ordering::SeqCst);
        search.commands.send(Command::Older).unwrap();
        let found = search.until("the video", |s| s.found == 1).await;
        assert_eq!(found.articles[0].url, bear);
    });
}

#[test]
fn a_story_the_site_lost_is_read_from_the_copy_it_was_found_by() {
    block_on(async {
        let stub = Arc::new(Stub::default());
        let engine = engine(stub.clone());
        let mut lost = story("inundatii-in-moldova-dupa-ploile-de-ieri", Source::Protv, None, at("2010-06-30T10:00:00+03:00"), Precision::Day);
        assert!(engine.saved_copy(&lost.id).await.is_none(), "unknown");
        let copy = format!("https://web.archive.org/web/20100701120000id_/{}", lost.url);
        lost.archived_copy_url = Some(copy.clone());
        engine.store().upsert_articles(&mut [lost.clone()]).unwrap();
        assert!(engine.saved_copy(&lost.id).await.is_none(), "the archive does not answer");
        stub.set(copy.clone(), 200, fixture("protv-archive/protv_archive_2012_1.html"));
        let content = engine.saved_copy(&lost.id).await.expect("the copy");
        assert!(content.method != ExtractionMethod::FeedSummary && content.word_count() > 30, "{content:?}");
        assert_eq!(content.archived_copy_url.as_deref(), Some(copy.as_str()));
        // Kept on this computer, still as a copy; the date of the story stays its own.
        let kept = engine.store().offline_copy(&lost.id).unwrap().expect("kept");
        assert_eq!(kept.archived_copy_url, Some(copy));
        assert_eq!(engine.store().get(&lost.id).unwrap().unwrap().published_at, lost.published_at);
    });
}
