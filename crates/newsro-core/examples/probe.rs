//! What makes Digi24 stop answering one reader: how many at once, or how many different pages.
//! At most 160 pages.
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};
use futures::StreamExt;
use newsro_core::net::Http;

#[tokio::main]
async fn main() {
    let arg = |n: usize| std::env::args().nth(n).and_then(|a| a.parse::<usize>().ok()).unwrap_or(1);
    let (at_once, different) = (arg(1), arg(2));
    let http = Http::new(Duration::from_secs(8));
    let month = http.get_text("https://www.digi24.ro/sitemaps/sitemap-articles-2026-12.xml", false).await;
    let month = match month { Ok(m) => m, Err(e) => return println!("closed from the start: {e:?}") };
    let pages: Vec<String> = month.split("<loc>").skip(1).filter_map(|p| p.split("</loc>").next()).filter(|u| u.contains("/stiri/")).take(different).map(str::to_string).collect();
    println!("{at_once} at once, {} different pages", pages.len());
    let start = Instant::now();
    let failed = AtomicUsize::new(0);
    futures::stream::iter((0..160).map(|n| (n, pages[n % pages.len()].clone()))).for_each_concurrent(at_once, |(n, url)| {
        let (http, failed) = (http.clone(), &failed);
        async move {
            if failed.load(SeqCst) >= 3 { return; }
            let t = Instant::now();
            let answer = http.get_bytes(&url, false, &[], 8 << 20).await;
            if let Err(e) = &answer {
                failed.fetch_add(1, SeqCst);
                println!("page {n} after {:.0} s: {e:?}", start.elapsed().as_secs_f32());
            } else if n % 20 == 0 || t.elapsed().as_millis() > 1500 {
                println!("page {n} after {:.0} s: ok, {} ms", start.elapsed().as_secs_f32(), t.elapsed().as_millis());
            }
            tokio::time::sleep(Duration::from_millis(300).saturating_sub(t.elapsed())).await;
        }
    }).await;
    println!("page end after {:.0} s, {} failed", start.elapsed().as_secs_f32(), failed.load(SeqCst));
    if failed.load(SeqCst) == 0 { return; }
    let stopped = Instant::now();
    for wait in [15, 30, 60, 60, 120, 120, 180] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        let ok = Http::new(Duration::from_secs(8)).get_bytes("https://www.digi24.ro/rss", false, &[], 8 << 20).await.map(|b| b.len()).map_err(|e| e.to_string());
        println!("{:.0} s after it stopped: {ok:?}", stopped.elapsed().as_secs_f32());
        if ok.is_ok() { return; }
    }
}
