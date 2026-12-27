//! At what pace Digi24 stops answering one reader, and for how long. At most 160 pages.
use std::sync::Arc;
use std::time::{Duration, Instant};
use newsro_core::net::Http;
use newsro_core::{model::Source, service::{Engine, EngineConfig}, store::Store};

#[tokio::main]
async fn main() {
    let pause = Duration::from_millis(std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(1000));
    let engine = Engine::new(Arc::new(Store::in_memory().unwrap()), None, EngineConfig::default());
    let latest = engine.load_latest().await;
    let pages: Vec<String> = latest.items.iter().filter(|a| a.source == Source::Digi24).map(|a| a.url.clone()).collect();
    println!("{} pages, one every {pause:?}", pages.len());
    let http = Http::new(Duration::from_secs(8));
    let start = Instant::now();
    let mut stopped = None;
    for n in 1..=160 {
        let t = Instant::now();
        let answer = http.get_bytes(&pages[n % pages.len()], false, &[], 8 << 20).await;
        if let Err(e) = answer {
            println!("page {n} after {:.0} s: {e:?}", start.elapsed().as_secs_f32());
            stopped = Some(Instant::now());
            break;
        }
        if n % 20 == 0 { println!("page {n} after {:.0} s: ok, {} ms", start.elapsed().as_secs_f32(), t.elapsed().as_millis()); }
        tokio::time::sleep(pause.saturating_sub(t.elapsed())).await;
    }
    let Some(stopped) = stopped else { return };
    for wait in [15, 30, 60, 60, 120, 120, 180] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        let ok = Http::new(Duration::from_secs(8)).get_bytes("https://www.digi24.ro/rss", false, &[], 8 << 20).await.map(|b| b.len()).map_err(|e| e.to_string());
        println!("{:.0} s after it stopped: {ok:?}", stopped.elapsed().as_secs_f32());
        if ok.is_ok() { return; }
    }
}
