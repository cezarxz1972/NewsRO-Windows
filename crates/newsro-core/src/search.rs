//! Latest wire merging and all-time archive search (endpoints, matching, scoring, sorting).

use std::collections::HashMap;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};

use crate::author::is_desk;
use crate::dates::CalendarDay;
use crate::model::{Article, Precision, Source};
use crate::text::{fold, normalize, slug};

// ---------- Latest wire ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Html,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub format: Format,
}

const WP_FIELDS: &str = "date,date_gmt,modified_gmt,link,title,excerpt,jetpack_featured_media_url,parsely,yoast_head_json";

/// WordPress REST posts of any site (HotNews and the user's WordPress sites).
pub fn wordpress_posts(home: &str, query: &str) -> Endpoint {
    Endpoint { url: format!("{home}/wp-json/wp/v2/posts?{query}&_fields={WP_FIELDS}"), format: Format::Json }
}

/// The "latest" listing of each outlet, fetched next to its RSS feed (None: the feed is all there is).
pub fn latest_endpoint(source: Source) -> Option<Endpoint> {
    Some(match source {
        Source::Protv => Endpoint { url: "https://stirileprotv.ro/ultimele-stiri/".into(), format: Format::Html },
        Source::Hotnews => wordpress_posts(source.home(), "per_page=30&orderby=date"),
        Source::Custom(_) | Source::Web(_) => return None,
        _ => Endpoint { url: source.home().to_string(), format: Format::Html },
    })
}

/// One story, one row: the canonical URL, except that a long, specific slug identifies it across
/// section paths (Știrile ProTV lists `/stiri/actualitate/<slug>.html` in RSS and
/// `/stiri/social/<slug>.html` on its page).
fn dedupe_key(a: &Article) -> String {
    let s = slug(&a.url);
    if s.len() >= 24 && s.contains('-') {
        format!("{}|{s}", a.source.id())
    } else {
        a.id.clone()
    }
}

/// A row nobody gave any time for. It waits at the end until its page is read: placed by the
/// moment it was found, a two-day-old story would open the list.
pub fn is_undated(a: &Article) -> bool {
    !a.has_verified_date() && a.outlet_updated_at.is_none()
}

/// Newest first by publication time; stories without any date last.
pub fn sort_wire(items: &mut [Article]) {
    items.sort_by(|a, b| is_undated(a).cmp(&is_undated(b)).then_with(|| b.published_at.cmp(&a.published_at)).then_with(|| a.id.cmp(&b.id)));
}

/// Merges the copies of every story from `feeds` and from outlets' `pages`, drops noise and sorts
/// strictly newest-first to the second. The most trustworthy time wins (a feed's over a card's,
/// then the more exact one); of two equally good ones the earlier is the publication and the later
/// an edit. A named author and an image fill in from the other copy.
pub fn merge_wire(feeds: Vec<Article>, pages: Vec<Article>, now: i64) -> Vec<Article> {
    let trust = |a: &Article, from_page: bool| match a.precision.unwrap_or(Precision::Minute) {
        p if p <= Precision::Day => -1,
        p => p as i32 + if from_page { 0 } else { 10 },
    };
    let mut best: HashMap<String, (Article, i32)> = HashMap::new();
    for (c, from_page) in feeds.into_iter().map(|a| (a, false)).chain(pages.into_iter().map(|a| (a, true))) {
        let (key, ct) = (dedupe_key(&c), trust(&c, from_page));
        let Some((e, et)) = best.remove(&key) else {
            best.insert(key, (c, ct));
            continue;
        };
        let takes_new = if ct == et { ct >= 0 && c.published_at < e.published_at } else { ct > et };
        let ((mut winner, trust), (other, other_trust)) = if takes_new { ((c, ct), (e, et)) } else { ((e, et), (c, ct)) };
        winner.add_outlet_update(other.outlet_updated_at);
        if other_trust == trust && trust >= 0 {
            winner.add_outlet_update(Some(other.published_at));
        }
        if winner.author.as_deref().is_none_or(is_desk) && other.author.is_some() {
            winner.author = other.author;
        }
        if winner.image_url.is_none() {
            winner.image_url = other.image_url;
        }
        best.insert(key, (winner, trust));
    }
    let mut out: Vec<Article> = best
        .into_values()
        .map(|(a, _)| a)
        .filter(|a| !a.is_noise)
        .map(|mut a| {
            if a.precision == Some(Precision::Day) && a.published_at >= now {
                // Only the day is known (stored as noon): it must not open the list in the morning.
                a.published_at = CalendarDay::containing(now).start();
            }
            a.published_at = a.published_at.min(now);
            a.precision.get_or_insert(Precision::Minute);
            a
        })
        .collect();
    sort_wire(&mut out);
    out
}

// ---------- Archive search ----------

const QUERY: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

fn encode(q: &str) -> String {
    utf8_percent_encode(q, QUERY).to_string()
}

