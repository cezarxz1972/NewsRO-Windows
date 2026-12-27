//! Who Știrile ProTV's stories talk about: a small index built slowly, when the person asks for it.
//!
//! Each story's page is read once and only its link, headline, date, byline and the names written in
//! it are kept (some half a kilobyte), never its text. Newest months come first (the sitemaps, from
//! 2017), then "Ultimele știri" back to 2008.

use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::archive;
use crate::author::is_desk;
use crate::dates::{now_ms, CalendarDay};
use crate::extract::{extract_article, extract_page_meta};
use crate::model::{Article, Block, Precision, Source};
use crate::parse::{make_article, ArticleInput};
use crate::period::Period;
use crate::protv::{self, HOME};
use crate::protv_list;
use crate::reader::{Fetch, Refusal};
use crate::search::terms;
use crate::side_index::{every_word, note_progress, SideIndex};
use crate::sitemap_cache::Validators;
use crate::text::{canonical, normalize};

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS stories (id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, published INTEGER NOT NULL,
        precise INTEGER NOT NULL, title TEXT NOT NULL, author TEXT NOT NULL);
    CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(text, content='', detail=none, columnsize=0);";
const LIST_KEY: &str = "ultimele-stiri";
const READ: &str = "gata";
/// A few failures in a row are the network, or the site asking for a pause.
const FAILURES: u32 = 3;
const FAILED_PAUSE: Duration = Duration::from_secs(1800);
const NEXT_LOOK: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub stories: i64,
    pub bytes: u64,
    /// The month of the oldest story read so far ("mai 2024").
    pub oldest: Option<String>,
}

pub struct NameIndex {
    index: SideIndex,
    fetch: Arc<dyn Fetch>,
}

/// Capitalised words as they are written inside a sentence ("Paula Herlo", "Iohannis"). A lone
/// capital at the start of a sentence is only its first word.
fn names_in(text: &str) -> Vec<&str> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Lu}[\p{L}\-]+(?: \p{Lu}[\p{L}\-]+){0,3}").unwrap());
    let opens_sentence = |start: usize| {
        let before = text[..start].chars().rev().find(|c| (!c.is_whitespace() || *c == '\n') && !"„”\"(–—-".contains(*c));
        before.is_none_or(|c| ".!?:\n".contains(c))
    };
    NAME.find_iter(text).filter(|m| m.as_str().contains(' ') || !opens_sentence(m.start())).map(|m| m.as_str()).collect()
}

/// What the index keeps of one page.
#[derive(Debug, PartialEq)]
struct Entry {
    url: String,
    published: Option<(i64, Precision)>,
    title: String,
    author: String,
    words: String,
}

fn entry(html: &str, url: &str) -> Entry {
    let meta = extract_page_meta(html, url);
    let content = extract_article(html, url, "", "");
    let title = meta.title.unwrap_or_default();
    let mut text = format!("{title}\n{}\n", meta.summary.unwrap_or_default());
    for part in content.blocks.iter().filter_map(Block::text) {
        text.push_str(part);
        text.push('\n');
    }
    let author = meta.author.or(content.author).filter(|a| !is_desk(a)).unwrap_or_default();
    let words = names_in(&text).into_iter().chain([author.as_str(), title.as_str()]).map(normalize).collect::<Vec<_>>().join(" ");
    Entry { url: kept(url), published: meta.published.and_then(|date| protv::settled(date, url)), title, author, words }
}

/// Every link starts with the site's address: it is left off.
fn kept(url: &str) -> String {
    let address = canonical(url);
    address.strip_prefix(HOME).filter(|rest| rest.starts_with('/')).map(str::to_string).unwrap_or(address)
}

impl NameIndex {
    pub fn new(path: &Path, fetch: Arc<dyn Fetch>) -> NameIndex {
        NameIndex { index: SideIndex::new(path, SCHEMA), fetch }
    }

    /// Stories whose names or headline hold every word (each as the start of a word), newest first.
    pub fn search(&self, text: &str, period: Period, limit: usize) -> Vec<Article> {
        let words = terms(text);
        if words.is_empty() {
            return Vec::new();
        }
        let from = period.start().map_or(i64::MIN, |at| at.div_euclid(1000));
        let until = period.end().map_or(i64::MAX, |at| at.div_euclid(1000));
        const SQL: &str = "SELECT url, published, precise, title, author FROM stories WHERE id IN (SELECT rowid FROM words WHERE words MATCH ?1) AND title <> '' \
             AND (precise = 0 OR (published >= ?2 AND published < ?3)) ORDER BY published DESC LIMIT ?4";
        self.index
            .look(|c| {
                let mut statement = c.prepare_cached(SQL)?;
                let rows = statement.query_map(params![every_word(&words), from, until, limit as i64], |r| {
                    let (url, author): (String, String) = (r.get(0)?, r.get(4)?);
                    let url = if url.starts_with('/') { format!("{HOME}{url}") } else { url };
                    let mut a = make_article(ArticleInput {
                        url: &url,
                        title: r.get(3)?,
                        summary: String::new(),
                        image_url: None,
                        published_at: r.get::<_, i64>(1)? * 1000,
                        source: Source::Protv,
                        raw_category: None,
                        author: Some(author).filter(|a| !a.is_empty()),
                    });
                    a.precision = Some(match r.get::<_, i64>(2)? {
                        0 => Precision::Unknown,
                        1 => Precision::Day,
                        _ => Precision::Minute,
                    });
                    Ok(a)
                })?;
                rows.collect()
            })
            .unwrap_or_default()
    }

