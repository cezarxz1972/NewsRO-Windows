//! How Digi24's search answers this machine.
use std::time::{Duration, Instant};
use newsro_core::net::{Http, USER_AGENT};
#[tokio::main]
async fn main() {
    println!("{USER_AGENT}");
    let http = Http::new(Duration::from_secs(20));
    for url in ["https://www.digi24.ro/rss", "https://www.digi24.ro/cautare?q=guvern", "https://www.digi24.ro/cautare?q=buget", "https://www.digi24.ro/autor/paula-herlo", "https://www.digi24.ro/stiri/actualitate"] {
        let t = Instant::now();
        match http.get_bytes(url, false, &[], 8 << 20).await {
            Ok(b) => println!("{url}: {} bytes after {:?}", b.len(), t.elapsed()),
            Err(e) => println!("{url}: {e:?} after {:?}", t.elapsed()),
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}
