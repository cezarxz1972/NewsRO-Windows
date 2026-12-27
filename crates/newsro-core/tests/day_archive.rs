//! One day from every outlet, against canned archives shaped like the live answers of December 2026.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use newsro_core::archive::{self, ArchiveStatus};
use newsro_core::briefing::{BriefingPeriod, BriefingScope};
use newsro_core::dates::{to_local, CalendarDay};
use newsro_core::day_archive::{progress_line, slowest, DayAnswer, DayArchive, DayUpdate, Stop, Stopper};
use newsro_core::edition::Again;
use newsro_core::id_range::story_id;
use newsro_core::model::{Article, Category, Precision, Source};
use newsro_core::net::Http;
use newsro_core::protv_archive::ProTvArchive;
use newsro_core::reader::{ArchiveReader, Fetch, Refusal};
use newsro_core::service::{Engine, EngineConfig, Fetchers};
use newsro_core::store::Store;

fn day(year: i32, month: u32, day: u32) -> CalendarDay {
    CalendarDay::new(year, month, day).unwrap()
}

/// 13 December 2026, 11:00.
fn now() -> i64 {
    day(2026, 12, 13).at_hour(11)
}

fn historical() -> CalendarDay {
    day(2023, 12, 5)
}

fn urlset(entries: &[(&str, &str)]) -> String {
    let rows: String = entries.iter().map(|(url, at)| format!("<url><loc>{url}</loc><lastmod>{at}</lastmod></url>\n")).collect();
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">{rows}</urlset>")
}

const HOTNEWS_POSTS: &str = r#"[{"id":1537417,"date":"2023-12-05T14:21:00","date_gmt":"2023-12-05T12:21:00","link":"https://hotnews.ro/ciolacu-visa-waiver-1537417",
  "title":{"rendered":"Ciolacu: Mai avem un criteriu tehnic pentru Visa Waiver"},"excerpt":{"rendered":"<p>Premierul a spus…</p>"},
  "parsely":{"meta":{"author":[{"@type":"Person","name":"Viorela Marin"}],"creator":["Viorela Marin"]}}},
 {"id":1537420,"date":"2023-12-05T09:10:00","date_gmt":"2023-12-05T07:10:00","link":"https://hotnews.ro/beatrice-mahler-avertizeaza-1537420",
  "title":{"rendered":"Beatrice Mahler avertizează cu privire la gripă"},"excerpt":{"rendered":""},
  "parsely":{"meta":{"author":[{"@type":"Person","name":"Redactia Hotnews"}]}}}]"#;

/// Last edits in UTC, one of them long after the day.
fn hotnews_day() -> String {
    urlset(&[
        ("https://hotnews.ro/ciolacu-visa-waiver-1537417", "2023-12-05T12:21:00+00:00"),
        ("https://hotnews.ro/gaza-doi-civili-au-fost-ucisi-1537427", "2023-12-04T22:35:00+00:00"),
        ("https://hotnews.ro/uleiul-de-masline-tinta-gruparilor-1537430", "2023-12-05T16:16:38+00:00"),
        ("https://hotnews.ro/de-ce-noul-tren-electric-1537425", "2024-09-19T14:26:22+00:00"),
    ])
}

/// Publication times; ids are given when writing begins. Two parts of programmes.
fn digi24_month() -> String {
    urlset(&[
        ("https://www.digi24.ro/stiri/actualitate/stire-de-luni-2600090", "2023-12-04T22:10:00+02:00"),
        ("https://www.digi24.ro/stiri/actualitate/guvernul-a-adoptat-bugetul-2600100", "2023-12-05T08:00:00+02:00"),
        ("https://www.digi24.ro/stiri/externe/summit-la-bruxelles-2600110", "2023-12-05T10:00:00+02:00"),
        ("https://www.digi24.ro/stiri/actualitate/scris-marti-aparut-joi-2600115", "2023-12-07T09:00:00+02:00"),
        ("https://www.digi24.ro/stiri/actualitate/sanatate/ministerul-sanatatii-campanie-2600120", "2023-12-05T12:00:00+02:00"),
        ("https://www.digi24.ro/stiri/actualitate/educatie/bacalaureat-2024-calendar-2600130", "2023-12-05T15:00:00+02:00"),
        ("https://www.digi24.ro/stiri/sport/fotbal-meci-2600140", "2023-12-05T21:00:00+02:00"),
        ("https://www.digi24.ro/stiri/actualitate/scris-cu-zile-inainte-2590000", "2023-12-05T11:00:00+02:00"),
        ("https://www.digi24.ro/emisiuni/pasaport-diplomatic/pasaport-diplomatic-5-decembrie-2600125", "2023-12-05T13:00:00+02:00"),
        ("https://www.digi24.ro/emisiuni-regionale/brasov/vocile-brasovului/vocile-brasovului-5-decembrie-2600126", "2023-12-05T13:05:00+02:00"),
        ("https://www.digi24.ro/stiri/actualitate/stire-de-miercuri-2600150", "2023-12-06T07:00:00+02:00"),
    ])
}