    pub fn status(&self) -> Status {
        let read = self.index.look(|c| c.query_row("SELECT count(*), min(CASE WHEN precise > 0 THEN published END) FROM stories", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))));
        let (stories, oldest) = read.unwrap_or_default();
        let oldest = oldest.map(|at| CalendarDay::containing(at * 1000)).map(|day| format!("{} {}", day.month_name(), day.year));
        Status { stories, bytes: self.index.bytes(), oldest }
    }

    pub fn delete(&self) {
        self.index.clear("DELETE FROM stories; INSERT INTO words (words) VALUES ('delete-all');");
    }

    fn add(&self, entry: &Entry) {
        let (at, precise) = entry.published.map_or((0, 0), |(at, precision)| (at.div_euclid(1000), if precision <= Precision::Day { 1 } else { 2 }));
        let _ = self.index.run(|c| {
            let tx = c.transaction()?;
            let added = tx.execute("INSERT OR IGNORE INTO stories (url, published, precise, title, author) VALUES (?1, ?2, ?3, ?4, ?5)", params![entry.url, at, precise, entry.title, entry.author])?;
            if added > 0 {
                tx.execute("INSERT INTO words (rowid, text) VALUES (?1, ?2)", params![tx.last_insert_rowid(), entry.words])?;
            }
            tx.commit()
        });
    }

    /// What reading this page would have kept.
    #[cfg(test)]
    pub(crate) fn keep(&self, html: &str, url: &str) {
        self.add(&entry(html, url));
    }

    fn knows(&self, url: &str) -> bool {
        self.index.look(|c| c.prepare_cached("SELECT 1 FROM stories WHERE url = ?1")?.query_row([kept(url)], |_| Ok(())).optional()).flatten().is_some()
    }

    fn note(&self, key: &str, value: &str) {
        let _ = self.index.run(|c| note_progress(c, key, value, now_ms()));
    }

    // ---------- Building ----------

    /// Reads pages one at a time until dropped or everything is read. `may_read`: false while the PC
    /// runs on its battery, or while the person waits for an archive.
    pub async fn build(self: &Arc<Self>, may_read: &(dyn Fn() -> bool + Send + Sync)) {
        let mut failures = 0;
        let today = CalendarDay::containing(now_ms());
        for volume in protv::sitemap_volumes(Period::All, now_ms()) {
            let key = format!("month-{}-{}", volume.first.year, volume.first.month);
            if self.index.progress(&key).is_some() {
                continue;
            }
            let links = loop {
                wait_until(may_read).await;
                match self.month(&volume.urls[0]).await {
                    Some(links) => break links,
                    None => tokio::time::sleep(Duration::from_secs(600)).await,
                }
            };
            self.read(links, &mut failures, may_read).await;
            // The month being written is read again the next time.
            if volume.last < today {
                self.note(&key, READ);
            }
        }
        // Before the sitemaps: the list of everything, from about where 2016 ends.
        let known = self.index.progress(LIST_KEY).and_then(|(value, _)| value.parse().ok());
        let mut page: u32 = known.unwrap_or_else(|| protv_list::estimate(protv::first_sitemap_day().start(), now_ms()));
        loop {
            wait_until(may_read).await;
            let html = match self.fetch.page(&protv_list::url(page)).await {
                Ok(data) => String::from_utf8_lossy(&data).into_owned(),
                // Past July 2008.
                Err(Refusal::Status(404 | 410)) => return,
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(900)).await;
                    continue;
                }
            };
            let links: Vec<String> = protv_list::cards(&html, now_ms()).into_iter().map(|card| card.url).collect();
            if links.is_empty() {
                return;
            }
            self.read(links, &mut failures, may_read).await;
            page += 1;
            self.note(LIST_KEY, &page.to_string());
        }
    }

    async fn month(&self, file: &str) -> Option<Vec<String>> {
        let (data, _) = self.fetch.if_changed(file, &Validators::default()).await.ok()??;
        let entries = tokio::task::spawn_blocking(move || archive::sitemap_entries(&data)).await.ok()?;
        Some(entries.into_iter().map(|e| e.url).filter(|url| protv::is_story(url)).collect())
    }

    async fn read(self: &Arc<Self>, links: Vec<String>, failures: &mut u32, may_read: &(dyn Fn() -> bool + Send + Sync)) {
        for url in links {
            if self.knows(&url) {
                continue;
            }
            wait_until(may_read).await;
            match self.fetch.page(&url).await {
                Ok(data) => {
                    let index = self.clone();
                    let _ = tokio::task::spawn_blocking(move || index.add(&entry(&String::from_utf8_lossy(&data), &url))).await;
                    *failures = 0;
                }
                // The site lost the page: no sign of trouble.
                Err(Refusal::Status(404 | 410)) => {}
                Err(_) => {
                    *failures += 1;
                    if *failures >= FAILURES {
                        tokio::time::sleep(FAILED_PAUSE).await;
                    }
                }
            }
        }
    }
}

