//! Reads days of an outlet's archive from the live site with the app's own engine, and opens two of
//! each day's stories in its Reader. Prints one row of a Markdown table for each day, and keeps
//! everything it found as JSON.
//!
//! `cargo run --release --example archive_days -- protv out.json 2009-03-17 2012-07-29`
//!
//! It keeps the pace the app keeps, so a day of Știrile ProTV may wait for the site's allowance.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use newsro_core::dates::CalendarDay;
use newsro_core::day_archive::Stop;
use newsro_core::edition::Again;
use newsro_core::gate::PACED_BURST;
use newsro_core::model::{Article, Precision, Source};
use newsro_core::net::Http;
use newsro_core::protv::is_foreign_host;
use newsro_core::reader::{Fetch, Paced, Refusal};
use newsro_core::service::{Engine, EngineConfig, Fetchers};
use newsro_core::sitemap_cache::Validators;
use newsro_core::store::Store;
use newsro_core::subsites;
use serde_json::{json, Value};

/// The app's own way to ask an outlet, with a list of what was asked.
struct Watched {
    paced: Paced,
    asked: Mutex<Vec<String>>,
}

impl Watched {
    fn note(&self, url: &str) {
        self.asked.lock().unwrap().push(url.to_string());
    }
}

type Answer<'a, T> = BoxFuture<'a, Result<T, Refusal>>;

impl Fetch for Watched {
    fn page<'a>(&'a self, url: &'a str) -> Answer<'a, Vec<u8>> {
        self.note(url);
        self.paced.page(url)
    }
    fn prefix<'a>(&'a self, url: &'a str, max: usize) -> Answer<'a, Vec<u8>> {
        self.note(url);
        self.paced.prefix(url, max)
    }
    fn if_changed<'a>(&'a self, url: &'a str, known: &'a Validators) -> Answer<'a, Option<(Vec<u8>, Validators)>> {
        self.note(url);
        self.paced.if_changed(url, known)
    }
    fn refusal(&self, url: &str) -> Option<String> {
        self.paced.refusal(url)
    }
    fn expected_wait(&self, url: &str) -> Duration {
        self.paced.expected_wait(url)
    }
    fn room(&self, url: &str) -> usize {
        self.paced.room(url)
    }
}

fn is_foreign(url: &str) -> bool {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(is_foreign_host)).unwrap_or(false)
}

/// When a story was published, as exactly as its outlet says.
fn when(at: i64, precision: Precision) -> String {
    let stamp = CalendarDay::local_stamp(at);
    match precision {
        Precision::Unknown => "fără dată".into(),
        Precision::Day => CalendarDay::containing(at).iso(),
        _ => stamp,
    }
}

/// Stories to open, best first: one with a video, one of another part of the site, then the rest, in
/// case a page is gone.
fn samples(articles: &[Article]) -> Vec<&Article> {
    let part = |a: &Article| subsites::of_article(a).map(|p| p.id);
    let first = articles.iter().find(|a| a.shows_video()).or(articles.first());
    let second = articles.iter().rev().find(|a| first.is_some_and(|f| f.id != a.id && (part(f) != part(a) || part(a).is_none())));
    let mut picked: Vec<&Article> = first.into_iter().chain(second).collect();
    let rest: Vec<&Article> = articles.iter().filter(|a| !picked.iter().any(|p| p.id == a.id)).take(3).collect();
    picked.extend(rest);
    picked
}

