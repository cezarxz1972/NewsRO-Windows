//! Universal RSS 2.0 / RSS 1.0 (RDF) / Atom 1.0 parser for user-added sites, with the channel
//! metadata discovery needs (name, homepage, icon, WordPress generator). The built-in outlets keep
//! the strict [`crate::rss`] parser.

use std::sync::LazyLock;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use regex::Regex;

use crate::model::{Article, Category, Source};
use crate::parse::{articles_from_items, from_raw_category};
use crate::rss::RssItem;
use crate::text::{decode_entities, normalize, plain_text, title_from_slug};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Channel {
    pub title: String,
    pub link: String,
    pub generator: String,
    pub image: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Feed {
    pub channel: Channel,
    pub items: Vec<RssItem>,
}

#[derive(Default)]
struct Entry {
    item: RssItem,
    categories: Vec<String>,
    published: String,
    updated: String,
}

fn attr(tag: &BytesStart, name: &str) -> Option<String> {
    tag.attributes().flatten().find(|a| a.key.as_ref() == name).map(|a| decode_entities(&a.value).trim().to_string()).filter(|v| !v.is_empty())
}

/// XML feeds only, never an HTML page.
pub fn looks_like_feed(text: &str) -> bool {
    let head: String = text.chars().take(2048).collect::<String>().to_lowercase();
    !head.contains("<html") && !head.contains("<!doctype html") && ["<rss", "<feed", "<rdf:rdf", "<channel"].iter().any(|t| head.contains(t))
}

/// None when the document is not a feed. A feed that breaks midway keeps the items read so far.
pub fn parse_feed(xml: &str) -> Option<Feed> {
    if !looks_like_feed(xml) {
        return None;
    }
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}').trim_start());
    reader.config_mut().check_end_names = false;
    let mut feed = Feed::default();
    let mut stack: Vec<String> = Vec::new();
    let mut entry: Option<Entry> = None;
    let mut text = String::new();
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(tag) => {
                let name = tag.name().as_ref().to_lowercase();
                open(&name, &tag, &mut feed.channel, &mut entry, &stack);
                stack.push(name);
                text.clear();
            }
            Event::Empty(tag) => {
                let name = tag.name().as_ref().to_lowercase();
                open(&name, &tag, &mut feed.channel, &mut entry, &stack);
            }
            Event::Text(t) => text.push_str(&decode_entities(t.as_ref())),
            Event::GeneralRef(r) => text.push_str(&decode_entities(&format!("&{};", r.as_ref() as &str))),
            Event::CData(d) => text.push_str(d.as_ref()),
            Event::End(tag) => {
                let name = tag.name().as_ref().to_lowercase();
                stack.pop();
                let parent = stack.last().map(String::as_str).unwrap_or("");
                let value = text.trim().to_string();
                text.clear();
                if name == "item" || name == "entry" {
                    if let Some(e) = entry.take() {
                        feed.items.push(finish(e));
                    }
                } else if let Some(e) = entry.as_mut() {
                    close_item(e, &name, parent, value);
                } else {
                    close_channel(&mut feed.channel, &name, parent, value);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    (!feed.items.is_empty() || !feed.channel.title.is_empty()).then_some(feed)
}

fn open(name: &str, tag: &BytesStart, channel: &mut Channel, entry: &mut Option<Entry>, stack: &[String]) {
    if name == "item" || name == "entry" {
        *entry = Some(Entry::default());
        return;
    }
    let rel = || attr(tag, "rel").unwrap_or_else(|| "alternate".into()).to_lowercase();
    let Some(e) = entry.as_mut() else {
        match name {
            "link" if channel.link.is_empty() && rel() == "alternate" => channel.link = attr(tag, "href").unwrap_or_default(),
            "itunes:image" if channel.image.is_none() => channel.image = attr(tag, "href"),
            _ => {}
        }
        return;
    };
    // Atom <source> repeats the metadata of the feed an entry was copied from.
    if stack.iter().any(|s| s == "source") {
        return;
    }
    let image = &mut e.item.image_url;
    match name {
        "link" => {
            if let Some(href) = attr(tag, "href") {
                let is_image = attr(tag, "type").is_some_and(|t| t.starts_with("image"));
                match rel().as_str() {
                    "alternate" if e.item.link.is_empty() => e.item.link = href,
                    "enclosure" if is_image && image.is_none() => *image = Some(href),
                    _ => {}
                }
            }
        }
        "enclosure" if image.is_none() => {
            static PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(jpe?g|png|webp)(\?|$)").unwrap());
            *image = attr(tag, "url").filter(|u| attr(tag, "type").map(|t| t.starts_with("image")).unwrap_or_else(|| PICTURE.is_match(u)));
        }
        "media:content" | "media:thumbnail" if image.is_none() => {
            let picture = attr(tag, "medium").is_none_or(|m| m == "image") && attr(tag, "type").is_none_or(|t| t.starts_with("image"));
            *image = attr(tag, "url").filter(|_| picture);
        }
        "category" => e.categories.extend(attr(tag, "label").or_else(|| attr(tag, "term"))),
        _ => {}
    }
}

fn close_item(e: &mut Entry, name: &str, parent: &str, value: String) {
    if value.is_empty() {
        return;
    }
    let item = &mut e.item;
    let first = |slot: &mut String, v: String| {
        if slot.is_empty() {
            *slot = v;
        }
    };
    match name {
        "title" if parent == "item" || parent == "entry" => item.title = value,
        "link" => first(&mut item.link, value),
        "guid" | "id" => first(&mut item.guid, value),
        "description" | "summary" => first(&mut item.description, value),
        "content:encoded" | "content" => first(&mut item.content_encoded, value),
        "pubdate" | "dc:date" => first(&mut item.pub_date, value),
        "published" | "issued" => e.published = value,
        "updated" | "modified" => e.updated = value,
        "category" | "dc:subject" => e.categories.push(value),
        "dc:creator" => item.author = value,
        "name" if parent == "author" => first(&mut item.author, value),
        // RSS <author>: "redactia@site.ro (Ion Popescu)".
        "author" if parent == "item" => {
            let person = match (value.find('('), value.rfind(')')) {
                (Some(a), Some(b)) if b > a => value[a + 1..b].to_string(),
                _ if value.contains('@') => String::new(),
                _ => value,
            };
            first(&mut item.author, person);
        }
        _ => {}
    }
}

fn close_channel(c: &mut Channel, name: &str, parent: &str, value: String) {
    if value.is_empty() {
        return;
    }
    match (name, parent) {
        ("title", "channel" | "feed") if c.title.is_empty() => c.title = plain_text(&value),
        ("link", "channel") if c.link.is_empty() => c.link = value,
        ("generator", _) if c.generator.is_empty() => c.generator = value,
        ("url", "image") | ("logo" | "icon", "feed") if c.image.is_none() => c.image = Some(value),
        _ => {}
    }
}

fn finish(e: Entry) -> RssItem {
    let mut item = e.item;
    if item.pub_date.is_empty() {
        item.pub_date = if e.published.is_empty() { e.updated.clone() } else { e.published };
    }
    item.updated = e.updated;
    item.category = primary_category(&e.categories).unwrap_or_default();
    if item.image_url.is_none() {
        item.image_url = first_editorial_image(&item.content_encoded).or_else(|| first_editorial_image(&item.description));
    }
    item.image_url = item.image_url.map(|u| if let Some(rest) = u.strip_prefix("//") { format!("https://{rest}") } else { u });
    // WordPress signs every excerpt: "The post … appeared first on …".
    static SIGNATURE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)(<p>\s*)?(The post\s.{0,600}?appeared first on|(Articolul|Postarea)\s.{0,600}?apare prima dat[ăa] (în|pe)).*$").unwrap());
    item.description = SIGNATURE.replace(&item.description, "").into_owned();
    if plain_text(&item.title).is_empty() {
        // A headline-less item still links to an article: hydration replaces this placeholder.
        item.title = title_from_slug(if item.link.is_empty() { &item.guid } else { &item.link });
    }
    item
}

/// The most telling tag: health / education, a specific section, general news, then the first one.
fn primary_category(tags: &[String]) -> Option<String> {
    let clean: Vec<String> = tags.iter().map(|t| plain_text(t)).filter(|t| !t.is_empty()).collect();
    let special = |t: &&String| crate::topics::explicit_health_or_education(normalize(t).trim(), "").is_some();
    let section = |t: &String| from_raw_category(normalize(t).trim()).unwrap_or(Category::Divers);
    let specific = |t: &&String| !matches!(section(t), Category::Divers | Category::Actualitate);
    let general = |t: &&String| section(t) == Category::Actualitate;
    clean.iter().find(special).or_else(|| clean.iter().find(specific)).or_else(|| clean.iter().find(general)).or(clean.first()).cloned()
}

fn first_editorial_image(html: &str) -> Option<String> {
    static IMG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<img\b[^>]*>").unwrap());
    static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)\s(data-src|data-lazy-src|src|width|height)\s*=\s*["']([^"']+)["']"#).unwrap());
    IMG.find_iter(html).find_map(|tag| {
        let value = |name: &str| ATTR.captures_iter(tag.as_str()).find(|c| c[1].eq_ignore_ascii_case(name)).map(|c| c[2].trim().to_string());
        let src = value("data-src").or_else(|| value("data-lazy-src")).or_else(|| value("src"))?;
        let small = |name: &str, min: u32| value(name).and_then(|v| v.parse::<u32>().ok()).is_some_and(|n| n < min);
        const JUNK: &[&str] = &[
            "pixel", "tracking", "track.", "/beacon", "1x1", "spacer", "blank.", "feedburner", "doubleclick", "stats.wp.com", "gravatar", "avatar", "emoji",
            "smilies", "/wp-includes/", "app-store", "appstore", "google-play", "googleplay", "badge", "logo.", "favicon", "/icons/", ".svg",
        ];
        let lower = src.to_lowercase();
        let ok = (lower.starts_with("http") || lower.starts_with("//")) && !small("width", 120) && !small("height", 80) && !JUNK.iter().any(|j| lower.contains(j));
        ok.then(|| src.replace("&amp;", "&"))
    })
}