fn protv_month() -> String {
    urlset(&[
        ("https://stirileprotv.ro/stiri/actualitate/captura-de-canabis-la-botosani.html", "2023-12-05T21:03:27+02:00"),
        ("https://stirileprotv.ro/stiri/international/alegeri-in-europa.html", "2023-12-05T08:03:27+02:00"),
        ("https://stirileprotv.ro/stiri/actualitate/alta-zi.html", "2023-12-06T08:03:27+02:00"),
    ])
}

/// "Ultimele știri", 48 a page: one story every two hours, every one of them outside the tests' days.
fn protv_list(page: i64) -> String {
    let cards: String = (0..48)
        .filter_map(|i| {
            let story = (page - 1) * 48 + i;
            let at = now() - story * 7_200_000;
            (CalendarDay::containing(at) != historical()).then(|| {
                format!(
                    "<article class=\"article-card category-card \"><a href=\"https://stirileprotv.ro/stiri/actualitate/din-lista-{story}-pe-larg.html\"><h2>Din listă, știrea {story}</h2>\
                     <time datetime=\"{}\" class=\"article-date\">x</time></a></article>",
                    to_local(at).to_rfc3339()
                )
            })
        })
        .collect();
    format!("<html><body><main>{cards}<a href=\"/ultimele-stiri/?page=700\">700</a></main></body></html>")
}

const OBSERVATOR_FILES: &str = "<sitemapindex><sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_2.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_categories.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_1.xml</loc></sitemap>
<sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_3.xml</loc></sitemap></sitemapindex>";

fn observator_file(first: i64, at: &str) -> String {
    let urls: Vec<String> = (first..first + 6).map(|id| format!("https://observatornews.ro/social/stire-{id}-{id}.html")).collect();
    urlset(&urls.iter().map(|u| (u.as_str(), at)).collect::<Vec<_>>())
}

fn observator_december() -> String {
    urlset(&[
        ("https://observatornews.ro/social/inceput-de-fisier-540000.html", "2023-11-25T10:00:00+02:00"),
        ("https://observatornews.ro/social/inceput-de-fisier-doi-540001.html", "2023-11-25T11:00:00+02:00"),
        ("https://observatornews.ro/social/inceput-trei-540002.html", "2023-11-25T12:00:00+02:00"),
        ("https://observatornews.ro/social/stire-din-4-decembrie-541990.html", "2023-12-04T20:00:00+02:00"),
        ("https://observatornews.ro/politic/guvernul-ciolacu-anunta-542000.html", "2023-12-05T07:30:00+02:00"),
        ("https://observatornews.ro/eveniment/accident-pe-a1-542010.html", "2023-12-05T09:30:00+02:00"),
        ("https://observatornews.ro/sanatate/gripa-epidemie-542015.html", "2026-02-01T09:30:00+02:00"),
        ("https://observatornews.ro/extern/summit-ue-542020.html", "2023-12-05T13:30:00+02:00"),
        ("https://observatornews.ro/social/scoli-inchise-542030.html", "2023-12-05T17:30:00+02:00"),
        ("https://observatornews.ro/social/ultima-542040.html", "2023-12-05T22:30:00+02:00"),
        ("https://observatornews.ro/social/a-doua-zi-542050.html", "2023-12-06T07:30:00+02:00"),
    ])
}

/// A story's page, with the time it appeared.
fn page(published: &str) -> String {
    format!(
        "<html><head><title>Titlul de pe pagina știrii</title><meta property=\"og:title\" content=\"Titlul de pe pagina știrii\">\
         <script type=\"application/ld+json\">{{\"@type\":\"NewsArticle\",\"datePublished\":\"{published}\"}}</script></head><body><h1>Titlul de pe pagina știrii</h1></body></html>"
    )
}

fn path_of(day: CalendarDay) -> String {
    format!("/{:04}/{:02}/{:02}/", day.year, day.month, day.day)
}

fn agerpres_digest(day: CalendarDay) -> String {
    let path = path_of(day);
    format!(
        "<html><h1>Ştirile zilei - {} {} {}</h1>
<a href=\"https://agerpres.ro/politic{path}guvernul-a-aprobat-salariul-minim-in-constructii--1200001\">Guvernul a aprobat noile valori ale salariului minim în construcţii</a>
<a href=\"https://agerpres.ro/sport{path}tenis-swiatek-si-gauff-au-castigat--1200002\">Tenis: Swiatek şi Gauff au câştigat primele lor meciuri</a>
<a href=\"https://agerpres.ro/economic/2026/12/13/ultima-ora-azi--1621956\">Ultima oră de azi, din bara laterală</a></html>",
        day.day,
        day.month_name(),
        day.year
    )
}

/// `/politic/<page>`: thirty stories a day, fifteen a page, with today's four beside every page.
fn agerpres_politic(page: i64) -> String {
    let today = CalendarDay::containing(now());
    let mut links: Vec<String> = (0..15)
        .map(|i| (page - 1) * 15 + i)
        .map(|k| format!("<a href=\"https://agerpres.ro/politic{}stire-politica-numarul-{k}--{}\">Știre politică numărul {k} din arhivă</a>", path_of(today.adding(-(k / 30))), 3_000_000 - k))
        .collect();
    links.extend((0..4).map(|i| format!("<a href=\"https://agerpres.ro/politic{}ultima-ora-{i}--{}\">Ultima oră politică numărul {i} azi</a>", path_of(today), 4_000_000 + i)));
    format!("<html>{}</html>", links.join("\n"))
}