fn topic_slug(q: &str) -> String {
    fold(q).split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("+")
}

/// Live search URLs per outlet (verified: Digi24, HotNews, Observator; best effort: the rest).
pub fn search_endpoints(source: Source, query: &str, page: u32) -> Vec<Endpoint> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let page = page.max(1);
    let e = encode(q);
    let t = topic_slug(q);
    let html = |url: String| Endpoint { url, format: Format::Html };
    match source {
        Source::Digi24 => vec![html(format!("https://www.digi24.ro/cautare?q={e}{}", if page > 1 { format!("&p={page}") } else { String::new() }))],
        Source::Hotnews => vec![wordpress_posts(source.home(), &format!("search={e}&page={page}&per_page=20&orderby=relevance"))],
        Source::Custom(_) if source.is_wordpress() => {
            vec![wordpress_posts(source.home(), &format!("search={e}&page={page}&per_page=20&orderby=relevance"))]
        }
        Source::Custom(_) | Source::Web(_) => Vec::new(), // searched in the local index only
        Source::Observator => vec![html(format!(
            "https://observatornews.ro/articole-despre/{t}/{}",
            if page > 1 { format!("?p={page}") } else { String::new() }
        ))],
        Source::Protv => vec![
            html(format!("https://stirileprotv.ro/cautare/?q={e}{}", if page > 1 { format!("&page={page}") } else { String::new() })),
            html(format!(
                "https://stirileprotv.ro/stiri-despre/{}/{}",
                t.replace('+', "-"),
                if page > 1 { format!("?page={page}") } else { String::new() }
            )),
        ],
        Source::Agerpres => vec![html(format!("https://agerpres.ro/search?q={e}{}", if page > 1 { format!("&page={page}") } else { String::new() }))],
        Source::Kanald => vec![html(if page > 1 {
            format!("https://www.kanald.ro/page/{page}/?s={e}")
        } else {
            format!("https://www.kanald.ro/?s={e}")
        })],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode {
    #[default]
    All,
    Title,
    Author,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Relevance,
    Newest,
    Oldest,
}

/// Folded query words ("Știri Iași" → ["stiri", "iasi"]).
pub fn terms(text: &str) -> Vec<String> {
    normalize(text).split_whitespace().map(str::to_string).collect()
}

fn fields(a: &Article, mode: MatchMode) -> String {
    match mode {
        MatchMode::Title => normalize(&a.title),
        MatchMode::Author => normalize(a.author.as_deref().unwrap_or("")),
        MatchMode::All => normalize(&format!("{} {} {} {}", a.title, a.summary, a.author.as_deref().unwrap_or(""), a.source.display_name())),
    }
}

/// Every query word must start some word of the article ("iohan" finds "Iohannis"). No date cutoff.
pub fn matches(a: &Article, query: &str, mode: MatchMode) -> bool {
    let t = terms(query);
    if t.is_empty() {
        return false;
    }
    let f = fields(a, mode);
    let words: Vec<&str> = f.split_whitespace().collect();
    t.iter().all(|term| words.iter().any(|w| w.starts_with(term.as_str())))
}

/// Higher is better: whole-phrase title hits, then title words, author, summary.
pub fn score(a: &Article, query: &str) -> f64 {
    let t = terms(query);
    if t.is_empty() {
        return 0.0;
    }
    let title = normalize(&a.title);
    let author = normalize(a.author.as_deref().unwrap_or(""));
    let summary = normalize(&a.summary);
    let phrase = t.join(" ");
    let mut s = 0.0;
    if fold(&title).contains(&phrase) {
        s += 6.0;
    }
    if fold(&author).contains(&phrase) {
        s += 5.0;
    }
    for term in &t {
        if title.contains(term.as_str()) {
            s += 2.0;
        }
        if author.contains(term.as_str()) {
            s += 1.5;
        }
        if summary.contains(term.as_str()) {
            s += 0.5;
        }
    }
    s
}

pub fn sort_results(mut list: Vec<Article>, query: &str, sort: Sort) -> Vec<Article> {
    match sort {
        Sort::Newest => list.sort_by(|a, b| b.published_at.cmp(&a.published_at).then_with(|| b.id.cmp(&a.id))),
        Sort::Oldest => list.sort_by(|a, b| a.published_at.cmp(&b.published_at).then_with(|| a.id.cmp(&b.id))),
        Sort::Relevance => {
            let mut scored: Vec<(f64, Article)> = list.into_iter().map(|a| (score(&a, query), a)).collect();
            scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.published_at.cmp(&a.1.published_at)));
            return scored.into_iter().map(|(_, a)| a).collect();
        }
    }
    list
}

