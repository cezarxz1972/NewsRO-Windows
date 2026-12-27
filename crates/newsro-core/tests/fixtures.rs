//! Live captures of all six outlets (12 Dec 2026, 22:20–23:10 UTC), shared with the macOS app.

use std::collections::{HashMap, HashSet};

use newsro_core::extract::extract_article;
use newsro_core::model::{Category, ExtractionMethod, Source, VideoKind};
use newsro_core::parse::{articles_from_items, homepage_articles, homepage_images, article_spans, ordered_slugs};
use newsro_core::ranking::{rank, RankingConfig};
use newsro_core::rss::parse_rss;
use newsro_core::text::{fold, slug};
use newsro_core::video::observator;
use newsro_core::{Article, Block};

/// 2026-12-12T23:10:00Z
const CAPTURE: i64 = 1_797_117_000_000;

fn fixture(name: &str) -> String {
    let bytes = std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn articles(source: Source) -> Vec<Article> {
    let file = match source {
        Source::Digi24 => "feed_digi.xml",
        Source::Protv => "feed_protv.xml",
        Source::Observator => "feed_obs.xml",
        Source::Kanald => "feed_kanald.xml",
        Source::Hotnews => "feed_hotnews.xml",
        Source::Custom(_) | Source::Web(_) => unreachable!(),
        Source::Agerpres => return homepage_articles(&fixture("home_agerpres.html"), source, CAPTURE),
    };
    articles_from_items(&parse_rss(&fixture(file)).unwrap(), source, CAPTURE)
}

fn home(source: Source) -> String {
    fixture(match source {
        Source::Digi24 => "home_digi.html",
        Source::Protv => "home_protv.html",
        Source::Observator => "home_obs.html",
        Source::Agerpres => "home_agerpres.html",
        Source::Kanald => "home_kanald.html",
        Source::Hotnews => "home_hotnews.html",
        Source::Custom(_) | Source::Web(_) => unreachable!(),
    })
}

fn homepage_slugs() -> HashMap<Source, Vec<String>> {
    Source::ALL.iter().map(|&s| (s, ordered_slugs(&home(s), s, 40))).collect()
}

fn paragraphs(blocks: &[Block]) -> String {
    blocks.iter().filter_map(|b| if let Block::Paragraph { text } = b { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("\n")
}

#[test]
fn digi24_protv_observator_feeds_parse_with_titles_dates_and_images() {
    for source in [Source::Digi24, Source::Protv, Source::Observator] {
        let list = articles(source);
        assert!(list.len() >= 40, "{source:?}: {}", list.len());
        for a in &list {
            assert!(!a.title.is_empty() && a.source == source);
            assert!(url::Url::parse(&a.url).unwrap().host_str().is_some());
            assert!(a.image_url.is_some(), "{source:?} {} has an <enclosure>", a.url);
        }
        let dates: HashSet<i64> = list.iter().map(|a| a.published_at).collect();
        assert!(dates.len() > list.len() / 2, "{source:?} dates parsed");
    }
}

#[test]
fn kanald_and_hotnews_feeds_parse() {
    for source in [Source::Kanald, Source::Hotnews] {
        let list = articles(source);
        assert!(list.len() >= 18, "{source:?}");
        assert!(list.iter().all(|a| !a.title.is_empty() && a.source == source));
        assert!(list.iter().map(|a| a.published_at).collect::<HashSet<_>>().len() > list.len() / 2);
    }
    assert!(articles(Source::Kanald).iter().all(|a| a.image_url.is_some()));
    assert!(articles(Source::Hotnews).iter().all(|a| a.image_url.is_none()), "HotNews RSS has no images (filled from the homepage)");
}

#[test]
fn entities_inside_cdata_are_decoded_and_image_queries_kept() {
    let obs = articles(Source::Observator);
    assert!(!obs.iter().any(|a| a.summary.contains("&acirc;") || a.summary.contains("&icirc;")));
    assert!(obs.iter().any(|a| a.summary.contains('â') || a.summary.contains('î')));
    let protv = articles(Source::Protv);
    let image = protv[0].image_url.as_deref().unwrap();
    assert!(image.contains("w=") && !image.contains("&amp;"));
}

#[test]
fn categories_and_noise_from_real_feeds() {
    let digi = articles(Source::Digi24);
    assert!(digi.iter().any(|a| a.category == Category::Politica));
    assert!(digi.iter().any(|a| a.category == Category::Extern));
    let protv = articles(Source::Protv);
    assert!(protv.iter().filter(|a| a.title.starts_with("(P)")).all(|a| a.is_noise));
    assert!(protv.iter().filter(|a| a.title.to_lowercase().starts_with("horoscop")).all(|a| a.is_noise));
    assert!(protv.iter().any(|a| !a.is_noise));
}

#[test]
fn agerpres_articles_come_from_its_homepage() {
    let list = articles(Source::Agerpres);
    assert!(list.len() >= 25, "{}", list.len());
    assert!(list.iter().all(|a| a.title.chars().count() >= 15 && Source::of_url(&a.url) == Some(Source::Agerpres)));
    assert!(list.iter().filter(|a| a.image_url.is_some()).count() >= list.len() * 3 / 4);
    assert!(list.iter().filter(|a| !a.summary.is_empty()).count() >= list.len() / 3);
    // "12-12-2026 23:08" stamps are Romania local time (UTC+2).
    let volei = list.iter().find(|a| slug(&a.url).contains("volei-feminin-cs-dinamo")).expect("volei");
    assert_eq!(volei.published_at, 1_797_109_680_000);
    assert!(volei.title.starts_with("Volei feminin: CS Dinamo București"));
    assert_eq!(volei.image_url.as_deref(), Some("https://agerpres.ro/data/202612/20261212231538_864032.jpg"));
    assert_eq!(volei.category, Category::Sport);
}

#[test]
fn hotnews_thumbnails_come_from_its_homepage() {
    let html = home(Source::Hotnews);
    let images = homepage_images(&html, Source::Hotnews, &article_spans(&html, Source::Hotnews));
    let list = articles(Source::Hotnews);
    let covered = list.iter().filter(|a| images.contains_key(&slug(&a.url))).count();
    assert!(covered >= 12, "{covered} of {}", list.len());
    assert!(images.values().all(|u| !u.contains("logo") && !u.contains("w=96")));
}

#[test]
fn homepage_leads_are_found_for_every_outlet() {
    let slugs = homepage_slugs();
    for source in [Source::Agerpres, Source::Kanald, Source::Hotnews] {
        let s = &slugs[&source];
        assert!(s.len() >= 15, "{source:?}");
        let feed: HashSet<String> = articles(source).iter().map(|a| slug(&a.url)).collect();
        assert!(s.iter().take(20).filter(|x| feed.contains(*x)).count() >= 6, "{source:?}");
    }
    for source in Source::ALL {
        assert!(!slugs[&source].is_empty(), "{source:?}");
    }
}

#[test]
fn article_urls_map_back_to_their_outlet() {
    for (url, expected) in [
        ("https://agerpres.ro/sport/2026/12/12/x--1621850", Source::Agerpres),
        ("https://www.agerpres.ro/politica/2026/12/12/x--1", Source::Agerpres),
        ("https://www.kanald.ro/anca-aparitie-20552452", Source::Kanald),
        ("https://hotnews.ro/consilier-2430487", Source::Hotnews),
        ("https://www.digi24.ro/stiri/a-1", Source::Digi24),
        ("https://stirileprotv.ro/divers/a.html", Source::Protv),
        ("https://observatornews.ro/extern/a-1.html", Source::Observator),
    ] {
        assert_eq!(Source::of_url(url), Some(expected), "{url}");
    }
    assert_eq!(Source::of_url("https://nothotnews.ro.example.com/a"), None);
}

#[test]
fn six_outlets_cluster_and_the_serbia_explosion_leads() {
    let all: Vec<Article> = Source::ALL.iter().flat_map(|&s| articles(s)).collect();
    let ranked = rank(&all, &homepage_slugs(), CAPTURE, &RankingConfig::default());
    let new_sources: HashSet<Source> = [Source::Agerpres, Source::Kanald, Source::Hotnews].into();
    let mixed = ranked.iter().take(10).filter(|s| s.source_count >= 2 && s.sources().iter().any(|x| new_sources.contains(x))).count();
    assert!(mixed >= 3, "{mixed}");
    let lead = &ranked[0];
    assert!(fold(&lead.lead.title).contains("serbia"), "{}", lead.lead.title);
    assert_eq!(lead.source_count, 6);
}

const DIGI: &str = "https://www.digi24.ro/stiri/actualitate/politica/ministra-mediului-nicusor-dan-a-sunat-o-pe-giorgia-meloni-azi-noapte-l-am-vazut-ca-omul-de-stat-care-se-lupta-pentru-romani-4077061";
const PROTV: &str = "https://stirileprotv.ro/stiri/vremea/un-nou-episod-de-iarna-grea-in-romania-cod-galben-de-viscol-si-temperaturi-de-pana-la-13-grade.html";
const OBS: &str = "https://observatornews.ro/extern/momentul-exploziilor-devastatoare-din-serbia-marturii-din-infern-nea-aruncat-ca-pe-niste-papusi-de-carpa-675385.html";
const AGERPRES: &str = "https://agerpres.ro/sport-extern/2026/12/12/video-handbal-feminin-norvegia-a-invins-clar-danemarca-la-euro-2026--1621851";
const KANALD: &str = "https://www.kanald.ro/anca-aparitie-de-senzatie-in-rochie-de-mireasa-chiar-in-fata-lui-valentin-daniela-in-lacrimi-doare-in-momentul-acesta-20552452";
const HOTNEWS: &str = "https://hotnews.ro/consilier-al-departamentului-de-stat-al-sua-arestat-pentru-furt-de-informatii-guvernamentale-pe-care-le-a-introdus-inclusiv-in-grok-chatbotul-lui-elon-musk-2430487";

#[test]
fn clean_reader_text_for_all_six_outlets() {
    for (file, url, phrase) in [
        ("article_digi.html", DIGI, "Intotero"),
        ("article_protv.html", PROTV, "cod galben"),
        ("article_obs.html", OBS, "explozii"),
        ("article_agerpres.html", AGERPRES, "Henny Reistad"),
        ("article_kanald.html", KANALD, "Casa Iubirii"),
        ("article_hotnews.html", HOTNEWS, "Rittenhouse"),
    ] {
        let a = extract_article(&fixture(file), url, "", "");
        assert_ne!(a.method, ExtractionMethod::FeedSummary, "{file}");
        assert!(!a.title.is_empty() && a.lead_image.is_some(), "{file}");
        assert!(a.word_count() >= 80, "{file}: {}", a.word_count());
        let text = paragraphs(&a.blocks);
        assert!(text.to_lowercase().contains(&phrase.to_lowercase()), "{file} lacks {phrase}");
        for junk in ["googletag", "cX.callQueue", "AdSense", "document.createElement", "{\"", "Foto: (c)"] {
            assert!(!text.contains(junk), "{file} contains {junk}");
        }
        assert!(!text.to_lowercase().contains("cookie"), "{file} cookie text");
    }
}

#[test]
fn reader_metadata_dates_and_authors() {
    let protv = extract_article(&fixture("article_protv.html"), PROTV, "", "");
    assert!(protv.published_at.is_some());
    assert!(protv.author.as_deref().is_some_and(|a| !a.is_empty()));
    assert!(!protv.title.ends_with("Știrile ProTV"));
    let obs = extract_article(&fixture("article_obs.html"), OBS, "", "");
    assert_eq!(obs.author.as_deref(), Some("Iulia Pop"));
    assert!(matches!(obs.blocks.first(), Some(Block::Paragraph { text }) if text.starts_with("Catastrofă")), "Observator lead paragraph");
    assert!(obs.published_at.is_some());
    assert_eq!(newsro_core::extract::extract_author(&fixture("article_obs.html"), OBS).as_deref(), Some("Iulia Pop"));
    // Agerpres signs only in the credit line at the end of the text.
    for (file, name) in [("article_agerpres.html", "Mihai Țenea"), ("article_agerpres_br.html", "Irinela Vișan")] {
        assert_eq!(newsro_core::extract::extract_author(&fixture(file), "https://agerpres.ro/sport/2026/12/12/x--1621850").as_deref(), Some(name), "{file}");
    }
}

#[test]
fn readability_fallback_and_garbage() {
    let p = "Acesta este un paragraf lung de test care descrie un eveniment important petrecut astăzi în oraș, cu multe detalii utile pentru cititor.";
    let q = "Al doilea vorbește despre altceva: drumarii au închis două benzi ale autostrăzii, iar șoferii așteaptă de câteva ore într-o coloană de zece kilometri.";
    let r = "Ultimul spune ce urmează: ministrul transporturilor vine mâine dimineață la fața locului, iar circulația se reia cel mai devreme miercuri seara.";
    let html = format!(
        "<html><head><title>T</title><meta property=\"og:title\" content=\"Titlu generic\"></head><body><div class=\"menu\"><p>Acasă</p></div>\
         <div class=\"banner-top\"><p>Reclamă mare aici</p></div><div class=\"story\"><p>{p}</p><p>{q}</p><p>{r}</p></div><script>var ad = 1;</script></body></html>"
    );
    let a = extract_article(&html, "https://example.ro/a", "", "");
    assert_eq!(a.title, "Titlu generic");
    assert_eq!(a.blocks.len(), 3);
    let g = extract_article("<<<>>>", "https://example.ro/a", "Titlu", "Rezumat din RSS");
    assert_eq!(g.method, ExtractionMethod::FeedSummary);
    assert_eq!(g.blocks, vec![Block::Paragraph { text: "Rezumat din RSS".into() }]);
    assert_eq!(g.title, "Titlu");
}

#[test]
fn protv_video_mp4_with_embed_fallback() {
    let url = "https://stirileprotv.ro/divers/mos-craciun-a-ajuns-deja-in-piata-constitutiei-copiii-au-stat-la-coada-sa-i-transmita-dorintele.html";
    let a = extract_article(&fixture("article_protv_video.html"), url, "", "");
    let v = a.video.clone().expect("video");
    assert_eq!(v.kind, VideoKind::Stream);
    assert_eq!(v.url, "https://mn1.protv.ro/stirileprotvvideo/2026/12/12/172612/19_mos_craciun.mp4");
    let embed = v.embed_url.expect("embed");
    assert!(embed.contains("/video/play/") && embed.ends_with("/EMBED/"));
    assert!(a.word_count() >= 40);
    let weather = extract_article(&fixture("article_protv.html"), PROTV, "", "").video.expect("weather video");
    assert!(weather.url.ends_with("19_vreme_rea.mp4") && weather.poster_url.is_some());
}

#[test]
fn digi24_escaped_json_ld_video_is_a_playable_mp4() {
    let a = extract_article(&fixture("article_digi_video.html"), "https://www.digi24.ro/video/ducu-bertzi-a-murit-anuntul-facut-de-familia-artistului-4076645", "", "");
    let v = a.video.expect("video");
    assert_eq!(v.kind, VideoKind::Stream);
    let u = url::Url::parse(&v.url).unwrap();
    assert_eq!(u.host_str(), Some("v1.iw.ro"));
    assert!(u.path().ends_with(".mp4") && !v.url.contains('\\'));
}

#[test]
fn kanald_agerpres_observator_and_no_video_pages() {
    let k = extract_article(&fixture("article_kanald.html"), KANALD, "", "").video.expect("kanald");
    assert_eq!(k.kind, VideoKind::Stream);
    assert!(k.url.contains("cdn.knd.ro") && k.embed_url.unwrap().contains("video-embed"));
    let ag = extract_article(&fixture("article_agerpres.html"), AGERPRES, "", "").video.expect("agerpres");
    assert_eq!(ag.kind, VideoKind::Embed);
    assert!(ag.url.contains("facebook.com") && ag.url.contains("/plugins/video"));
    let obs = extract_article(&fixture("article_obs.html"), OBS, "", "").video.expect("observator");
    assert_eq!(obs.kind, VideoKind::Embed);
    assert!(obs.url.contains("observatornews.ro/guid.php"));
    assert_eq!(observator::guid(&obs.url).as_deref(), Some("Mk5IrJdtzgk"));
    assert!(extract_article(&fixture("article_digi.html"), DIGI, "", "").video.is_none());
    assert!(extract_article(&fixture("article_hotnews.html"), HOTNEWS, "", "").video.is_none());
    let bare = r#"<div id="videoHolder" class="ivmWrapper" data-guid="Mk5IrJdtzgk" data-autoplay="0"></div>"#;
    let slot = extract_article(bare, OBS, "", "").video.expect("slot");
    assert_eq!(slot.url, "https://observatornews.ro/guid.php?guid=Mk5IrJdtzgk&width=660&height=369");
}

// ---------- Date edition (Ediție pe dată) ----------

#[test]
fn date_edition_ranks_with_the_historical_reference_time() {
    use newsro_core::dates::CalendarDay;
    // The captured feeds are from 12 Dec 2026. As a "past edition" the reference time is the end
    // of that day, so recency does not decay to zero (it would against a much later `now`).
    let day = CalendarDay::containing(CAPTURE);
    let all: Vec<Article> = Source::ALL.iter().flat_map(|&s| articles(s)).collect();
    let slugs = homepage_slugs();
    let config = RankingConfig::default();
    let stories = rank(&all, &slugs, day.end(), &config);
    assert!(!stories.is_empty());
    let top = stories.iter().take(10).filter(|s| s.score > 0.0).count();
    assert!(top >= 5, "historical reference time must keep scores non-zero");
    // Against `now` a year later every story has decayed: the reference time is what matters.
    let stale = rank(&all, &slugs, day.end() + 365 * 86_400_000, &config);
    assert!(stories[0].breakdown.recency > stale[0].breakdown.recency);
}

#[test]
fn iso_and_romanian_date_queries_are_detected() {
    use newsro_core::dates::parse_date_query;
    let now = CAPTURE;
    let a = parse_date_query("2023-02-15", now).expect("iso");
    let b = parse_date_query("15 februarie 2023", now).expect("long form");
    assert_eq!(a.day, b.day);
    assert_eq!(a.day.iso(), "2023-02-15");
    let c = parse_date_query("15 februarie 2023 ucraina", now).unwrap();
    assert_eq!(c.keywords.trim(), "ucraina");
}

#[test]
fn every_provider_yields_dated_articles_with_precision() {
    for source in Source::ALL {
        let list = articles(source);
        assert!(!list.is_empty(), "{source:?} produced no articles");
        assert!(list.iter().all(|a| a.source == source));
        assert!(list.iter().any(|a| a.has_verified_date() || a.precision.is_some()), "{source:?}");
    }
}

/// Agerpres (22 Dec 2026) puts the whole article in one `<p>`, paragraphs separated by a double `<br>`.
#[test]
fn agerpres_single_paragraph_articles_are_split_and_open_in_full() {
    let a = extract_article(&fixture("article_agerpres_br.html"), "https://agerpres.ro/administratie/2026/12/22/ciucu-in-bucuresti-nu-cresc-taxele--1624737", "", "Rezumat");
    assert_ne!(a.method, ExtractionMethod::FeedSummary);
    let n = a.blocks.iter().filter(|b| matches!(b, Block::Paragraph { .. })).count();
    assert!(n >= 4 && a.word_count() > 100, "{n} paragraphs, {} words", a.word_count());
}

#[test]
fn a_story_of_two_sentences_is_shown_whole_when_it_says_more_than_the_summary() {
    let url = "https://hotnews.ro/video-protest-la-manchester-438364";
    let page = |body: &str| format!(r#"<html><head><meta property="og:title" content="Protest la Manchester"></head><body><article><div class="article-single-content"><div class="entry-content">{body}</div></div></article></body></html>"#);
    let story = page("<p>Aproximativ 300 de români au protestat duminică la Manchester.</p><p>Ei au scandat împotriva guvernului şi au cântat imnul României în centrul oraşului.</p>");
    let read = extract_article(&story, url, "", "Aproximativ 300 de români au protestat duminică la Manchester.");
    assert_eq!(read.blocks.len(), 2, "{:?}", read.blocks);
    assert_eq!(read.method, ExtractionMethod::SourceRules);
    // A note in place of the text says less than the summary.
    let note = extract_article(&page("<p>Articolul nu mai este disponibil.</p>"), url, "", "Rezumatul din flux.");
    assert_eq!(note.method, ExtractionMethod::FeedSummary);
}

#[test]
fn the_credit_under_observator_s_lead_picture_is_not_text() {
    let paragraph = "<p>Conducerea partidului a votat reconfirmarea deciziilor privind coaliţia, după o şedinţă de aproape patru ore la sediul central din capitală.</p>";
    let page = format!(r#"<article class="cnt"><div class="media-top"><img src="https://img.observatornews.ro/0/2026/6/15/1/a.webp"><span class="image-name">Stenograme din ședința PNL Profimedia</span></div>{paragraph}{}</article>"#, "<p>Votul a fost secret, iar rezultatul a fost anunţat seara târziu de purtătorul de cuvânt, care a răspuns apoi întrebărilor jurnaliştilor.</p><p>Următoarea şedinţă are loc săptămâna viitoare, au precizat surse din partid, care au cerut să nu fie numite în presă.</p>");
    let read = extract_article(&page, "https://observatornews.ro/politic/stenograme-din-sedinta-pnl-657577.html", "", "");
    assert!(read.blocks.len() >= 3);
    assert!(!format!("{:?}", read.blocks).contains("Profimedia"), "{:?}", read.blocks);
}