type Answer = fn(&str) -> String;

/// Every outlet's archive; addresses that start with one of `slow` never answer.
#[derive(Clone, Default)]
struct Web {
    slow: Vec<String>,
    only: Option<HashMap<String, String>>,
    /// What the site says while it wants its browser check passed.
    refusal: Option<String>,
    /// Answers to addresses that start so.
    also: Option<(&'static str, Answer)>,
    asked: Arc<Mutex<Vec<String>>>,
    is_offline: Arc<AtomicBool>,
    /// Answers "too busy" to addresses that hold this.
    busy: Option<&'static str>,
}

impl Web {
    fn asked(&self, part: &str) -> Vec<String> {
        self.asked.lock().unwrap().iter().filter(|u| u.contains(part)).cloned().collect()
    }

    fn answer(&self, url: &str) -> Result<Vec<u8>, Refusal> {
        if self.refusal.is_some() {
            return Err(Refusal::BrowserCheck);
        }
        if self.is_offline.load(Ordering::SeqCst) || self.busy.is_some_and(|part| url.contains(part)) {
            return Err(Refusal::Status(503));
        }
        if let Some((_, answer)) = self.also.filter(|(start, _)| url.starts_with(start)) {
            return Ok(answer(url).into_bytes());
        }
        if let Some(only) = &self.only {
            return only.get(url).map(|text| text.clone().into_bytes()).ok_or(Refusal::Status(404));
        }
        let day = historical();
        let text = match url {
            _ if url == archive::wordpress_day_url("https://hotnews.ro", day, 1, 100) => HOTNEWS_POSTS.to_string(),
            _ if url == archive::hotnews_day_sitemap_url(day) => hotnews_day(),
            _ if url == archive::agerpres_digest_url(archive::agerpres_estimate(day)) => agerpres_digest(day),
            "https://www.digi24.ro/sitemaps/sitemap-articles-2023-12.xml" => digi24_month(),
            "https://stirileprotv.ro/sitemap/2023.12.xml" => protv_month(),
            archive::OBSERVATOR_INDEX => OBSERVATOR_FILES.to_string(),
            "https://observatornews.ro/o_cache/sitemap/sitemap_articole_1.xml" => observator_file(10_000, "2021-06-01T10:00:00+03:00"),
            "https://observatornews.ro/o_cache/sitemap/sitemap_articole_2.xml" => observator_december(),
            "https://observatornews.ro/o_cache/sitemap/sitemap_articole_3.xml" => observator_file(560_000, "2024-02-01T10:00:00+02:00"),
            "https://cdn.knd.ro/media/sitemaps/kanald.ro/sitemap_2023.xml.gz" => {
                return Ok(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sitemap_kanald_2023.xml.gz")).unwrap());
            }
            "https://observatornews.ro/sanatate/gripa-epidemie-542015.html" => page("2023-12-05T10:45:00+02:00"),
            "https://observatornews.ro/social/a-doua-zi-542050.html" => page("2023-12-06T07:30:00+02:00"),
            _ if url.starts_with("https://hotnews.ro/wp-json") => return Err(Refusal::Status(400)),
            _ => {
                if let Some(page) = url.strip_prefix("https://agerpres.ro/politic/").and_then(|p| p.parse().ok()) {
                    agerpres_politic(page)
                } else if let Some(page) = url.strip_prefix("https://stirileprotv.ro/ultimele-stiri/") {
                    protv_list(page.trim_start_matches("?page=").parse().unwrap_or(1))
                } else {
                    return Err(Refusal::Status(404));
                }
            }
        };
        Ok(text.into_bytes())
    }
}

impl Fetch for Web {
    fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
        self.asked.lock().unwrap().push(url.to_string());
        Box::pin(async move {
            if self.slow.iter().any(|s| url.starts_with(s)) {
                std::future::pending::<()>().await;
            }
            tokio::task::yield_now().await;
            self.answer(url)
        })
    }

