//! Real pages of stirileprotv.ro from every year 2009–2019 and two pages of its full list, saved in
//! December 2026. Markup, addresses, dates, headlines and media links are the site's own; the
//! running text is replaced by meaningless words of the same length (see `fixtures/protv-archive`).
//! `NEWSRO_PROTV_PAGES=<folder>` runs the same checks on the untouched pages.

use chrono::{FixedOffset, TimeZone};
use newsro_core::dates::to_local;
use newsro_core::extract::{extract_article, extract_page_meta};
use newsro_core::model::{ExtractionMethod, Precision};
use newsro_core::{author, protv_list, subsites, Block};
use serde_json::Value;

fn read(name: &str) -> String {
    let folder = std::env::var("NEWSRO_PROTV_PAGES").unwrap_or_else(|_| format!("{}/tests/fixtures/protv-archive", env!("CARGO_MANIFEST_DIR")));
    std::fs::read_to_string(format!("{folder}/{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn expected() -> Value {
    serde_json::from_str(&read("expected.json")).unwrap()
}

fn printed(at: i64) -> String {
    to_local(at).format("%Y-%m-%d %H:%M:%S").to_string()
}

fn path(url: &str) -> String {
    url::Url::parse(url).unwrap().path().to_string()
}

#[test]
fn every_old_page_gives_its_headline_date_text_picture_and_video() {
    let expected = expected();
    let pages = expected["pages"].as_array().unwrap();
    for year in 2009..=2019 {
        let of_year = pages.iter().filter(|p| p["file"].as_str().unwrap().contains(&format!("_{year}_"))).count();
        assert!(of_year >= 2, "{year}: {of_year} pages");
    }
    for page in pages {
        let text_of = |key: &str| page[key].as_str().unwrap_or_default();
        let (file, url) = (text_of("file"), text_of("url"));
        let html = read(file);
        let story = extract_article(&html, url, "", "");
        let facts = extract_page_meta(&html, url);

        // The day alone where the site kept nothing more: 2009 and 2010.
        let is_day = text_of("precision") == "day";
        let precision = if is_day { Precision::Day } else { Precision::Second };
        assert_eq!((story.published_at, story.published_precision), (facts.published.map(|p| p.0), facts.published.map(|p| p.1)), "{file}");
        assert_eq!(story.published_precision, Some(precision), "{file}");
        assert!(printed(story.published_at.unwrap()).starts_with(text_of("publishedBucharest")), "{file}: {}", printed(story.published_at.unwrap()));

        assert!(!story.title.is_empty() && story.title.starts_with(text_of("titlePrefix")), "{file}: {}", story.title);
        assert!(!story.title.contains("&quot;") && !story.title.contains("&#"), "{file}: {}", story.title);

        let text = story.blocks.iter().filter_map(|b| if let Block::Paragraph { text } = b { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("\n");
        assert!(text.chars().count() as u64 >= page["minTextChars"].as_u64().unwrap(), "{file}: {} characters", text.chars().count());
        assert_ne!(story.method, ExtractionMethod::FeedSummary, "{file}");
        for stray in ["Articol recomandat", "Recomandările noastre", "Generează rezumat", "canalul de social media", "protv.md", "adevarul.ro"] {
            assert!(!text.contains(stray), "{file}: {stray}");
        }

        for picture in [&story.lead_image, &facts.image] {
            assert_eq!(picture.as_deref().map(path).as_deref(), page["picturePath"].as_str(), "{file}");
        }
        match page["video"].as_str() {
            Some(address) => {
                let video = story.video.as_ref().unwrap_or_else(|| panic!("{file}: no video"));
                assert!(video.url == address || video.embed_url.as_deref() == Some(address), "{file}: {video:?}");
                assert!(facts.has_video, "{file}");
                if let Some(seconds) = page["durationSeconds"].as_u64() {
                    assert_eq!(facts.video_duration.map(u64::from), Some(seconds), "{file}");
                }
            }
            None => assert!(story.video.is_none() && !facts.has_video, "{file}: {:?}", story.video),
        }
        // Until November 2020 the site signed everything as the newsroom: no name is made up.
        assert!(story.author.as_deref().is_none_or(author::is_desk), "{file}: {:?}", story.author);
        assert_eq!(subsites::of_url(url).map(|s| s.id), page["subsite"].as_str(), "{file}");
    }
}

#[test]
fn the_full_list_of_the_site_reads_with_its_dates_pictures_and_video_marks() {
    let now = FixedOffset::east_opt(2 * 3600).unwrap().with_ymd_and_hms(2026, 12, 27, 6, 0, 0).unwrap().timestamp_millis();
    for listing in expected()["listings"].as_array().unwrap() {
        let file = listing["file"].as_str().unwrap();
        let count = |key: &str| listing[key].as_u64().unwrap() as usize;
        let page = protv_list::parse(&read(file), count("page") as u32, now).unwrap();
        assert_eq!((page.stories.len(), page.last as usize), (count("stories"), count("lastPage")), "{file}");
        assert_eq!(page.stories.iter().filter(|s| s.has_video == Some(true)).count(), count("videos"), "{file}");
        assert_eq!(page.stories.iter().filter(|s| s.has_video == Some(false)).count(), count("stories") - count("videos"), "{file}");
        // The newsroom's stand-in card is no picture.
        assert_eq!(page.stories.iter().filter(|s| s.image_url.is_some()).count(), count("pictures"), "{file}");
        let precision = if listing["precision"] == "day" { Precision::Day } else { Precision::Second };
        let dates: Vec<i64> = page.stories.iter().map(|s| s.published_at).collect();
        assert!(printed(*dates.iter().max().unwrap()).starts_with(listing["newest"].as_str().unwrap()), "{file}");
        assert!(printed(*dates.iter().min().unwrap()).starts_with(listing["oldest"].as_str().unwrap()), "{file}");
        for story in &page.stories {
            assert_eq!(story.precision, Some(precision), "{file}: {}", story.url);
            assert!(subsites::is_allowed(&story.url) && !story.title.contains("&quot;") && !story.title.is_empty(), "{file}: {}", story.url);
        }
    }
}