/// Local results first, remote merged in, deduplicated by canonical URL; a remote copy fills in
/// a missing author or image on the local one.
pub fn merge_results(local: Vec<Article>, remote: Vec<Article>) -> Vec<Article> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, Article> = HashMap::new();
    for a in local.into_iter().chain(remote) {
        if let Some(e) = by_id.get_mut(&a.id) {
            if e.author.is_none() {
                e.author = a.author;
            }
            if e.image_url.is_none() {
                e.image_url = a.image_url;
            }
        } else {
            order.push(a.id.clone());
            by_id.insert(a.id.clone(), a);
        }
    }
    order.into_iter().filter_map(|id| by_id.remove(&id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Category;

    fn a(id: &str, title: &str, author: Option<&str>, at: i64, precision: Option<Precision>) -> Article {
        Article {
            id: id.into(),
            source: Source::Digi24,
            title: title.into(),
            summary: "Rezumat despre buget".into(),
            url: format!("https://{id}"),
            image_url: None,
            published_at: at,
            category: Category::Actualitate,
            is_noise: false,
            author: author.map(str::to_string),
            video: false,
            precision,
            previous_title: None, previous_summary: None, content_updated_at: None, outlet_updated_at: None,
        }
    }

    #[test]
    fn wire_merge_prefers_precise_timestamps_and_named_authors() {
        let rss = a("x", "Știre", Some("Redacția"), 1_000, Some(Precision::Minute));
        let mut listing = a("x", "Știre", Some("Ana Pop"), 1_042, Some(Precision::Second));
        listing.image_url = Some("https://i.jpg".into());
        let other = a("y", "Alta", None, 5_000, None);
        let mut ad = a("z", "Reclamă", None, 9_000, None);
        ad.is_noise = true;
        let merged = merge_wire(vec![rss, other, ad], vec![listing], 4_000);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id, "y");
        assert_eq!(merged[0].published_at, 4_000, "future clamped to now");
        assert_eq!(merged[1].published_at, 1_000, "the feed's time beats a card's");
        assert_eq!(merged[1].author.as_deref(), Some("Ana Pop"));
        assert_eq!(merged[1].precision, Some(Precision::Minute));
    }

    #[test]
    fn search_endpoints_encode_queries_and_pages() {
        let digi = search_endpoints(Source::Digi24, "Știri Iași", 2);
        assert_eq!(digi[0].url, "https://www.digi24.ro/cautare?q=%C8%98tiri%20Ia%C8%99i&p=2");
        assert_eq!(search_endpoints(Source::Observator, "Klaus Iohannis", 1)[0].url, "https://observatornews.ro/articole-despre/klaus+iohannis/");
        assert_eq!(search_endpoints(Source::Protv, "buget 2027", 1)[1].url, "https://stirileprotv.ro/stiri-despre/buget-2027/");
        assert!(search_endpoints(Source::Hotnews, "x", 3)[0].url.contains("search=x&page=3"));
        assert_eq!(search_endpoints(Source::Kanald, "a", 2)[0].url, "https://www.kanald.ro/page/2/?s=a");
        assert!(search_endpoints(Source::Digi24, "  ", 1).is_empty());
    }

    #[test]
    fn diacritic_insensitive_prefix_matching_and_modes() {
        let x = a("x", "Klaus Iohannis la Iași", Some("Ștefan Pop"), 0, None);
        assert!(matches(&x, "iohan iasi", MatchMode::All));
        assert!(matches(&x, "IAȘI", MatchMode::Title));
        assert!(matches(&x, "stefan", MatchMode::Author));
        assert!(!matches(&x, "stefan", MatchMode::Title));
        assert!(!matches(&x, "", MatchMode::All));
        assert!(matches(&x, "digi24", MatchMode::All), "source name is searchable");
    }

    #[test]
    fn relevance_newest_and_oldest_sorting() {
        let strong = a("s", "Bugetul pe 2027 adoptat", None, 1, None);
        let weak = a("w", "Altceva", None, 3, None);
        let mid = a("m", "Despre buget", None, 2, None);
        let rel = sort_results(vec![weak.clone(), mid.clone(), strong.clone()], "bugetul", Sort::Relevance);
        assert_eq!(rel[0].id, "s");
        let newest = sort_results(vec![strong.clone(), weak.clone(), mid.clone()], "x", Sort::Newest);
        assert_eq!(newest.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["w", "m", "s"]);
        let oldest = sort_results(vec![weak, mid, strong], "x", Sort::Oldest);
        assert_eq!(oldest[0].id, "s");
    }

    #[test]
    fn merge_fills_missing_author_and_image_from_remote() {
        let local = a("x", "T", None, 0, None);
        let mut remote = a("x", "T", Some("Ana Pop"), 0, None);
        remote.image_url = Some("i".into());
        let merged = merge_results(vec![local], vec![remote, a("y", "U", None, 0, None)]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].author.as_deref(), Some("Ana Pop"));
        assert_eq!(merged[0].image_url.as_deref(), Some("i"));
    }
}
