//! Last-resort listing reader, for when an outlet changed its pages and the outlet's own parser
//! finds nothing. It relies only on markup every news site keeps for search engines: JSON-LD
//! lists, `<article>` cards, and finally same-site links that look like stories.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use crate::dates::parse_romanian_date;
use crate::hygiene::{clean_listing_title, is_promo_image};
use crate::model::{Article, Precision, Source};
use crate::parse::{make_article, url_date, ArticleInput};
use crate::text::{canonical, collapse_whitespace, plain_text, resolve_url};

#[derive(Default)]
struct Item {
    url: String,
    title: String,
    summary: String,
    image: Option<String>,
    published: Option<(i64, Precision)>,
}

struct Collector {
    source: Source,
    items: Vec<Item>,
    seen: HashSet<String>,
}

impl Collector {
    fn add(&mut self, mut item: Item) {
        item.title = clean_listing_title(&item.title);
        if is_story_url(&item.url, self.source) && (15..=300).contains(&item.title.chars().count()) && self.seen.insert(canonical(&item.url)) {
            self.items.push(item);
        }
    }

    fn structured(&mut self, node: &Value, depth: u32) {
        if depth > 6 {
            return;
        }
        if let Value::Array(items) = node {
            items.iter().for_each(|i| self.structured(i, depth + 1));
        }
        let Value::Object(object) = node else { return };
        for key in ["@graph", "itemListElement", "item"] {
            if let Some(inner) = object.get(key) {
                self.structured(inner, depth + 1);
            }
        }
        let text = |key: &str| object.get(key).and_then(Value::as_str);
        let kind = object.get("@type").and_then(|t| t.as_str().or_else(|| t.get(0)?.as_str())).unwrap_or_default();
        let is_story = ["NewsArticle", "Article", "ReportageNewsArticle", "BlogPosting", "ListItem", "VideoObject"].contains(&kind);
        let Some(url) = text("url").or_else(|| text("@id")).or_else(|| text("mainEntityOfPage")).filter(|_| is_story) else { return };
        let image = object.get("image").and_then(|i| i.as_str().or_else(|| i.get("url")?.as_str()).or_else(|| i.get(0)?.as_str()));
        self.add(Item {
            url: url.to_string(),
            title: plain_text(text("headline").or_else(|| text("name")).unwrap_or_default()),
            summary: text("description").map(plain_text).unwrap_or_default(),
            image: image.map(str::to_string),
            published: text("datePublished").and_then(parse_romanian_date),
        });
    }
}

fn words_of(e: ElementRef) -> String {
    collapse_whitespace(&e.text().collect::<Vec<_>>().join(" "))
}

/// The outlet's own host and the path of a story, not of a section, tag, author or search page.
fn is_story_url(url: &str, source: Source) -> bool {
    const OTHER: [&str; 16] = [
        "/tag/", "/tags/", "/autor/", "/author/", "/cautare", "/search", "/categorie/", "/category/", "/page/", "/login", "/contact", "/despre", "/abonare",
        "/newsletter", "/emisiuni/", "/live",
    ];
    static NUMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-\d{4,}$").unwrap());
    let Some(parsed) = url::Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https")) else { return false };
    let path = parsed.path().to_lowercase();
    if Source::of_url(url) != Some(source) || crate::protv::is_foreign(url) || OTHER.iter().any(|o| path.contains(o)) {
        return false;
    }
    let last = path.split('/').rfind(|p| !p.is_empty()).unwrap_or_default();
    if last.ends_with(".html") || last.ends_with(".htm") {
        return last.len() >= 15;
    }
    last.matches('-').count() >= 3 || NUMBERED.is_match(last)
}

pub fn articles(html: &str, source: Source, now: i64) -> Vec<Article> {
    let select = |css: &str| Selector::parse(css).expect("selector");
    let doc = Html::parse_document(html);
    let mut found = Collector { source, items: Vec::new(), seen: HashSet::new() };
    for script in doc.select(&select("script[type='application/ld+json']")) {
        if let Ok(json) = serde_json::from_str(&script.text().collect::<String>()) {
            found.structured(&json, 0);
        }
    }
    let address = |e: ElementRef| resolve_url(e.value().attr("href")?, source.home());
    let (headline_link, any_link, headline, time, picture, teaser) =
        (select("h1 a[href], h2 a[href], h3 a[href], h4 a[href]"), select("a[href]"), select("h1, h2, h3, h4"), select("time[datetime]"), select("img"), select("p"));
    for card in doc.select(&select("article")) {
        let Some(link) = card.select(&headline_link).next().or_else(|| card.select(&any_link).next()) else { continue };
        let Some(url) = address(link) else { continue };
        let title = card.select(&headline).next().map(words_of).filter(|t| t.chars().count() >= 15).unwrap_or_else(|| words_of(link));
        let image = card.select(&picture).next().and_then(|i| ["data-src", "data-lazy-src", "src"].iter().find_map(|a| resolve_url(i.value().attr(a)?, source.home())));
        found.add(Item {
            url,
            title,
            summary: card.select(&teaser).next().map(words_of).filter(|t| t.chars().count() >= 30).unwrap_or_default(),
            image: image.filter(|i| !i.starts_with("data:") && !is_promo_image(i)),
            published: card.select(&time).next().and_then(|t| parse_romanian_date(t.value().attr("datetime")?)),
        });
    }
    if found.items.len() < 5 {
        for link in doc.select(&any_link) {
            let title = words_of(link);
            if let Some(url) = address(link).filter(|_| title.chars().count() >= 25) {
                found.add(Item { url, title, ..Default::default() });
            }
        }
    }
    found
        .items
        .into_iter()
        .map(|item| {
            let published = item.published.or_else(|| url_date(&item.url).map(|ms| (ms, Precision::Day)));
            let mut a = make_article(ArticleInput {
                url: &item.url,
                title: item.title,
                summary: item.summary,
                image_url: item.image,
                published_at: published.map_or(now, |p| p.0.min(now)),
                source,
                raw_category: None,
                author: None,
            });
            a.precision = Some(published.map_or(Precision::Unknown, |p| p.1));
            a
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cards_and_links_of_an_unknown_layout() {
        let html = r#"<article><h2><a href="/stiri/actualitate/bugetul-pe-2021-a-fost-votat.html">Bugetul pe 2021 a fost votat</a></h2><time datetime="2021-03-02T10:00:00+02:00">2 martie</time></article>
          <a href="/tag/buget-si-alte-lucruri-de-stat">Toate știrile despre bugetul de stat</a>
          <a href="https://protv.md/actualitate/o-stire-de-la-chisinau-123456.html">O știre de la Chișinău, din altă redacție</a>
          <a href="/stiri/social/o-alta-stire-din-pagina.html">O altă știre destul de lungă din pagină</a>"#;
        let found = articles(html, Source::Protv, i64::MAX);
        assert_eq!(found.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Bugetul pe 2021 a fost votat", "O altă știre destul de lungă din pagină"]);
        assert_eq!(found[0].precision, Some(Precision::Second));
        assert_eq!(found[1].precision, Some(Precision::Unknown), "never dated now");
    }
}
