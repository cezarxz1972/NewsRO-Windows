//! Any day of Știrile ProTV, July 2008 to today, against a small stand-in of the site: the list,
//! the monthly files, topic pages, and copies of pages the site lost.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use newsro_core::archive::ArchiveStatus;
use newsro_core::dates::{parse_romanian_date, to_local, CalendarDay};
use newsro_core::day_archive::Stop;
use newsro_core::edition::Again;
use newsro_core::model::{Article, Precision, Source};
use newsro_core::net::Http;
use newsro_core::protv;
use newsro_core::protv_archive::{ProTvArchive, Progress, Tier, Wanted};
use newsro_core::protv_recovery::Recovery;
use newsro_core::reader::{ArchiveReader, Fetch, Refusal};
use newsro_core::service::{Engine, EngineConfig, Fetchers};
use newsro_core::store::Store;
use newsro_core::subsites;
use newsro_core::text::canonical;

fn day(year: i32, month: u32, day: u32) -> CalendarDay {
    CalendarDay::new(year, month, day).unwrap()
}

/// (page, day) of "Ultimele știri" as measured on 26 December 2026.
const MEASURED: [(f64, (i32, u32, u32)); 27] = [
    (1.0, (2026, 12, 26)), (500.0, (2026, 6, 3)), (1000.0, (2025, 10, 22)), (1500.0, (2025, 3, 15)), (2000.0, (2024, 7, 25)), (2500.0, (2024, 1, 3)),
    (3000.0, (2023, 5, 30)), (3500.0, (2022, 10, 2)), (4000.0, (2022, 1, 4)), (4500.0, (2021, 3, 23)), (5000.0, (2020, 6, 9)), (5500.0, (2019, 8, 27)),
    (6000.0, (2018, 12, 23)), (6500.0, (2018, 4, 23)), (7000.0, (2017, 7, 15)), (7500.0, (2016, 8, 13)), (8000.0, (2015, 9, 19)), (8500.0, (2014, 11, 2)),
    (9000.0, (2013, 12, 14)), (9500.0, (2013, 4, 4)), (10_000.0, (2012, 7, 11)), (10_500.0, (2011, 9, 5)), (11_000.0, (2010, 10, 27)),
    (11_500.0, (2009, 12, 16)), (12_000.0, (2009, 2, 12)), (12_200.0, (2008, 10, 30)), (12_384.0, (2008, 7, 29)),
];
const PER_PAGE: usize = 48;
const SECTIONS: [&str; 5] = ["stiri/actualitate/", "stiri/inspectorul-pro/", "show-buzz/horoscop/", "stiri/politic/", ""];

/// 27 December 2026, 10:00.
fn now() -> i64 {
    day(2026, 12, 27).at_hour(10)
}

/// stirileprotv.ro in small: every story from July 2008 to December 2026 at the dates measured on
/// the real list, with `extra` more pages at the front than the app expects, so that no page is
/// where its calendar says.
#[derive(Clone, Copy, Default)]
struct Site {
    extra: usize,
}

impl Site {
    fn pages(self) -> usize {
        12_384 + self.extra
    }

    /// Story 0 is the newest.
    fn date(self, story: usize) -> i64 {
        let page = story as f64 / PER_PAGE as f64 + 1.0 - self.extra as f64;
        if page <= 1.0 {
            return now() - story as i64 * 60_000;
        }
        let after = MEASURED.iter().position(|(p, _)| *p >= page).unwrap_or(MEASURED.len() - 1);
        let (from, to) = (MEASURED[after.saturating_sub(1)], MEASURED[after]);
        let share = if to.0 > from.0 { (page - from.0) / (to.0 - from.0) } else { 0.0 };
        let end = |(y, m, d): (i32, u32, u32)| day(y, m, d).next_start() - 60_000;
        end(from.1) + ((end(to.1) - end(from.1)) as f64 * share) as i64
    }

    fn url(self, story: usize) -> String {
        format!("https://stirileprotv.ro/{}stirea-cu-numarul-{story}-din-arhiva.html", SECTIONS[story % SECTIONS.len()])
    }

