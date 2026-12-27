//! What each outlet answers while the app searches, with the same steps as the app's own test.
use std::sync::Arc;
use std::time::{Duration, Instant};
use newsro_core::net::Http;
use newsro_core::reader::{Fetch, Paced, Refusal};
use newsro_core::sitemap_cache::Validators;
use newsro_core::{model::Source, period::Period, plan::Query, research, search::MatchMode, service::{Engine, EngineConfig}, store::Store};

type Answer<'a, T> = futures::future::BoxFuture<'a, Result<T, Refusal>>;
struct Told(Paced, Instant);
impl Told {
    async fn tell<T>(&self, url: &str, work: Answer<'_, T>) -> Result<T, Refusal> {
        let t = Instant::now();
        let r = work.await;
        let what = match &r { Ok(_) => "ok".to_string(), Err(e) => format!("{e:?}") };
        if url.contains("digi24") || r.is_err() { println!("{:>7.2} s  {what:<14} {:>5} ms  {url}", self.1.elapsed().as_secs_f32(), t.elapsed().as_millis()); }
        r
    }
}
impl Fetch for Told {
    fn page<'a>(&'a self, url: &'a str) -> Answer<'a, Vec<u8>> { Box::pin(self.tell(url, self.0.page(url))) }
    fn prefix<'a>(&'a self, url: &'a str, max: usize) -> Answer<'a, Vec<u8>> { Box::pin(self.tell(url, self.0.prefix(url, max))) }
    fn if_changed<'a>(&'a self, url: &'a str, known: &'a Validators) -> Answer<'a, Option<(Vec<u8>, Validators)>> { Box::pin(self.tell(url, self.0.if_changed(url, known))) }
}

#[tokio::main]
async fn main() {
    let http = Http::new(Duration::from_secs(8));
    let start = Instant::now();
    let told = |budget| Arc::new(Told(Paced { http: http.clone(), budget }, start));
    let engine = Arc::new(Engine::with_fetch(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default(), http.clone(), told(Duration::from_secs(8)), told(Duration::from_secs(8))));
    let feed = engine.load_feed(true).await;
    println!("{:?} feed {}", start.elapsed(), feed.stories.len());
    let latest = engine.load_latest().await;
    println!("{:?} latest {}", start.elapsed(), latest.items.len());
    let pictures: Vec<(String, u32)> = latest.items.iter().filter_map(|a| a.image_url.clone()).map(|u| (u, 320)).collect();
    println!("{} pictures", pictures.len());
    if std::env::args().nth(1).is_some() { engine.prefetch_thumbnails(&pictures).await; }
    println!("{:?} pictures done", start.elapsed());
    for (text, mode, period) in [("guvern", MatchMode::All, Period::All), ("guvern", MatchMode::All, Period::Year { year: 2019 }), ("Paula Herlo", MatchMode::Author, Period::All)] {
        println!("--- {text} {period:?}");
        let q = Query { text: text.into(), mode, period, sort: Default::default(), sources: vec![], video_only: false };
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let last = Arc::new(std::sync::Mutex::new(String::new()));
        let l = last.clone();
        let run = research::run(engine.clone(), q, Some(false), rx, move |s| {
            *l.lock().unwrap() = format!("found {} {:?} {:?}", s.found, s.progress, s.outlets.iter().map(|o| (o.source, o.state, o.text.clone(), o.count)).collect::<Vec<_>>());
        });
        let _ = tokio::time::timeout(Duration::from_secs(25), run).await;
        println!("{:?} {}", start.elapsed(), last.lock().unwrap());
    }
    let _ = Source::Digi24;
}