async fn open(engine: &Engine, a: &Article) -> Value {
    engine.http().wait_paced(&a.url, 0, PACED_BURST).await;
    let part = subsites::of_article(a).map(|p| p.display_name);
    match engine.article(&a.url, &a.title, &a.summary).await {
        Ok(page) => {
            let c = &page.content;
            let text: usize = c.blocks.iter().filter_map(|b| b.text()).map(|t| t.chars().count()).sum();
            json!({
                "url": a.url, "title": a.title, "part": part, "listed": when(a.published_at, a.precision.unwrap_or(Precision::Second)),
                "date": c.published_at.map(|at| when(at, c.published_precision.unwrap_or(Precision::Minute))),
                "author": c.author, "characters": text, "picture": c.lead_image, "video": c.video.as_ref().map(|v| v.url.clone()),
            })
        }
        Err(e) => json!({ "url": a.url, "title": a.title, "part": part, "failure": e }),
    }
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let source = args.next().and_then(|id| Source::from_id(&id)).expect("an outlet: protv, digi24, …");
    let output = args.next().expect("a file for what was found");
    let config = EngineConfig::default();
    let http = Http::new(config.source_budget);
    let watched = Arc::new(Watched { paced: Paced { http: http.clone(), budget: config.source_budget, spare: 0, burst: PACED_BURST }, asked: Mutex::default() });
    let engine = Engine::with_fetch(Arc::new(Store::in_memory().unwrap()), None, config, http, Fetchers::only(watched.clone()));

    let mut all = Vec::new();
    println!("| Day | Stories | Parts | Picture / video | Read | Opened: date on its page, characters, byline | protv.md |\n|---|---|---|---|---|---|---|");
    for day in args {
        let query = Engine::detect_date(&day).expect("a day such as 2012-07-29");
        watched.asked.lock().unwrap().clear();
        let started = Instant::now();
        let found = engine.date_archive(&query, &[source], &Again::default(), &Stop::never(), |_| ()).await;
        let seconds = started.elapsed().as_secs();
        let asked = std::mem::take(&mut *watched.asked.lock().unwrap());
        let count = |part: &str| asked.iter().filter(|u| u.contains(part)).count();
        let copies = count("web.archive.org");
        let files = count("sitemap");
        let lists = asked.len() - copies - files;
        let outside = found.articles.iter().filter(|a| CalendarDay::containing(a.published_at) != query.day).count();
        let foreign = asked.iter().chain(found.articles.iter().map(|a| &a.url)).filter(|u| is_foreign(u)).count();
        let parts: BTreeSet<&str> = found.articles.iter().filter_map(subsites::of_article).map(|p| p.display_name).collect();
        let pictures = found.articles.iter().filter(|a| a.image_url.is_some()).count();
        let videos = found.articles.iter().filter(|a| a.shows_video()).count();
        let exact = found.articles.iter().filter(|a| a.has_exact_time()).count();
        let mut opened = Vec::new();
        for a in samples(&found.articles) {
            if opened.iter().filter(|o: &&Value| o["failure"].is_null()).count() == 2 {
                break;
            }
            opened.push(open(&engine, a).await);
        }
        let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("–").replace('|', "/");
        let said: Vec<String> = opened
            .iter()
            .map(|o| {
                let extras = [("picture", "picture"), ("video", "video")].iter().filter(|(key, _)| o[*key].is_string()).map(|(_, name)| format!(", {name}")).collect::<String>();
                format!("[{}]({}): {}, {}, {}{extras}{}", text(o, "title"), text(o, "url"), text(o, "date"), o["characters"], text(o, "author"), o["failure"].as_str().map(|f| format!(" FAILED {f}")).unwrap_or_default())
            })
            .collect();
        println!("| {day} | {} | {} | {pictures} / {videos} | {files} files, {lists} pages, {copies} copies, {seconds} s | {} | {foreign} |", found.articles.len(), parts.len(), said.join("<br>"));
        all.push(json!({
            "day": day, "stories": found.articles.len(), "exactTimes": exact, "outsideDay": outside, "pictures": pictures, "videos": videos, "parts": parts,
            "status": found.statuses.get(&source), "seconds": seconds, "asked": asked, "protvMd": foreign, "opened": opened,
            "list": found.articles.iter().map(|a| json!([when(a.published_at, a.precision.unwrap_or(Precision::Second)), a.title, a.url])).collect::<Vec<_>>(),
        }));
        std::fs::write(&output, serde_json::to_string_pretty(&all).unwrap()).unwrap();
    }
}