    fn card(self, story: usize) -> String {
        let title = if story.is_multiple_of(7) { format!("Paula Herlo, despre dosarul {story}") } else { format!("Stirea cu numarul {story} din arhiva") };
        let video = if story.is_multiple_of(3) { "<span class=\"video-icon\"></span>" } else { "" };
        format!(
            "<article class=\"article-card category-card \">\n<a href=\"{}\"><div class=\"article-img-wrapper\"><img src=\"https://stirileprotv.ro/img/{story}.jpg?w=360\" alt=\"\"></div>\
             {video}<div class=\"text-wrapper\"><h2>{title}</h2><time datetime=\"{}\" class=\"article-date\">x</time></div></a></article>",
            self.url(story),
            to_local(self.date(story)).to_rfc3339()
        )
    }

    fn page(self, number: usize) -> Option<String> {
        if !(1..=self.pages()).contains(&number) {
            return None;
        }
        let cards: String = ((number - 1) * PER_PAGE..number * PER_PAGE).map(|s| self.card(s)).collect();
        let foreign = "<article class=\"article-card category-card \"><a href=\"https://protv.md/stiri/o-stire-de-la-chisinau.html\"><h2>O stire de la Chisinau</h2></a></article>\
            <article class=\"article-card category-card \"><a href=\"https://adevarul.ro/stiri/articol-de-la-parteneri.html\"><h2>Articol de la parteneri</h2></a></article>\
            <article class=\"article-card category-card \"><a href=\"https://stirileprotv.ro/redirect?url=https://protv.md/a.html\"><h2>Trimitere catre alt site</h2></a></article>";
        let last = self.pages();
        Some(format!("<html><body>{cards}{foreign}<div class=\"pagination\"><a href=\"https://stirileprotv.ro/ultimele-stiri/?page={last}\">{last}</a></div></body></html>"))
    }

    /// Every story of the days, as the list has them.
    fn all(self, first: CalendarDay, last: CalendarDay) -> HashSet<String> {
        let stories = self.pages() * PER_PAGE;
        let (mut low, mut high) = (0, stories);
        while low < high {
            let middle = (low + high) / 2;
            if self.date(middle) >= last.next_start() { low = middle + 1 } else { high = middle }
        }
        (low..stories).take_while(|s| self.date(*s) >= first.start()).map(|s| canonical(&self.url(s))).collect()
    }
}

type Others = Box<dyn Fn(&str) -> Result<Vec<u8>, Refusal> + Send + Sync>;

/// Answers for the site and for anything else a test adds; notes every request.
struct Stub {
    site: Option<Site>,
    others: Others,
    asked: Mutex<Vec<String>>,
}

impl Stub {
    fn site(site: Site) -> Arc<Stub> {
        Stub::with(Some(site), |_| Err(Refusal::Status(404)))
    }

    fn with(site: Option<Site>, others: impl Fn(&str) -> Result<Vec<u8>, Refusal> + Send + Sync + 'static) -> Arc<Stub> {
        Arc::new(Stub { site, others: Box::new(others), asked: Mutex::default() })
    }

    fn asked(&self, text: &str) -> Vec<String> {
        self.asked.lock().unwrap().iter().filter(|u| u.contains(text)).cloned().collect()
    }
}

impl Fetch for Stub {
    fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(url.to_string());
            tokio::task::yield_now().await;
            match self.site.filter(|_| url.starts_with("https://stirileprotv.ro/ultimele-stiri/")) {
                Some(site) => {
                    let number = url.split_once("?page=").map_or(1, |(_, n)| n.parse().unwrap());
                    site.page(number).map(String::into_bytes).ok_or(Refusal::Status(404))
                }
                None => (self.others)(url),
            }
        })
    }
}

fn archive(fetch: Arc<Stub>, store: Option<Arc<Store>>, wayback: Option<Arc<Stub>>) -> ProTvArchive {
    let reader = Arc::new(ArchiveReader::new(fetch.clone(), None));
    let recovery = wayback.map(|w| Recovery::new(fetch.clone(), w));
    ProTvArchive::new(fetch, reader, store, recovery)
}

