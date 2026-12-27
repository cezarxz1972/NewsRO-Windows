//! Streaming RSS 2.0 parser (quick-xml): no DOM, tolerant of HTML entities, strict about
//! truncated documents.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::text::decode_entities;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RssItem {
    pub title: String,
    pub link: String,
    pub guid: String,
    pub description: String,
    pub content_encoded: String,
    pub pub_date: String,
    pub category: String,
    pub author: String,
    pub image_url: Option<String>,
    /// Atom `<updated>`: when the entry was last edited.
    pub updated: String,
    /// `<source url="…">`: whose story it is, in a feed that gathers several outlets.
    pub source_name: String,
    pub source_url: String,
}

#[derive(Debug, thiserror::Error)]
pub enum RssError {
    #[error("XML invalid: {0}")]
    Xml(String),
    #[error("document trunchiat")]
    Truncated,
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Title,
    Link,
    Guid,
    Description,
    Content,
    PubDate,
    DcDate,
    Category,
    Creator,
    Author,
    Source,
}

fn field_for(name: &str) -> Option<Field> {
    Some(match name {
        "title" => Field::Title,
        "link" => Field::Link,
        "guid" => Field::Guid,
        "description" => Field::Description,
        "content:encoded" => Field::Content,
        "pubDate" => Field::PubDate,
        "dc:date" => Field::DcDate,
        "category" => Field::Category,
        "dc:creator" => Field::Creator,
        "author" => Field::Author,
        "source" => Field::Source,
        _ => return None,
    })
}

fn attr(tag: &BytesStart, name: &str) -> Option<String> {
    tag.attributes().flatten().find(|a| a.key.as_ref() == name).map(|a| decode_entities(&a.value))
}

#[derive(Default)]
struct Draft {
    item: RssItem,
    dc_date: String,
    creator: String,
    author: String,
    media: Option<String>,
    enclosure: Option<String>,
    category_set: bool,
}

impl Draft {
    fn finish(mut self) -> RssItem {
        let trim = |s: &mut String| *s = s.trim().to_string();
        trim(&mut self.item.title);
        trim(&mut self.item.link);
        trim(&mut self.item.guid);
        trim(&mut self.item.description);
        trim(&mut self.item.content_encoded);
        trim(&mut self.item.pub_date);
        trim(&mut self.item.category);
        if self.item.pub_date.is_empty() {
            self.item.pub_date = self.dc_date.trim().to_string();
        }
        let creator = self.creator.trim().to_string();
        self.item.author = if !creator.is_empty() {
            creator
        } else {
            let raw = self.author.trim();
            match (raw.find('('), raw.rfind(')')) {
                (Some(a), Some(b)) if b > a => raw[a + 1..b].to_string(),
                _ if raw.contains('@') => String::new(),
                _ => raw.to_string(),
            }
        };
        self.item.image_url = self.enclosure.or(self.media).map(|u| u.replace("&amp;", "&"));
        self.item
    }
}