    fn refusal(&self, _url: &str) -> Option<String> {
        self.refusal.clone()
    }
}

fn archive_of(web: &Web, store: &Arc<Store>, limit: Duration) -> DayArchive {
    let fetch: Arc<dyn Fetch> = Arc::new(web.clone());
    let reader = Arc::new(ArchiveReader::new(fetch.clone(), None));
    let protv = ProTvArchive::new(fetch.clone(), reader, Some(store.clone()), None);
    DayArchive::new(fetch, store.clone(), protv, limit)
}

fn store() -> Arc<Store> {
    Arc::new(Store::in_memory().unwrap())
}

async fn read(web: &Web, day: CalendarDay, sources: &[Source]) -> Vec<DayAnswer> {
    archive_of(web, &store(), Duration::from_secs(20)).read(day, sources, &[], now(), &Stop::never(), Arc::new(|_| {})).await
}

fn of(answers: &[DayAnswer], source: Source) -> &DayAnswer {
    answers.iter().find(|a| a.source == source).unwrap()
}

fn ids(articles: &[Article]) -> Vec<i64> {
    let mut ids: Vec<i64> = articles.iter().filter_map(|a| story_id(&a.url)).collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn every_outlet_gives_the_stories_of_an_old_day() {
    let answers = read(&Web::default(), historical(), &Source::ALL).await;
    for (source, count) in [(Source::Hotnews, 5), (Source::Digi24, 6), (Source::Protv, 2), (Source::Kanald, 3), (Source::Observator, 6), (Source::Agerpres, 32)] {
        let answer = of(&answers, source);
        assert_eq!(answer.articles.len(), count, "{source:?} {:?}", answer.status);
        assert_eq!(answer.status, ArchiveStatus::Found { count });
        assert!(answer.articles.iter().all(|a| historical().contains(a.published_at) && a.has_verified_date()));
    }
    assert!(!of(&answers, Source::Agerpres).articles.iter().any(|a| a.url.contains("/2026/")));
}

#[tokio::test]
async fn hotnews_posts_win_over_the_addresses_of_the_day_and_later_edits_stay() {
    let web = Web::default();
    let answers = read(&web, historical(), &[Source::Hotnews]).await;
    let find = |id: &str| answers[0].articles.iter().find(|a| a.url.ends_with(id)).unwrap();
    assert_eq!(find("1537417").title, "Ciolacu: Mai avem un criteriu tehnic pentru Visa Waiver");
    assert_eq!(find("1537417").author.as_deref(), Some("Viorela Marin"));
    assert!(historical().contains(find("1537425").published_at));
    assert!(web.asked("wp-json").iter().all(|u| !u.contains("yoast_head_json") && u.contains("per_page=100")));
}

#[tokio::test]
async fn digi24s_files_give_the_time_of_publication_whatever_the_id() {
    let web = Web::default();
    let answers = read(&web, historical(), &[Source::Digi24]).await;
    let digi = &answers[0].articles;
    assert_eq!(ids(digi), [2_590_000, 2_600_100, 2_600_110, 2_600_120, 2_600_130, 2_600_140]);
    assert!(digi.iter().all(|a| a.has_exact_time()));
    assert_eq!(digi.iter().find(|a| a.url.ends_with("2600120")).unwrap().category, Category::Sanatate);
    assert_eq!(web.asked("").len(), 1, "no page is opened to date a story");
}

#[tokio::test]
async fn observators_later_edits_are_dated_by_their_page() {
    let answers = read(&Web::default(), historical(), &[Source::Observator]).await;
    assert_eq!(ids(&answers[0].articles), [542_000, 542_010, 542_015, 542_020, 542_030, 542_040]);
    let edited = answers[0].articles.iter().find(|a| a.url.contains("542015")).unwrap();
    assert!(edited.has_exact_time());
    assert_eq!(edited.title, "Titlul de pe pagina știrii");
    assert_eq!(answers[0].status, ArchiveStatus::Found { count: 6 });
}

// ---------- Stories an outlet's files leave in doubt ----------

fn observator_story(id: i64) -> String {
    format!("https://observatornews.ro/social/o-stire-din-arhiva-{id}.html")
}

/// Eight stories of the day, two hours apart, and the given others.
fn observator_day(others: &[(i64, &str)]) -> String {
    let own = (0..8).map(|n| (542_000 + n * 10, format!("2023-12-05T{:02}:00:00+02:00", 8 + n * 2)));
    let all: Vec<(String, String)> = own.chain(others.iter().map(|(id, at)| (*id, at.to_string()))).map(|(id, at)| (observator_story(id), at)).collect();
    urlset(&all.iter().map(|(url, at)| (url.as_str(), at.as_str())).collect::<Vec<_>>())
}

/// Observator with one file, and the pages of some stories; the others are gone.
fn observator_site(file: String, pages: &[(i64, &str)]) -> Web {
    let index = "<sitemapindex><sitemap><loc>https://observatornews.ro/o_cache/sitemap/sitemap_articole_1.xml</loc></sitemap></sitemapindex>";
    let mut only = HashMap::from([(archive::OBSERVATOR_INDEX.to_string(), index.to_string()), ("https://observatornews.ro/o_cache/sitemap/sitemap_articole_1.xml".to_string(), file)]);
    only.extend(pages.iter().map(|(id, published)| (observator_story(*id), page(published))));
    Web { only: Some(only), ..Web::default() }
}

fn own_ids(others: &[i64]) -> Vec<i64> {
    let mut all: Vec<i64> = (0..8).map(|n| 542_000 + n * 10).chain(others.iter().copied()).collect();
    all.sort_unstable();
    all
}

#[tokio::test]
async fn an_id_among_the_days_is_not_a_date() {
    let file = observator_day(&[
        (542_015, "2023-12-08T10:00:00+02:00"),
        (542_025, "2023-12-07T12:00:00+02:00"),
        (542_035, "2024-01-01T12:00:00+02:00"),
        (530_000, "2023-12-05T11:00:00+02:00"),
        (529_000, "2023-12-05T12:00:00+02:00"),
    ]);
    let pages = [
        (542_015, "2023-12-05T10:30:00+02:00"),
        (542_025, "2023-12-07T11:59:00+02:00"),
        (530_000, "2023-12-02T09:00:00+02:00"),
        (529_000, "2023-12-05T12:00:00+02:00"),
    ];
    let (web, kept) = (observator_site(file, &pages), store());
    // An earlier version had put two of them, and one the file no longer names, under this day.
    let mut estimated: Vec<Article> = [542_025, 542_035, 542_045]
        .map(|id| {
            let url = observator_story(id);
            let input = newsro_core::parse::ArticleInput { url: &url, title: "O știre din arhivă".into(), summary: String::new(), image_url: None, published_at: historical().at_hour(11), source: Source::Observator, raw_category: None, author: None };
            Article { precision: Some(Precision::Day), ..newsro_core::parse::make_article(input) }
        })
        .into();
    kept.upsert_articles_at(&mut estimated, now()).unwrap();
    let archive = archive_of(&web, &kept, Duration::from_secs(20));
    let updates: Arc<Mutex<Vec<DayUpdate>>> = Arc::default();
    let sink = updates.clone();
    let answers = archive.read(historical(), &[Source::Observator], &[], now(), &Stop::never(), Arc::new(move |u| sink.lock().unwrap().push(u))).await;
    // Written ahead (529000) and edited later (542015): both appeared that day.
    assert_eq!(ids(&answers[0].articles), own_ids(&[529_000, 542_015]));
    assert_eq!(answers[0].status, ArchiveStatus::Found { count: 10 });
    {
        let updates = updates.lock().unwrap();
        assert_eq!(ids(&updates[0].articles), own_ids(&[]), "the certain ones do not wait for the pages");
        assert!(updates.iter().any(|u| u.note.as_deref() == Some("data exactă a 6 știri")));
    }
    // What a page said is kept: the others are filed under their own day, or under none.
    let on = |day| ids(&kept.articles_on(day, Source::Observator).unwrap());
    assert_eq!(on(historical()), own_ids(&[529_000, 542_015]));
    assert_eq!(on(day(2023, 12, 7)), [542_025]);
    // The whole day comes from the index now, and "Reîncearcă" opens only what had no page.
    let asked = web.asked("").len();
    let (archive, web) = (&archive, &web);
    let again = |fresh: &'static [Source]| async move { archive.read(historical(), &[Source::Observator], fresh, now(), &Stop::never(), Arc::new(|_| {})).await.remove(0).articles.len() };
    assert_eq!((again(&[]).await, web.asked("").len()), (10, asked));
    assert_eq!((again(&[Source::Observator]).await, web.asked("").len()), (10, asked + 1));
}

#[tokio::test]
async fn a_page_that_does_not_answer_leaves_the_day_unfinished() {
    let busy = Web { busy: Some("542015"), ..observator_site(observator_day(&[(542_015, "2023-12-08T10:00:00+02:00")]), &[]) };
    let kept = store();
    let answers = archive_of(&busy, &kept, Duration::from_secs(20)).read(historical(), &[Source::Observator], &[], now(), &Stop::never(), Arc::new(|_| {})).await;
    assert_eq!(ids(&answers[0].articles), own_ids(&[]));
    assert_eq!(answers[0].status, ArchiveStatus::Partial { count: 8 });
    assert!(kept.archived_day(historical(), Source::Observator, now()).unwrap().is_none());
}

#[tokio::test]
async fn a_story_whose_address_leads_to_another_is_gone() {
    let mut web = observator_site(observator_day(&[(542_015, "2023-12-08T10:00:00+02:00")]), &[]);
    let other = page("2023-12-05T10:30:00+02:00").replace("<title>", "<link rel=\"canonical\" href=\"https://observatornews.ro/social/cu-totul-alta-540001.html\"><title>");
    web.only.as_mut().unwrap().insert(observator_story(542_015), other);
    let answers = read(&web, historical(), &[Source::Observator]).await;
    assert_eq!(answers[0].status, ArchiveStatus::Found { count: 8 });
}

#[tokio::test]
async fn stepping_from_day_to_day_asks_for_no_file_twice() {
    let web = Web::default();
    let archive = archive_of(&web, &store(), Duration::from_secs(20));
    let sources = [Source::Observator, Source::Digi24];
    archive.read(historical(), &sources, &[], now(), &Stop::never(), Arc::new(|_| {})).await;
    assert!(web.asked("sitemap-news.php").is_empty(), "not a recent day");
    let before = web.asked("sitemap").len();
    let next = archive.read(historical().adding(1), &sources, &[], now(), &Stop::never(), Arc::new(|_| {})).await;
    assert_eq!(web.asked("sitemap").len(), before);
    // The only story the file has for that day is dated by its page.
    assert_eq!(ids(&next[0].articles), [542_050]);
}

#[tokio::test]
async fn agerpres_reaches_a_listing_page_three_years_back_in_a_handful_of_requests() {
    let web = Web::default();
    let answers = read(&web, historical(), &[Source::Agerpres]).await;
    let listed: Vec<&Article> = answers[0].articles.iter().filter(|a| a.url.contains("stire-politica")).collect();
    assert_eq!(listed.len(), 30);
    assert!(listed.iter().all(|a| archive::url_day(&a.url) == Some(historical())));
    assert!(web.asked("agerpres.ro/politic/").len() <= 12);
}

#[tokio::test]
async fn agerpres_has_no_digest_at_the_weekend_but_its_sections_answer() {
    let web = Web::default();
    let answers = read(&web, day(2025, 5, 17), &[Source::Agerpres]).await;
    assert_eq!(answers[0].articles.len(), 30);
    assert!(web.asked("stirile-zilei").is_empty());
}

/// Ten stories a day and thirty a page, back to 12 December 2017; then pages of 2001, then none.
/// Today's stories stand around every page.
fn agerpres_to_the_end(url: &str) -> String {
    let today = CalendarDay::containing(now());
    let days = day(2017, 12, 12).days_until(today);
    let Some(page) = url.rsplit('/').next().and_then(|p| p.parse::<i64>().ok()) else { return String::new() };
    let links = |day: CalendarDay, count: i64| -> String {
        (0..count).map(|n| format!("<a href=\"/politic{}o-stire-politica-{page}-{n}--{}\">O știre politică din arhivă, numărul {n}</a>", path_of(day), page * 100 + n)).collect()
    };
    let main: String = (0..3)
        .map(|offset| match (page - 1) * 3 + offset {
            back if back <= days => links(today.adding(-back), 10),
            back if back < days + 600 => links(day(2001, 1, 1), 10),
            _ => String::new(),
        })
        .collect();
    format!("{}<div class=\"zone-category_left_top\">{main}</div><div class=\"zone-category_right_top\">{}", links(today, 5), links(today, 5))
}

#[tokio::test]
async fn agerpres_lists_end_with_stand_in_dates_of_2001() {
    let web = Web { also: Some(("https://agerpres.ro/politic/", agerpres_to_the_end)), ..Web::default() };
    let archive = archive_of(&web, &store(), Duration::from_secs(20));
    for wanted in [day(2018, 3, 18), day(2017, 12, 12), day(2019, 5, 26)] {
        let answers = archive.read(wanted, &[Source::Agerpres], &[], now(), &Stop::never(), Arc::new(|_| {})).await;
        assert_eq!(answers[0].status, ArchiveStatus::Found { count: 10 }, "{wanted:?}");
    }
    let before = archive.read(day(2017, 11, 14), &[Source::Agerpres], &[], now(), &Stop::never(), Arc::new(|_| {})).await;
    assert_eq!(before[0].status, ArchiveStatus::Unavailable { reason: "arhiva publică începe în decembrie 2017".into() });
    // Three days, one section that answers: far fewer pages than going back one by one.
    assert!(web.asked("agerpres.ro/politic/").len() < 45, "{}", web.asked("agerpres.ro/politic/").len());
}

#[tokio::test]
async fn a_digest_number_that_was_never_used_is_stepped_over() {
    // 601: a page without a date. The digest of 3 April 2020 is number 602.
    let digest = |url: &str| match url.rsplit('/').next() {
        Some("602") => agerpres_digest(day(2020, 4, 3)),
        _ => "<html><h1>Agenția Națională de Presă</h1></html>".to_string(),
    };
    let web = Web { also: Some(("https://agerpres.ro/stirile-zilei/", digest)), ..Web::default() };
    let answers = read(&web, day(2020, 4, 3), &[Source::Agerpres]).await;
    assert!(answers[0].articles.iter().any(|a| a.url.contains("/2020/04/03/guvernul-a-aprobat")));
    assert_eq!(web.asked("stirile-zilei").len(), 2);
}

#[tokio::test]
async fn a_site_that_wants_its_check_passed_says_until_when() {
    let said = "site-ul cere o verificare în browser; NewsRO revine după 07:20".to_string();
    let web = Web { refusal: Some(said.clone()), ..Web::default() };
    let kept = store();
    let archive = archive_of(&web, &kept, Duration::from_secs(20));
    let answers = archive.read(historical(), &Source::ALL, &[], now(), &Stop::never(), Arc::new(|_| {})).await;
    for answer in answers {
        assert_eq!(answer.status, ArchiveStatus::Refused { reason: said.clone(), count: 0 }, "{:?}", answer.source);
        assert!(answer.status.is_failure());
        assert!(kept.archived_day(historical(), answer.source, now()).unwrap().is_none());
    }
}

#[tokio::test]
async fn a_day_with_a_file_missing_is_not_whole() {
    // The stories of 5 December 2023 stand in the second file; the day before began in the first,
    // which does not answer.
    let mut only: HashMap<String, String> = HashMap::new();
    only.insert(archive::OBSERVATOR_INDEX.into(), OBSERVATOR_FILES.into());
    let second = urlset(&[
        ("https://observatornews.ro/social/a-540000.html", "2023-12-05T00:30:00+02:00"),
        ("https://observatornews.ro/social/b-540010.html", "2023-12-05T01:30:00+02:00"),
        ("https://observatornews.ro/social/c-540020.html", "2023-12-05T09:30:00+02:00"),
    ]);
    for (story, at) in [("a-540000", "00:30"), ("b-540010", "01:30"), ("c-540020", "09:30")] {
        only.insert(format!("https://observatornews.ro/social/{story}.html"), page(&format!("2023-12-05T{at}:00+02:00")));
    }
    only.insert("https://observatornews.ro/o_cache/sitemap/sitemap_articole_2.xml".into(), second);
    only.insert("https://observatornews.ro/o_cache/sitemap/sitemap_articole_3.xml".into(), observator_file(560_000, "2024-02-01T10:00:00+02:00"));
    let answers = read(&Web { only: Some(only), ..Web::default() }, historical(), &[Source::Observator]).await;
    assert_eq!(answers[0].status, ArchiveStatus::Partial { count: 3 });
}

#[tokio::test(start_paused = true)]
async fn a_slow_outlet_keeps_what_it_found_and_delays_no_other() {
    let web = Web { slow: vec![archive::hotnews_day_sitemap_url(historical()), "https://stirileprotv.ro/".into()], ..Web::default() };
    let answers = read(&web, historical(), &[Source::Hotnews, Source::Protv, Source::Digi24]).await;
    assert_eq!(of(&answers, Source::Hotnews).status, ArchiveStatus::Partial { count: 2 });
    assert_eq!(of(&answers, Source::Protv).status, ArchiveStatus::Failed);
    assert_eq!(of(&answers, Source::Digi24).status, ArchiveStatus::Found { count: 6 });
}

#[tokio::test]
async fn stopping_keeps_what_was_found_and_asking_again_goes_on() {
    let web = Web { slow: vec![archive::hotnews_day_sitemap_url(historical())], ..Web::default() };
    let kept = store();
    let archive = archive_of(&web, &kept, Duration::from_secs(600));
    let (stopper, stop) = Stopper::new();
    let on_update = Arc::new(move |update: DayUpdate| {
        if !update.articles.is_empty() {
            stopper.stop();
        }
    });
    let answers = archive.read(historical(), &[Source::Hotnews], &[], now(), &stop, on_update).await;
    assert_eq!(answers[0].status, ArchiveStatus::Stopped { count: 2 });
    assert!(answers[0].status.is_failure());
    assert!(kept.archived_day(historical(), Source::Hotnews, now()).unwrap().is_none(), "an unfinished day is asked for again");
    let again = archive_of(&Web::default(), &kept, Duration::from_secs(20));
    let answers = again.read(historical(), &[Source::Hotnews], &[], now(), &Stop::never(), Arc::new(|_| {})).await;
    assert_eq!(answers[0].status, ArchiveStatus::Found { count: 5 });
}

#[tokio::test]
async fn a_day_that_failed_offline_is_asked_again_once_online() {
    let web = Web::default();
    web.is_offline.store(true, Ordering::SeqCst);
    let archive = archive_of(&web, &store(), Duration::from_secs(20));
    let archive = &archive;
    let read = || async move { archive.read(historical(), &[Source::Hotnews], &[], now(), &Stop::never(), Arc::new(|_| {})).await.remove(0) };
    assert!(read().await.status.is_failure());
    web.is_offline.store(false, Ordering::SeqCst);
    archive.forget_failures();
    assert_eq!(read().await.status, ArchiveStatus::Found { count: 5 });
    let asked = web.asked("").len();
    archive.forget_failures();
    assert_eq!(read().await.articles.len(), 5);
    assert_eq!(web.asked("").len(), asked, "what was found is kept");
}

/// The connection returns: the outlet that did not answer is read, the one stopped keeps its stories.
#[tokio::test]
async fn an_outlet_that_was_stopped_is_left_alone_while_another_is_asked_again() {
    let (web, kept) = (Web { slow: vec![archive::hotnews_day_sitemap_url(historical())], ..Web::default() }, store());
    let (stopper, stop) = Stopper::new();
    let on_update = Arc::new(move |update: DayUpdate| if !update.articles.is_empty() { stopper.stop() });
    archive_of(&web, &kept, Duration::from_secs(600)).read(historical(), &[Source::Hotnews], &[], now(), &stop, on_update).await;
    let asked = web.asked("hotnews.ro").len();

    let config = EngineConfig::default();
    let http = Http::new(config.source_budget);
    let engine = Engine::with_fetch(kept, None, config, http, Fetchers::only(Arc::new(web.clone())));
    let (sources, scope) = ([Source::Hotnews, Source::Digi24], BriefingScope::new(vec![Source::Hotnews, Source::Digi24], Default::default()));
    let again = Again { fresh: vec![Source::Digi24], stopped: vec![Source::Hotnews] };
    let found = engine.date_archive(&Engine::detect_date("2023-12-05").unwrap(), &sources, &again, &Stop::never(), |_| ()).await;
    assert_eq!(found.statuses[&Source::Digi24], ArchiveStatus::Found { count: 6 });
    assert_eq!(found.statuses[&Source::Hotnews], ArchiveStatus::Stopped { count: 2 });
    assert_eq!(found.articles.iter().filter(|a| a.source == Source::Hotnews).count(), 2);
    let briefing = engine.briefing(historical(), BriefingPeriod::AllDay, &scope, &again, &Stop::never(), |_| ()).await;
    assert_eq!((briefing.silent, briefing.stopped), (vec![Source::Hotnews], vec![Source::Hotnews]));
    assert_eq!(web.asked("hotnews.ro").len(), asked);
}

#[tokio::test]
async fn a_day_known_whole_costs_no_request_until_it_is_asked_for_again() {
    let (web, kept) = (Web::default(), store());
    let archive = archive_of(&web, &kept, Duration::from_secs(20));
    let archive = &archive;
    let read = |fresh: &'static [Source]| async move { archive.read(historical(), &Source::ALL, fresh, now(), &Stop::never(), Arc::new(|_| {})).await };
    let first = read(&[]).await;
    let asked = web.asked("").len();
    let again = read(&[]).await;
    assert_eq!(web.asked("").len(), asked);
    for (a, b) in first.iter().zip(&again) {
        assert_eq!((a.source, a.articles.len()), (b.source, b.articles.len()));
    }
    read(&[Source::Hotnews]).await;
    assert!(web.asked("").len() > asked);
    assert_eq!(web.asked("").len() - asked, web.asked("hotnews.ro").len() / 2, "only the outlet asked for again");
}

#[tokio::test]
async fn progress_arrives_outlet_by_outlet() {
    let updates: Arc<Mutex<Vec<DayUpdate>>> = Arc::default();
    let sink = updates.clone();
    let archive = archive_of(&Web::default(), &store(), Duration::from_secs(20));
    archive.read(historical(), &Source::ALL, &[], now(), &Stop::never(), Arc::new(move |u| sink.lock().unwrap().push(u))).await;
    let updates = updates.lock().unwrap();
    for source in Source::ALL {
        let own: Vec<&DayUpdate> = updates.iter().filter(|u| u.source == source).collect();
        assert_eq!(own[0].status, ArchiveStatus::Loading, "{source:?}");
        assert!(matches!(own.last().unwrap().status, ArchiveStatus::Found { .. }), "{source:?}");
        assert!(own.windows(2).all(|w| w[0].articles.len() <= w[1].articles.len()));
    }
}

#[tokio::test]
async fn recent_days_read_the_news_sitemap_with_headlines_and_times() {
    let yesterday = CalendarDay::containing(now()).adding(-1);
    let news = format!(
        "<urlset xmlns:news=\"http://www.google.com/schemas/sitemap-news/0.9\"><url><loc>https://www.digi24.ro/stiri/actualitate/radu-miruta-avertizeaza-4080001</loc>\
         <news:news><news:publication_date>{}T09:15:00+02:00</news:publication_date><news:title>Radu Miruță avertizează asupra riscurilor</news:title></news:news></url></urlset>",
        yesterday.iso()
    );
    let web = Web { only: Some(HashMap::from([(archive::DIGI24_NEWS_SITEMAP.to_string(), news)])), ..Web::default() };
    let answers = read(&web, yesterday, &[Source::Digi24]).await;
    assert_eq!(answers[0].status, ArchiveStatus::Found { count: 1 });
    assert_eq!(answers[0].articles[0].title, "Radu Miruță avertizează asupra riscurilor");
    assert!(answers[0].articles[0].has_exact_time());
}

#[tokio::test]
async fn days_before_an_archive_say_when_it_begins() {
    let web = Web::default();
    let answers = read(&web, day(2008, 1, 1), &[Source::Protv, Source::Digi24, Source::Kanald, Source::Observator]).await;
    let reasons: Vec<String> = answers.iter().map(|a| if let ArchiveStatus::Unavailable { reason } = &a.status { reason.clone() } else { format!("{:?}", a.status) }).collect();
    assert_eq!(reasons, ["arhiva publică începe în iulie 2008", "arhiva publică începe în septembrie 2012", "arhiva publică începe în 2017", "arhiva publică începe în 2020"]);
    assert!(web.asked("").is_empty());
}

#[test]
fn kanald_has_one_file_for_a_past_year_and_one_per_section_for_this_one() {
    let names = |d| archive::kanald_sitemap_urls(d, now()).iter().map(|u| u.rsplit('/').next().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(day(2024, 8, 19)), ["sitemap_2024.xml.gz"]);
    let current = names(day(2026, 12, 3));
    for section in ["actualitate", "politica", "social"] {
        assert!(current.contains(&format!("sitemap_{section}.xml.gz")));
    }
    assert!(!current.iter().any(|n| n == "sitemap_program.xml.gz" || n == "news-rss.xml"));
}

#[test]
fn what_is_being_read_in_one_line() {
    let old = day(2012, 5, 14);
    assert_eq!(progress_line(Source::Protv, old, Some("pagina 10118"), 18), "Arhivă Știrile ProTV · 14 mai 2012 · pagina 10118 · 18 articole găsite");
    assert_eq!(progress_line(Source::Protv, old, None, 1), "Arhivă Știrile ProTV · 14 mai 2012 · 1 articol găsit");
    let mut statuses = HashMap::from([(Source::Protv, ArchiveStatus::Loading), (Source::Agerpres, ArchiveStatus::Loading), (Source::Digi24, ArchiveStatus::Empty)]);
    let notes = HashMap::from([(Source::Protv, "pagina 10118".to_string())]);
    assert_eq!(slowest(&statuses, &HashMap::new()), None);
    assert_eq!(slowest(&statuses, &notes), Some(Source::Protv));
    statuses.insert(Source::Agerpres, ArchiveStatus::Empty);
    assert_eq!(slowest(&statuses, &HashMap::new()), Some(Source::Protv));
}