fn ids(articles: &[Article]) -> HashSet<String> {
    articles.iter().map(|a| a.id.clone()).collect()
}

fn printed(at: i64) -> String {
    to_local(at).format("%Y-%m-%d %H:%M").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_year_is_read_whole_within_a_few_pages_of_the_first_guess() {
    for extra in [0, 300] {
        let site = Site { extra };
        for year in 2008..=2026 {
            let (stub, wanted) = (Stub::site(site), day(year, if year == 2008 { 9 } else { 5 }, 14));
            let found = archive(stub.clone(), None, None).read(&Wanted::days(wanted, wanted), now(), |_| {}).await;
            assert_eq!(ids(&found.articles), site.all(wanted, wanted), "{year}");
            assert!(found.articles.len() >= 20 && found.is_complete && found.failure.is_none(), "{year}: {}", found.articles.len());
            assert_eq!(found.tiers, BTreeSet::from([Tier::List]), "{year}");
            // Pages looked at besides the ones that hold the day.
            let (read, holding) = (stub.asked("ultimele-stiri").len(), found.articles.len() / PER_PAGE + 2);
            assert!(read <= holding + 6, "{year}: {read} pages for {}", found.articles.len());
            assert!(found.articles.iter().all(|a| subsites::is_allowed(&a.url) && a.url.starts_with("https://stirileprotv.ro/")), "{year}");
            assert!(found.articles.windows(2).all(|w| w[0].published_at >= w[1].published_at), "{year}");
        }
    }
}

#[tokio::test]
async fn a_stretch_of_days_and_the_ends_of_the_archive() {
    let (site, stub) = (Site::default(), Stub::site(Site::default()));
    let archive = archive(stub.clone(), None, None);
    let read = |a, b| {
        let archive = &archive;
        async move { archive.read(&Wanted::days(a, b), now(), |_| {}).await }
    };
    let (first, last) = (day(2014, 12, 1), day(2014, 12, 5));
    assert_eq!(ids(&read(first, last).await.articles), site.all(first, last));
    // Before the archive begins there is nothing to ask for.
    let asked = stub.asked("").len();
    let before = read(day(2007, 1, 1), day(2007, 1, 3)).await;
    assert!(before.articles.is_empty() && before.is_complete && before.pages == 0);
    assert_eq!(stub.asked("").len(), asked);
    // Its first day is on the last page.
    let start = protv::first_day();
    assert_eq!(ids(&read(day(2008, 1, 1), start).await.articles), site.all(start, start));
    let today = CalendarDay::containing(now());
    assert_eq!(ids(&read(today, today).await.articles), site.all(today, today));
}

#[tokio::test]
async fn part_of_the_site_words_journalist_and_video() {
    let archive = archive(Stub::site(Site::default()), None, None);
    let on = day(2013, 5, 14);
    let read = |change: fn(&mut Wanted)| {
        let mut wanted = Wanted::days(on, on);
        change(&mut wanted);
        let archive = &archive;
        async move { archive.read(&wanted, now(), |_| {}).await.articles }
    };
    let all = read(|_| {}).await;
    let inspector = read(|w| w.subsites = ["inspectorul-pro".to_string()].into()).await;
    assert!(!inspector.is_empty() && inspector.len() < all.len());
    assert!(inspector.iter().all(|a| a.url.contains("/stiri/inspectorul-pro/") && subsites::outlet_label(a) == "Știrile ProTV · Inspectorul PRO"));
    // "Show Buzz" also means its horoscope.
    let show_buzz = read(|w| w.subsites = ["show-buzz".to_string()].into()).await;
    assert!(show_buzz.iter().all(|a| subsites::of_article(a).unwrap().id == "horoscop"));
    let counted = |wanted: fn(&Article) -> bool| all.iter().filter(|a| wanted(a)).count();
    assert_eq!(show_buzz.len(), counted(|a| a.url.contains("/horoscop/")));
    assert_eq!(read(|w| w.words = "dosarul".into()).await.len(), counted(|a| a.title.contains("dosarul")));
    assert_eq!(read(|w| w.author = "Paula Herlo".into()).await.len(), counted(|a| a.title.contains("Paula Herlo")));
    let videos = read(|w| w.video_only = true).await;
    assert!(!videos.is_empty() && videos.len() == counted(|a| a.has_video == Some(true)));
}

#[tokio::test]
async fn a_topic_page_adds_the_stories_whose_headline_does_not_name_the_journalist() {
    const ADDRESS: &str = "https://stirileprotv.ro/stiri/social/copiii-uitati-din-spitale-un-reportaj-vechi.html";
    let stub = Stub::with(Some(Site::default()), |url| {
        if !url.contains("/stiri-despre/paula-herlo/") {
            return Err(Refusal::Status(404));
        }
        Ok(format!(
            "<html><body><article class=\"article-card category-card \"><a href=\"{ADDRESS}\"><h2>Copiii uitati din spitale</h2>\
             <time datetime=\"2012-05-14T20:15:00+03:00\">x</time></a></article></body></html>"
        )
        .into_bytes())
    });
    let on = day(2012, 5, 14);
    let found = archive(stub, None, None).read(&Wanted { author: "Paula Herlo".into(), ..Wanted::days(on, on) }, now(), |_| {}).await;
    let story = found.articles.iter().find(|a| a.url == ADDRESS).unwrap();
    assert_eq!(story.tagged_person.as_deref(), Some("Paula Herlo"));
    assert_eq!(story.author, None, "the page is not signed by the journalist, and nothing says it is");
}

#[tokio::test]
async fn from_2017_the_months_file_fills_in_and_a_list_that_breaks_off_does_not_hide_it() {
    fn month(url: &str) -> Result<Vec<u8>, Refusal> {
        if url.contains("ultimele") {
            return Err(Refusal::Status(503));
        }
        if !url.ends_with("/sitemap/2018.05.xml") {
            return Err(Refusal::Status(404));
        }
        let mut entries: Vec<(String, String)> = (1..=3).map(|i| (format!("https://stirileprotv.ro/stiri/social/din-harta-site-ului-{i}.html"), format!("2018-05-14T1{i}:00:00+03:00"))).collect();
        entries.push(("https://stirileprotv.ro/stiri/social/din-alta-zi-a-lunii.html".into(), "2018-05-20T10:00:00+03:00".into()));
        entries.push(("https://protv.md/stiri/a-ajuns-gresit-aici.html".into(), "2018-05-14T10:00:00+03:00".into()));
        let urls: String = entries.iter().map(|(u, d)| format!("<url><loc>{u}</loc><lastmod>{d}</lastmod></url>")).collect();
        Ok(format!("<?xml version=\"1.0\"?><urlset>{urls}</urlset>").into_bytes())
    }
    let on = day(2018, 5, 14);
    let broken = archive(Stub::with(None, month), None, None).read(&Wanted::days(on, on), now(), |_| {}).await;
    assert_eq!((broken.articles.len(), &broken.tiers), (3, &BTreeSet::from([Tier::Sitemap])));
    assert!(broken.is_complete && broken.failure.is_some());

    let site = Site::default();
    let both = archive(Stub::with(Some(site), month), None, None).read(&Wanted::days(on, on), now(), |_| {}).await;
    // The list was read whole, and the site has none of the three any more.
    assert!(both.is_complete);
    assert_eq!(ids(&both.articles), site.all(on, on));
}

/// A page of today's site, as its metadata dates it.
fn page(title: &str, published: &str, address: &str) -> Vec<u8> {
    format!(
        "<html><head><title>{title}</title><link rel=\"canonical\" href=\"{address}\"><meta property=\"og:title\" content=\"{title}\">\
         <meta property=\"article:published_time\" content=\"{published}\"></head><body><h1>{title}</h1><p>Textul știrii.</p></body></html>"
    )
    .into_bytes()
}

#[tokio::test]
async fn a_story_only_the_months_file_has_on_a_day_is_dated_by_its_own_page() {
    const BASE: &str = "https://stirileprotv.ro/stiri/social/";
    const MOVED: &str = "https://stirileprotv.ro/stiri/actualitate/mutata-la-alta-sectiune.html";
    let (on, site) = (day(2023, 5, 14), Site::default());
    let names = ["publicata-in-ziua-ceruta", "publicata-cu-o-zi-inainte", "mutata-la-alta-sectiune", "trimisa-la-prima-pagina", "scoasa-dar-salvata", "site-ul-nu-raspunde"];
    let file: String = names.iter().map(|n| format!("<url><loc>{BASE}{n}.html</loc><lastmod>2023-05-14T10:53:44+03:00</lastmod></url>")).collect();
    let stub = Stub::with(Some(site), move |url| match url {
        u if u.ends_with("/sitemap/2023.05.xml") => Ok(format!("<?xml version=\"1.0\"?><urlset>{file}</urlset>").into_bytes()),
        u if u.contains(names[0]) => Ok(page("O știre publicată în ziua cerută", "2023-05-14T09:12:00+03:00", u)),
        u if u.contains(names[1]) => Ok(page("O știre publicată cu o zi înainte", "2023-05-13T21:29:00+03:00", u)),
        u if u.contains(names[2]) => Ok(page("O știre mutată la altă secțiune", "2023-05-14T08:00:00+03:00", MOVED)),
        u if u.contains(names[3]) => Ok(b"<html><head><link rel=\"canonical\" href=\"https://stirileprotv.ro/\"></head><body><h1>Stirile ProTV</h1></body></html>".to_vec()),
        u if u.contains(names[5]) => Err(Refusal::Status(503)),
        _ => Err(Refusal::Status(404)),
    });
    let wayback = Stub::with(None, |url| {
        if url == format!("https://web.archive.org/web/20230514075344id_/{BASE}scoasa-dar-salvata.html") {
            return Ok(old_page("O știre scoasă, dar salvată", "14 mai 2023, 07:05"));
        }
        Err(Refusal::NoAnswer)
    });
    // A search had read the month's file before.
    let store = Arc::new(Store::in_memory().unwrap());
    let volume = protv::Volume { urls: Vec::new(), first: on, last: on };
    let entries: Vec<_> = names.iter().map(|n| newsro_core::archive::SitemapEntry { url: format!("{BASE}{n}.html"), date: Some(on.start() + 39_224_000), is_publication: false, title: None, image_url: None }).collect();
    store.upsert_articles_at(&mut volume.articles(&entries, Source::Protv), now()).unwrap();

    let archive = archive(stub.clone(), Some(store.clone()), Some(wayback));
    let read = || async { archive.read(&Wanted::days(on, on), now(), |_| {}).await.articles };
    let (found, listed) = (read().await, site.all(on, on));
    let extra: Vec<&Article> = found.iter().filter(|a| !listed.contains(&a.id)).collect();
    let of = |name: &str| extra.iter().find(|a| a.url.contains(name)).copied();
    assert_eq!(extra.len(), 4, "{:?}", extra.iter().map(|a| &a.url).collect::<Vec<_>>());
    let own_time = of(names[0]).unwrap();
    assert_eq!((printed(own_time.published_at).as_str(), own_time.title.as_str()), ("2023-05-14 09:12", "O știre publicată în ziua cerută"));
    assert_eq!(of(names[2]).unwrap().url, MOVED);
    assert!(of(names[4]).unwrap().archived_copy_url.is_some());
    assert_eq!(of(names[5]).unwrap().precision, Some(Precision::Day));
    // The index knows it too, so the day is not filled with them again.
    let slugs = |day| store.articles_on(day, Source::Protv).unwrap().iter().map(|a| newsro_core::text::slug(&a.url)).collect::<Vec<_>>();
    assert_eq!(slugs(day(2023, 5, 13)), [names[1]]);
    let mut kept = slugs(on);
    kept.sort();
    assert_eq!(kept, ["mutata-la-alta-sectiune", "publicata-in-ziua-ceruta", "scoasa-dar-salvata", "site-ul-nu-raspunde"]);
    assert_eq!(store.get(&canonical(&format!("{BASE}{}.html", names[3]))).unwrap().unwrap().precision, Some(Precision::Unknown));
    // Asked once: only the one that did not answer is tried again.
    let asked = names.map(|n| stub.asked(n).len());
    let again = read().await;
    assert_eq!(ids(&again), ids(&found));
    assert_eq!(again.iter().filter(|a| a.archived_copy_url.is_some()).count(), 1);
    assert_eq!(names.map(|n| stub.asked(n).len()).iter().zip(asked).map(|(now, then)| now - then).collect::<Vec<_>>(), [0, 0, 0, 0, 0, 1]);
}

/// The same through "Ediție pe dată": what turned out to be of another day, or lost, leaves the page
/// and does not come back from the index.
#[tokio::test]
async fn an_edition_drops_the_stories_the_months_file_dated_by_an_edit() {
    const BASE: &str = "https://stirileprotv.ro/stiri/social/";
    let on = day(2023, 5, 14);
    let names = ["publicata-cu-o-zi-inainte", "trimisa-la-prima-pagina"];
    let file: String = names.iter().map(|n| format!("<url><loc>{BASE}{n}.html</loc><lastmod>2023-05-14T10:53:44+03:00</lastmod></url>")).collect();
    let stub = Stub::with(Some(Site::default()), move |url| match url {
        u if u.ends_with("/sitemap/2023.05.xml") => Ok(format!("<?xml version=\"1.0\"?><urlset>{file}</urlset>").into_bytes()),
        u if u.contains(names[0]) => Ok(page("O știre publicată cu o zi înainte", "2023-05-13T21:29:00+03:00", u)),
        u if u.contains(names[1]) => Ok(b"<html><head><link rel=\"canonical\" href=\"https://stirileprotv.ro/\"></head><body><h1>Stirile ProTV</h1></body></html>".to_vec()),
        _ => Err(Refusal::Status(404)),
    });
    let store = Arc::new(Store::in_memory().unwrap());
    let volume = protv::Volume { urls: Vec::new(), first: on, last: on };
    let entries = names.map(|n| newsro_core::archive::SitemapEntry { url: format!("{BASE}{n}.html"), date: Some(on.start() + 39_224_000), is_publication: false, title: None, image_url: None });
    store.upsert_articles_at(&mut volume.articles(&entries, Source::Protv), now()).unwrap();

    let config = EngineConfig::default();
    let http = Http::new(config.source_budget);
    let engine = Engine::with_fetch(store.clone(), None, config, http, Fetchers::only(stub));
    let query = Engine::detect_date("2023-05-14").unwrap();
    let expected = Site::default().all(on, on).len();
    for _ in 0..2 {
        let found = engine.date_archive(&query, &[Source::Protv], &Again { fresh: vec![Source::Protv], ..Again::default() }, &Stop::never(), |_| ()).await;
        assert!(!found.articles.iter().any(|a| names.iter().any(|n| a.url.contains(n))), "{:?}", found.articles.iter().map(|a| &a.url).filter(|u| u.contains("social")).collect::<Vec<_>>());
        assert_eq!(found.statuses[&Source::Protv], ArchiveStatus::Found { count: expected });
    }
    assert!(!store.articles_on(on, Source::Protv).unwrap().iter().any(|a| names.iter().any(|n| a.url.contains(n))));
}

#[tokio::test]
async fn what_this_computer_has_shows_first_without_waiting_for_the_site() {
    let store = Arc::new(Store::in_memory().unwrap());
    let on = day(2011, 5, 14);
    let mut first = archive(Stub::site(Site::default()), Some(store.clone()), None).read(&Wanted::days(on, on), now(), |_| {}).await.articles;
    store.upsert_articles_at(&mut first, now()).unwrap();

    let updates = Mutex::new(Vec::new());
    let offline = archive(Stub::with(None, |_| Err(Refusal::NoAnswer)), Some(store), None)
        .read(&Wanted::days(on, on), now(), |p: Progress| updates.lock().unwrap().push(p.articles.len()))
        .await;
    assert_eq!(updates.lock().unwrap().first(), Some(&first.len()));
    assert_eq!(ids(&offline.articles), ids(&first));
    assert_eq!(offline.tiers, BTreeSet::from([Tier::Local]));
    assert!(offline.failure.is_some() && !offline.is_complete);
}

#[tokio::test]
async fn dropping_the_reading_ends_it_at_once() {
    let stub = Stub::site(Site::default());
    let archive = archive(stub.clone(), None, None);
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let wanted = Wanted::days(day(2012, 1, 1), day(2012, 12, 31));
    let read = archive.read(&wanted, now(), move |p| {
        let _ = tell.send(p.articles.len());
    });
    let stop = async {
        for _ in 0..3 {
            told.recv().await;
        }
        told.recv().await.unwrap()
    };
    let found = tokio::select! { biased; n = stop => n, _ = read => panic!("a year takes longer") };
    assert!(found > 0);
    let asked = stub.asked("").len();
    assert!(asked < 15, "{asked}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(stub.asked("").len(), asked);
}

// ---------- Copies ----------

/// A page of 2012 as the archive kept it, before the site had metadata.
fn old_page(title: &str, date: &str) -> Vec<u8> {
    format!(
        "<html><head><title>{title} - Stirile ProTV</title></head><body><div class=\"data\">Miercuri, 9 Mai 2018</div>\n<h1>{title}</h1><div class=\"info\">{date}</div>\
         <p>Textul stirii, asa cum a fost publicat atunci de redactie, cu destule cuvinte cat sa fie un articol.</p></body></html>"
    )
    .into_bytes()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/protv-archive/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[tokio::test]
async fn the_live_page_comes_first_and_a_copy_only_when_the_site_has_none() {
    const LIVE: &str = "https://stirileprotv.ro/stiri/international/cazul-claudiu-crulic-are-o-trista-continuare-un-roman-aflat-in-greva-foamei-a-murit-in-italia.html";
    let (site, on) = (Site::default(), day(2012, 5, 14));
    let listed = site.all(on, on);
    let mut known: Vec<&String> = listed.iter().filter(|id| id.contains("/actualitate/")).collect();
    known.sort();
    let known = known[0].clone();
    let base = "http://www.stirileprotv.ro:80/stiri/";
    // Addresses the archive saved in those days.
    let list = format!(
        "{} 20120514101500\n{LIVE} 20120515090000\n{base}social/disparuta-de-pe-site.html 20120514210000\n{base}social/trimisa-la-prima-pagina.html 20120514220000\n\
         {base}ardeal/antrenament-pentru-cutremur.html 20120514230000\n{base}social/copie-dintr-o-alta-zi.html 20120515010000\n{base}social/copie-fara-nicio-data.html 20120515020000\n\
         {base}social/site-ul-nu-raspunde.html 20120515030000\nhttp://protv.md/stiri/actualitate/o-stire-de-la-chisinau.html 20120514101500\n\
         http://adevarul.ro/stiri/articol-de-la-parteneri.html 20120514101500\nhttp://stirileprotv.ro/cautare/?q=x 20120514101500\n",
        known.replace("https://", "http://")
    );
    let stub = Stub::with(Some(site), |url| match url {
        LIVE => Ok(fixture("protv_archive_2012_1.html")),
        u if u.contains("trimisa-la-prima-pagina") => Ok(b"<html><head><link rel=\"canonical\" href=\"https://stirileprotv.ro/\"></head><body><h1>Stirile ProTV</h1></body></html>".to_vec()),
        u if u.contains("antrenament-pentru-cutremur") => Ok(fixture("protv_archive_2013_1.html")),
        u if u.contains("site-ul-nu-raspunde") => Err(Refusal::Status(500)),
        _ => Err(Refusal::Status(404)),
    });
    let wayback = Stub::with(None, move |url| {
        Ok(match url {
            u if u.contains("/cdx/") => list.clone().into_bytes(),
            u if u.contains("disparuta-de-pe-site") => old_page("O stire care a disparut de pe site", "Luni, 14 Mai 2012 19:32"),
            u if u.contains("trimisa-la-prima-pagina") => old_page("O stire trimisa la prima pagina", "14 mai 2012, 08:05"),
            u if u.contains("copie-dintr-o-alta-zi") => old_page("O stire dintr-o alta zi", "Vineri, 11 Mai 2012 12:00"),
            _ => b"<html><body><h1>O pagina fara nicio data</h1></body></html>".to_vec(),
        })
    });
    let found = archive(stub.clone(), None, Some(wayback.clone())).read(&Wanted::days(on, on), now(), |_| {}).await;
    let of = |slug: &str| found.articles.iter().find(|a| a.url.contains(slug)).unwrap_or_else(|| panic!("{slug}"));
    let mut new: Vec<&str> = found.articles.iter().filter(|a| !listed.contains(&a.id)).map(|a| a.url.rsplit('/').next().unwrap()).collect();
    new.sort();
    assert_eq!(new, [LIVE.rsplit('/').next().unwrap(), "disparuta-de-pe-site.html", "trimisa-la-prima-pagina.html"]);
    // Still on the site: the site's page counts, not the copy.
    assert!(of("crulic").archived_copy_url.is_none() && wayback.asked("crulic").is_empty());
    assert_eq!(printed(of("crulic").published_at), "2012-05-14 16:53");
    // Gone: read from the copy, and marked.
    let gone = of("disparuta-de-pe-site");
    assert_eq!(gone.archived_copy_url.as_deref(), Some("https://web.archive.org/web/20120514210000id_/http://www.stirileprotv.ro:80/stiri/social/disparuta-de-pe-site.html"));
    assert_eq!((printed(gone.published_at).as_str(), gone.url.as_str()), ("2012-05-14 19:32", "https://stirileprotv.ro/stiri/social/disparuta-de-pe-site.html"));
    assert_eq!(gone.title, "O stire care a disparut de pe site");
    assert_eq!(printed(of("trimisa-la-prima-pagina").published_at), "2012-05-14 08:05");
    // What the list already showed is not opened again, and no other site is ever asked.
    assert!(stub.asked(known.rsplit('/').next().unwrap()).is_empty());
    assert!(stub.asked("").iter().all(|u| !u.contains("protv.md") && !u.contains("adevarul") && !u.contains("cautare")));
    assert_eq!((found.recovery.live, found.recovery.copies, found.recovery.checked), (1, 2, 7));
    assert_eq!(found.tiers, BTreeSet::from([Tier::List, Tier::Copies]));
    assert_eq!(ids(&found.articles).len(), found.articles.len());
}

#[tokio::test]
async fn when_the_archive_refuses_it_is_left_alone_and_the_lists_still_count() {
    let site = Site::default();
    let wayback = Stub::with(None, |_| Err(Refusal::NoAnswer));
    let archive = archive(Stub::site(site), None, Some(wayback.clone()));
    for on in [day(2012, 5, 14), day(2012, 5, 15)] {
        let found = archive.read(&Wanted::days(on, on), now(), |_| {}).await;
        assert!(ids(&found.articles) == site.all(on, on) && found.is_complete);
    }
    assert_eq!(wayback.asked("").len(), 1);
}

#[test]
fn stories_of_other_outlets_never_enter() {
    let at = parse_romanian_date("2012-05-14T10:00:00+03:00").unwrap().0;
    let wanted = day(2012, 5, 14);
    let store = Arc::new(Store::in_memory().unwrap());
    let mut other = [newsro_core::parse::make_article(newsro_core::parse::ArticleInput {
        url: "https://www.digi24.ro/stiri/actualitate/o-stire-1234567",
        title: "O știre de la alt post".into(),
        summary: String::new(),
        image_url: None,
        published_at: at,
        source: Source::Digi24,
        raw_category: None,
        author: None,
    })];
    store.upsert_articles(&mut other).unwrap();
    let work = async { archive(Stub::site(Site::default()), Some(store), None).read(&Wanted::days(wanted, wanted), now(), |_| {}).await };
    let found = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(work);
    assert!(found.articles.iter().all(|a| a.source == Source::Protv));
    assert_eq!(found.tiers, BTreeSet::from([Tier::List]));
}