/// Parses every `<item>` of an RSS document.
pub fn parse_rss(xml: &str) -> Result<Vec<RssItem>, RssError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = false;
    reader.config_mut().trim_text(false);
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut draft: Option<Draft> = None;
    let mut item_depth = 0usize;
    let mut field: Option<(Field, usize)> = None;
    let mut buffer = String::new();

    loop {
        let event = reader.read_event().map_err(|e| RssError::Xml(e.to_string()))?;
        match event {
            Event::Start(tag) => {
                depth += 1;
                let name = tag.name().as_ref().to_string();
                if name == "item" && draft.is_none() {
                    draft = Some(Draft::default());
                    item_depth = depth;
                } else if let Some(d) = draft.as_mut() {
                    if depth == item_depth + 1 {
                        handle_media(d, &name, &tag);
                        if name == "source" {
                            d.item.source_url = attr(&tag, "url").unwrap_or_default();
                        }
                        field = field_for(&name).map(|f| (f, depth));
                        buffer.clear();
                    }
                }
            }
            Event::Empty(tag) => {
                if let Some(d) = draft.as_mut() {
                    let name = tag.name().as_ref().to_string();
                    handle_media(d, &name, &tag);
                }
            }
            Event::End(tag) => {
                if let (Some((f, fd)), Some(d)) = (field, draft.as_mut()) {
                    if depth == fd {
                        let value = std::mem::take(&mut buffer);
                        assign(d, f, value);
                        field = None;
                    }
                }
                if tag.name().as_ref() == "item" && depth == item_depth {
                    if let Some(d) = draft.take() {
                        items.push(d.finish());
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Text(text) => {
                if field.is_some() {
                    buffer.push_str(&decode_entities(text.as_ref()));
                }
            }
            Event::GeneralRef(r) => {
                if field.is_some() {
                    let entity = format!("&{};", r.as_ref() as &str);
                    buffer.push_str(&decode_entities(&entity));
                }
            }
            Event::CData(data) => {
                if field.is_some() {
                    buffer.push_str(data.as_ref());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 || draft.is_some() {
        return Err(RssError::Truncated);
    }
    Ok(items)
}

fn handle_media(d: &mut Draft, name: &str, tag: &BytesStart) {
    match name {
        "enclosure" if d.enclosure.is_none() => {
            let kind = attr(tag, "type").unwrap_or_else(|| "image/".into()).to_lowercase();
            if kind.starts_with("image") {
                d.enclosure = attr(tag, "url");
            }
        }
        "media:content" | "media:thumbnail" if d.media.is_none() => {
            let medium = attr(tag, "medium").unwrap_or_default();
            if medium.is_empty() || medium == "image" {
                d.media = attr(tag, "url");
            }
        }
        _ => {}
    }
}

fn assign(d: &mut Draft, f: Field, value: String) {
    match f {
        Field::Title => d.item.title = value,
        Field::Link => {
            if d.item.link.is_empty() {
                d.item.link = value
            }
        }
        Field::Guid => d.item.guid = value,
        Field::Description => d.item.description = value,
        Field::Content => d.item.content_encoded = value,
        Field::PubDate => d.item.pub_date = value,
        Field::DcDate => d.dc_date = value,
        Field::Category => {
            if !d.category_set {
                d.item.category = value;
                d.category_set = true;
            }
        }
        Field::Creator => {
            if d.creator.is_empty() {
                d.creator = value
            }
        }
        Field::Author => d.author = value,
        Field::Source => d.item.source_name = value.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cdata_entities_enclosures_and_media() {
        let xml = r#"<rss xmlns:media="http://search.yahoo.com/mrss/" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel>
            <item><title><![CDATA[Rom&acirc;nia]]></title><link>https://a.ro/x-123456</link>
            <description>&lt;p&gt;Text &amp;amp; mai mult&lt;/p&gt;</description><dc:creator>Ion Pop</dc:creator>
            <enclosure url="https://img.ro/a.jpg?w=1&amp;h=2" type="image/jpeg"/></item>
            <item><title>T</title><link>https://observatornews.ro/x/abc-123456.html</link>
            <media:content url="https://img.test/a.jpg" medium="image"/><author>x@y.ro (Ana Ionescu)</author></item>
        </channel></rss>"#;
        let items = parse_rss(xml).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Rom&acirc;nia");
        assert_eq!(items[0].description, "<p>Text &amp; mai mult</p>");
        assert_eq!(items[0].author, "Ion Pop");
        assert_eq!(items[0].image_url.as_deref(), Some("https://img.ro/a.jpg?w=1&h=2"));
        assert_eq!(items[1].image_url.as_deref(), Some("https://img.test/a.jpg"));
        assert_eq!(items[1].author, "Ana Ionescu");
    }

    #[test]
    fn truncated_xml_is_an_error_not_a_crash() {
        assert!(parse_rss("<rss><channel><item><title>oops").is_err());
    }
}