/// The feed's items as articles of `source`.
pub fn feed_articles(feed: &Feed, source: Source, now: i64) -> Vec<Article> {
    articles_from_items(&feed.items, source, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::intern;
    use crate::model::Precision;

    fn site() -> Source {
        Source::Custom(intern("custom:exemplu-ro"))
    }

    #[test]
    fn wordpress_rss_with_many_tags_and_signature() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0" xmlns:content="c" xmlns:dc="d"><channel><title>Exemplu.ro - Ultimele știri</title>
          <atom:link href="https://exemplu.ro/feed" rel="self"/><link>https://exemplu.ro</link><generator>https://wordpress.org/?v=6.9</generator>
          <image><url>https://exemplu.ro/wp-content/uploads/cropped-i-32x32.png</url><title>Exemplu</title><link>https://exemplu.ro</link></image>
          <item><title>Guvernul &#8222;taie&#8221; taxele</title><link>https://exemplu.ro/guvernul-taie-taxele/</link><dc:creator><![CDATA[Ana Pop]]></dc:creator>
            <pubDate>Mon, 21 Dec 2026 10:20:30 +0000</pubDate><category>Eveniment special</category><category>Politică</category>
            <description><![CDATA[<p>Pe scurt.</p><p>The post <a href="x">Guvernul</a> appeared first on <a href="y">Exemplu</a>.</p>]]></description>
            <content:encoded><![CDATA[<img src="https://stats.wp.com/b.gif"><img width="800" src="https://exemplu.ro/a.jpg?x=1&amp;y=2">]]></content:encoded></item>
        </channel></rss>"#;
        let feed = parse_feed(xml).unwrap();
        assert_eq!((feed.channel.link.as_str(), feed.channel.title.as_str()), ("https://exemplu.ro", "Exemplu.ro - Ultimele știri"));
        assert!(feed.channel.generator.contains("wordpress"));
        let a = &feed_articles(&feed, site(), i64::MAX)[0];
        assert_eq!((a.title.as_str(), a.summary.as_str(), a.author.as_deref()), ("Guvernul „taie” taxele", "Pe scurt.", Some("Ana Pop")));
        assert_eq!((a.category, a.precision), (Category::Politica, Some(Precision::Second)));
        assert_eq!(a.image_url.as_deref(), Some("https://exemplu.ro/a.jpg?x=1&y=2"));
    }

    #[test]
    fn atom_and_rdf() {
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Blog</title><link rel="self" href="https://b.ro/atom"/><link href="https://b.ro/"/>
          <entry><title>Un titlu</title><link rel="alternate" href="https://b.ro/un-titlu"/><published>2026-12-20T08:00:00Z</published><updated>2026-12-21T08:00:00Z</updated>
          <author><name>Ion Ionescu</name></author><category term="sport"/></entry></feed>"#;
        let feed = parse_feed(atom).unwrap();
        assert_eq!(feed.channel.link, "https://b.ro/");
        let a = &feed_articles(&feed, site(), i64::MAX)[0];
        assert_eq!((a.author.as_deref(), a.category, a.published_at), (Some("Ion Ionescu"), Category::Sport, 1_797_753_600_000));
        let rdf = r#"<rdf:RDF><channel><title>R</title></channel><item><title>T1</title><link>https://r.ro/t1</link></item></rdf:RDF>"#;
        let undated = &feed_articles(&parse_feed(rdf).unwrap(), site(), 5)[0];
        assert_eq!(undated.precision, Some(Precision::Unknown), "never pretends the item is new");
    }

    #[test]
    fn html_is_not_a_feed_and_broken_xml_keeps_what_it_read() {
        assert!(parse_feed("<!doctype html><html><head><title>x</title></head></html>").is_none());
        let cut = "<rss><channel><title>T</title><item><title>Unu</title><link>https://a.ro/1</link></item><item><title>Do";
        assert_eq!(parse_feed(cut).unwrap().items.len(), 1);
    }
}
