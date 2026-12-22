//! OPML 1.0 / 2.0 subscription lists: how feed readers exchange their sites.

use std::collections::HashSet;

use html_escape::encode_double_quoted_attribute as esc;
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::custom::{feed_key, normalize_address, CustomSource};
use crate::text::decode_entities;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpmlFeed {
    pub title: String,
    pub feed_url: String,
}

/// Every `<outline xmlUrl>` at any depth, without repeats; None when the file is not OPML.
pub fn parse(xml: &str) -> Option<Vec<OpmlFeed>> {
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}').trim_start());
    reader.config_mut().check_end_names = false;
    let (mut is_opml, mut seen, mut out) = (false, HashSet::new(), Vec::new());
    while let Ok(event) = reader.read_event() {
        let tag = match event {
            Event::Start(t) | Event::Empty(t) => t,
            Event::Eof => break,
            _ => continue,
        };
        match tag.name().as_ref().to_lowercase().as_str() {
            "opml" => is_opml = true,
            "outline" => {
                let get = |name: &str| tag.attributes().flatten().find(|a| a.key.as_ref().eq_ignore_ascii_case(name)).map(|a| decode_entities(&a.value));
                let Some(feed_url) = get("xmlUrl").and_then(|u| normalize_address(&u)) else { continue };
                if seen.insert(feed_key(&feed_url)) {
                    out.push(OpmlFeed { title: get("title").or_else(|| get("text")).unwrap_or_default(), feed_url });
                }
            }
            _ => {}
        }
    }
    is_opml.then_some(out)
}

pub fn export(sources: &[CustomSource]) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"2.0\">\n  <head><title>NewsRO: Surse RSS</title></head>\n  <body>\n");
    for s in sources {
        xml.push_str(&format!(
            "    <outline type=\"rss\" text=\"{0}\" title=\"{0}\" xmlUrl=\"{1}\" htmlUrl=\"{2}\"/>\n",
            esc(&s.name),
            esc(&s.feed_url),
            esc(&s.site_url)
        ));
    }
    xml.push_str("  </body>\n</opml>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_folders_and_duplicates() {
        let source = CustomSource {
            id: "custom:a-ro".into(),
            name: "A & \"B\"".into(),
            feed_url: "https://a.ro/feed?x=1&y=2".into(),
            site_url: "https://a.ro/".into(),
            logo: None,
            logo_is_light: false,
            is_wordpress: false,
            is_enabled: true,
            added_at: 0,
        };
        let feeds = parse(&export(std::slice::from_ref(&source))).unwrap();
        assert_eq!(feeds, [OpmlFeed { title: source.name, feed_url: source.feed_url }]);
        let nested = r#"<opml version="1.0"><body><outline text="Știri"><outline text="X" xmlUrl="http://www.x.ro/feed/"/><outline text="X2" xmlUrl="https://x.ro/feed"/>
            <outline text="rău" xmlUrl="javascript:1"/></outline></body></opml>"#;
        assert_eq!(parse(nested).unwrap().len(), 1);
        assert!(parse("<html></html>").is_none());
    }
}