async fn wait_until(may_read: &(dyn Fn() -> bool + Send + Sync)) {
    while !may_read() {
        tokio::time::sleep(NEXT_LOOK).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures::future::BoxFuture;

    use super::*;

    #[test]
    fn names_are_the_capitalised_words_inside_sentences() {
        let text = "Primarul Nicușor Dan a vorbit cu Paula Herlo. Ieri, Iohannis a plecat.\nOameni din Cluj-Napoca au ieșit. „Guvernul nu știe”, spune Ana-Maria Pop";
        assert_eq!(names_in(text), ["Primarul Nicușor Dan", "Paula Herlo", "Iohannis", "Cluj-Napoca", "Ana-Maria Pop"]);
    }

    fn page(title: &str, body: &str, date: &str) -> String {
        format!(
            r#"<html><head><meta property="og:title" content="{title}"><meta property="article:published_time" content="{date}"></head>
            <body><article><h1>{title}</h1><div class="article--text"><p>{body}</p><p>{}</p></div></article></body></html>"#,
            "Un al doilea paragraf, destul de lung cât să fie citit ca text al unei știri obișnuite. ".repeat(4)
        )
    }

    /// stirileprotv.ro with one story in December 2026, one in the list from before 2017.
    struct Site(Mutex<Vec<String>>);

    impl Fetch for Site {
        fn page<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, Refusal>> {
            Box::pin(async move {
                self.0.lock().unwrap().push(url.to_string());
                let this_month = protv::sitemap_volumes(Period::All, now_ms()).remove(0).urls.remove(0);
                let entry = |path: &str| format!("<url><loc>https://stirileprotv.ro/{path}</loc><lastmod>2026-12-14T10:00:00+02:00</lastmod></url>");
                Ok(match url {
                    _ if url == this_month => format!("<urlset>{}{}</urlset>", entry("stiri/social/un-reportaj-despre-spitale.html"), entry("autor/paula-herlo/")),
                    _ if url.contains("/sitemap/") => "<urlset></urlset>".into(),
                    _ if url.contains("despre-spitale") => page("Un reportaj despre spitale", "La Iași, medicul Ion Popescu spune că lipsesc paturile.", "2026-12-14T10:00:00+02:00"),
                    _ if url.contains("despre-drumuri") => page("O veste despre drumuri", "Ministrul Radu Berceanu a promis o autostradă.", "2009-05-14T00:00:00+03:00"),
                    _ if self.0.lock().unwrap().iter().filter(|u| u.contains("/ultimele-stiri/")).count() == 1 => {
                        "<article class=\"article-card category-card \"><a href=\"https://stirileprotv.ro/stiri/politic/o-veste-despre-drumuri.html\"><div class=\"text-wrapper\"><h2>O veste despre drumuri</h2><time datetime=\"2009-05-14T00:00:00+03:00\"></time></div></a></article>".into()
                    }
                    _ => return Err(Refusal::Status(404)),
                }
                .into_bytes())
            })
        }
    }

    #[tokio::test]
    async fn every_story_is_read_once_for_the_names_in_it() {
        let folder = std::env::temp_dir().join(format!("newsro-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let site = Arc::new(Site(Mutex::default()));
        let index = Arc::new(NameIndex::new(&folder.join("n.sqlite"), site.clone()));
        assert!(index.search("popescu", Period::All, 10).is_empty());
        index.build(&|| true).await;
        let found = |text: &str, period: Period| index.search(text, period, 10).into_iter().map(|a| (a.title, a.precision.unwrap())).collect::<Vec<_>>();
        assert_eq!(found("ion popescu", Period::All), [("Un reportaj despre spitale".to_string(), Precision::Minute)]);
        assert_eq!(found("spitale", Period::Year { year: 2009 }), []);
        // Until 2011 pages only gave the day.
        assert_eq!(found("berceanu", Period::Year { year: 2009 }), [("O veste despre drumuri".to_string(), Precision::Day)]);
        assert!(found("paturile", Period::All).is_empty(), "the text itself is not kept");
        assert_eq!((index.status().stories, index.status().oldest.as_deref()), (2, Some("mai 2009")));

        // A second round reads only the month still being written, and no story again.
        let before = site.0.lock().unwrap().len();
        index.build(&|| true).await;
        let again: Vec<String> = site.0.lock().unwrap()[before..].to_vec();
        assert!(again.iter().all(|u| u.contains("/sitemap/") || u.contains("/ultimele-stiri/")), "{again:?}");
        index.delete();
        assert_eq!(index.status().stories, 0);
        drop(index);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
