//! Ad-free Reader View extraction: per-outlet rules, JSON-LD, a readability fallback, video
//! detection and multi-layer author extraction.

use std::sync::LazyLock;

use ego_tree::NodeId;
use scraper::{ElementRef, Html, Node, Selector};
use regex::Regex;
use serde_json::Value;

use crate::author::{best_author, is_desk, is_initials};
use crate::dates::parse_romanian_date;
use crate::model::{ArticleVideo, Block, ExtractedArticle, ExtractionMethod, Source, VideoKind};
use crate::text::{collapse_whitespace, decode_entities, plain_text};
use crate::video::{is_stream, is_video_embed, normalize_video_url, observator};

struct Rules {
    lead: &'static [&'static str],
    body: &'static [&'static str],
    author: &'static [&'static str],
    remove: &'static [&'static str],
}

fn rules(source: Option<Source>) -> Rules {
    match source {
        Some(Source::Digi24) => Rules {
            lead: &[".article-intro", ".data-app-meta-article > p:first-of-type"],
            body: &[".entry.data-app-meta-article", "article .entry", ".article-content"],
            author: &[".author-meta a", ".article-author", "[rel=author]"],
            remove: &[".article-related", ".related-news", ".entry-video", ".video-player", ".gallery-slider"],
        },
        Some(Source::Protv) => Rules {
            lead: &[".article-content__lead"],
            body: &[".article-content__text", ".article-text"],
            author: &[".article-author", "a[href*=\"/autor/\"]"],
            remove: &[".ai-summary", ".article-summary", ".brands-section", ".suggested-articles", ".main-videoplayer-container"],
        },
        Some(Source::Observator) => Rules {
            lead: &[".header-cnt > p", "article.cnt > p"],
            body: &["article.cnt", ".center-cnt"],
            author: &[".article-autor a", ".headline-link"],
            remove: &[
                ".lista-linkuri-in-article", ".linkuri-in-article", ".small-news", ".share-nav", ".space-all", ".header-cnt", ".headline-author",
                "[class*=autor-item]", "[class*=autor-info]",
            ],
        },
        Some(Source::Agerpres) => Rules {
            lead: &[],
            body: &[".mx-auto.pt-3", "article .mx-auto"],
            author: &[".article-author", "[rel=author]"],
            remove: &[".form-check-reverse", ".news-description"],
        },
        Some(Source::Kanald) => Rules {
            lead: &[".lead-title"],
            body: &[".article-body.entry-content", ".article-body"],
            author: &[".author-name", ".article-author", "[rel=author]"],
            remove: &[".video-wrapper", ".next-slide", ".prev-slide", ".card-body"],
        },
        Some(Source::Hotnews) => Rules {
            lead: &[],
            body: &[".article-single-content", ".entry-content"],
            author: &[".author-name", "a[href*=\"/author/\"]", "[rel=author]"],
            remove: &[".hn-related", ".wp-block-embed", "[class*=hn2-as]"],
        },
        // User-added sites: the containers most news themes (WordPress first) use for the text.
        Some(Source::Custom(_) | Source::Web(_)) | None => Rules {
            lead: &[],
            body: &[
                "[itemprop=articleBody]", ".entry-content", ".post-content", ".article-content", ".article-body", ".article__body", ".single-content",
                ".td-post-content", "article", "main",
            ],
            author: &["[rel=author]", ".author"],
            remove: &[".wp-block-embed", ".jp-relatedposts", ".post-tags", ".entry-meta", ".post-navigation", ".author-box"],
        },
    }
}

/// Ads, trackers, cookie banners, newsletter boxes, social widgets and clickbait blocks.
const GLOBAL_REMOVE: &[&str] = &[
    "script", "style", "noscript", "iframe", "form", "button", "svg", "ins", "nav", "footer", "aside", "video", "audio", "object", "embed",
    "[class*=banner]", "[id*=banner]", "[class^=ad-]", "[id^=ad-]", "[id^=div-gpt]", "[class*=adsense]", "[class*=AdSense]",
    "[class*=advert]", "[class*=dfp]", "[data-ad-slot]", "[class*=outstream]", "[class*=newsletter]", "[class*=cookie]",
    "[class*=consent]", "[class*=gdpr]", "[class*=share]", "[class*=social]", "[class*=related]", "[class*=recomand]",
    "[class*=popular]", "[class*=comments]", "[class*=widget]", "[class*=sponsor]", "[class*=promo]", "[class*=taboola]",
    "[id*=taboola]", "[class*=outbrain]", "[class*=paywall]", "[class*=subscribe]", "[class*=follow]", "[class*=breadcrumb]",
    "[class*=tags]", "[class*=recommended]", "[class*=most-read]", "[class*=read-also]",
];

const SECTION_BREAKS: &[&str] = &[
    "video recomandate", "recomandari", "recomandate", "citeste si", "citeste mai mult", "articole similare", "te ar putea interesa",
    "mai multe stiri", "cele mai citite", "stiri similare", "vezi si",
];

const BOILERPLATE: &[&str] = &[
    "citeste si", "citeste mai mult", "urmareste", "abonea", "descarca aplicatia", "aboneaza", "editor", "sursa foto", "foto shutterstock",
    "google news", "whatsapp", "te ar putea interesa", "vezi si", "click aici", "loading", "publicitate", "foto ", "video ",
];

const TITLE_SUFFIXES: &[&str] = &[
    " - Știrile ProTV", " | Digi24", " - Digi24", " | Observator", " - Observator", " - HotNews.ro", " | HotNews.ro", " - AGERPRES", " | Kanal D",
    " - Kanal D",
];

fn sel(s: &str) -> Option<Selector> {
    Selector::parse(s).ok()
}

static LD_SEL: LazyLock<Selector> = LazyLock::new(|| Selector::parse(r#"script[type="application/ld+json"]"#).unwrap());

fn element_text(e: ElementRef) -> String {
    collapse_whitespace(&e.text().collect::<String>())
}

fn first_text(doc: &Html, selectors: &[&str]) -> Option<String> {
    selectors.iter().filter_map(|s| sel(s)).find_map(|s| doc.select(&s).next().map(element_text).filter(|t| !t.is_empty()))
}

fn json_ld(doc: &Html) -> Vec<Value> {
    doc.select(&LD_SEL)
        .filter_map(|e| {
            let raw: String = e.text().collect();
            serde_json::from_str(raw.trim())
                .ok()
                .or_else(|| serde_json::from_str(&raw.replace(['\n', '\r', '\t'], " ")).ok())
        })
        .collect()
}

fn type_contains(v: &Value, needle: &str) -> bool {
    match v.get("@type") {
        Some(Value::String(s)) => s.contains(needle),
        Some(Value::Array(a)) => a.iter().any(|t| t.as_str().is_some_and(|s| s.contains(needle))),
        _ => false,
    }
}

fn video_objects(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| video_objects(i, out)),
        Value::Object(o) => {
            if type_contains(v, "VideoObject") {
                out.push(v.clone());
            }
            for key in ["@graph", "video", "associatedMedia", "mainEntity"] {
                if let Some(n) = o.get(key) {
                    video_objects(n, out);
                }
            }
        }
        _ => {}
    }
}

fn url_from(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(url_from),
        Value::Object(o) => o.get("url").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

fn name_from(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => {
            let names: Vec<String> = a.iter().filter_map(name_from).collect();
            (!names.is_empty()).then(|| names.join(", "))
        }
        Value::Object(o) => o.get("name").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// Main video of an article page. Must run before junk removal strips iframes and `<video>`.
pub fn detect_video(doc: &Html, base: &str, ld: &[Value]) -> Option<ArticleVideo> {
    // Digi24: the player's own transcoded rendition first; JSON-LD points at the untranscoded
    // original that stalls after about a second.
    if crate::video::digi24::is_digi24(base) {
        if let Some(cfg) = crate::video::digi24::player_config(doc, base) {
            let title = ld.iter().find_map(|v| v.get("name").and_then(Value::as_str)).map(decode_entities);
            return Some(ArticleVideo { kind: VideoKind::Stream, url: cfg.streams[0].clone(), embed_url: cfg.embed_url, poster_url: cfg.poster_url, title });
        }
    }
    let mut objects = Vec::new();
    ld.iter().for_each(|v| video_objects(v, &mut objects));
    for o in &objects {
        let content = o.get("contentUrl").and_then(Value::as_str).and_then(|u| normalize_video_url(u, Some(base)));
        let embed = o.get("embedUrl").and_then(Value::as_str).and_then(|u| normalize_video_url(u, Some(base)));
        let poster = o.get("thumbnailUrl").and_then(url_from).and_then(|u| normalize_video_url(&u, Some(base)));
        let title = o.get("name").and_then(Value::as_str).map(decode_entities);
        if let Some(content) = content.filter(|c| is_stream(c)) {
            return Some(ArticleVideo { kind: VideoKind::Stream, url: content, embed_url: embed, poster_url: poster, title });
        }
        if let Some(embed) = embed {
            return Some(ArticleVideo { kind: VideoKind::Embed, url: embed, embed_url: None, poster_url: poster, title });
        }
    }
    let video_sel = sel("video[src], video source[src]")?;
    for e in doc.select(&video_sel) {
        let Some(link) = e.value().attr("src").and_then(|s| normalize_video_url(s, Some(base))).filter(|l| is_stream(l)) else { continue };
        let tag = if e.value().name() == "video" { Some(e) } else { e.parent().and_then(ElementRef::wrap) };
        let poster = tag.and_then(|t| t.value().attr("poster")).and_then(|p| normalize_video_url(p, Some(base)));
        return Some(ArticleVideo { kind: VideoKind::Stream, url: link, embed_url: None, poster_url: poster, title: None });
    }
    let iframe_sel = sel("iframe")?;
    for e in doc.select(&iframe_sel) {
        let src = e.value().attr("src").filter(|s| !s.is_empty()).or_else(|| e.value().attr("data-src")).unwrap_or("");
        if let Some(link) = normalize_video_url(src, Some(base)).filter(|l| is_video_embed(l)) {
            return Some(ArticleVideo { kind: VideoKind::Embed, url: link, embed_url: None, poster_url: None, title: None });
        }
    }
    let wrapper = sel(".ivmWrapper[data-guid]")?;
    // Observator shows "Videoclipul zilei" on every page in the same markup: never the story's video.
    let of_the_day = |e: &ElementRef| {
        e.value().attr("id") == Some("videoofday-vid")
            || std::iter::once(*e).chain(e.ancestors().filter_map(ElementRef::wrap)).any(|n| n.value().classes().any(|c| c == "videoofday"))
    };
    let guid = doc.select(&wrapper).find(|e| !of_the_day(e))?.value().attr("data-guid")?;
    observator::embed_page_url(guid).map(|url| ArticleVideo { kind: VideoKind::Embed, url, embed_url: None, poster_url: None, title: None })
}

/// ISO 8601 duration ("PT1M48S", "PT1H02M") or plain seconds, in seconds; None for zero.
pub fn duration_seconds(text: &str) -> Option<u32> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^P(?:(\d+)D)?T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)(?:\.\d+)?S)?$").unwrap());
    let value = text.trim();
    let total = match value.parse::<f64>() {
        Ok(plain) => plain.clamp(0.0, 1e6) as u32,
        Err(_) => {
            let m = ISO.captures(value)?;
            let part = |i: usize| m.get(i).and_then(|p| p.as_str().parse::<u32>().ok()).unwrap_or(0).min(100_000);
            part(1).saturating_mul(86_400).saturating_add(part(2).saturating_mul(3600)).saturating_add(part(3) * 60).saturating_add(part(4))
        }
    };
    (total > 0).then_some(total)
}

/// Length of the page's own video, when its structured data states it.
fn video_seconds(ld: &[Value]) -> Option<u32> {
    let mut objects = Vec::new();
    ld.iter().for_each(|v| video_objects(v, &mut objects));
    objects.iter().find_map(|o| match o.get("duration")? {
        Value::String(text) => duration_seconds(text),
        Value::Number(n) => duration_seconds(&n.to_string()),
        _ => None,
    })
}

#[derive(Default)]
struct Structured {
    headline: Option<String>,
    body: Option<String>,
    date: Option<String>,
    modified: Option<String>,
    author: Option<String>,
    image: Option<String>,
}

fn find_article(v: &Value) -> Option<&Value> {
    match v {
        Value::Array(a) => a.iter().find_map(find_article),
        Value::Object(o) => {
            if let Some(found) = o.get("@graph").and_then(find_article) {
                return Some(found);
            }
            (type_contains(v, "Article") || type_contains(v, "LiveBlogPosting")).then_some(v)
        }
        _ => None,
    }
}

fn structured(ld: &[Value]) -> Structured {
    let mut s = Structured::default();
    for root in ld {
        let Some(a) = find_article(root) else { continue };
        let str_of = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
        s.headline = s.headline.or_else(|| str_of("headline"));
        s.body = s.body.or_else(|| str_of("articleBody"));
        s.date = s.date.or_else(|| str_of("datePublished"));
        s.modified = s.modified.or_else(|| str_of("dateModified"));
        s.author = s.author.or_else(|| a.get("author").and_then(name_from));
        s.image = s.image.or_else(|| a.get("image").and_then(url_from));
        if s.body.is_some() {
            break;
        }
    }
    s
}

fn meta(doc: &Html, name: &str) -> Option<String> {
    let s = sel(&format!(r#"meta[property="{name}"], meta[name="{name}"]"#))?;
    doc.select(&s).next()?.value().attr("content").map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
}

fn resolve(raw: &str, base: &str) -> Option<String> {
    url::Url::parse(base).ok()?.join(raw.trim()).ok().map(|u| u.to_string())
}

fn image_block(img: ElementRef, caption: Option<String>, base: &str) -> Option<Block> {
    let url = resolve(&crate::picture::of_element(img)?, base)?;
    let size = |name: &str| img.value().attr(name).and_then(|w| w.trim().parse::<u32>().ok());
    let attrs: Vec<&str> = ["class", "id", "alt"].iter().filter_map(|a| img.value().attr(a)).collect();
    if !crate::cleanup::is_editorial_image(&url, size("width"), size("height"), &attrs) {
        return None;
    }
    Some(Block::Image { url, caption: caption.filter(|c| !c.is_empty()) })
}

/// The first photo inside the story itself, for pages that name none (or only the site's card).
fn first_story_image(doc: &Html, source: Option<Source>, base: &str) -> Option<String> {
    static IMG: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img").unwrap());
    let body = rules(source).body.iter().filter_map(|s| sel(s)).find_map(|s| doc.select(&s).next())?;
    body.select(&IMG).take(12).find_map(|img| match image_block(img, None, base)? {
        Block::Image { url, .. } => Some(url),
        _ => None,
    })
}

fn is_boilerplate(text: &str) -> bool {
    let n = crate::text::fold(text);
    n.chars().count() < 140 && BOILERPLATE.iter().any(|p| n.starts_with(p) || n == p.trim())
}

/// Text of a `<p>`, split where the outlet separates paragraphs with a double `<br>` (Agerpres
/// puts the whole article in one `<p>`).
fn paragraph_texts(p: ElementRef) -> Vec<String> {
    const BREAK: char = '\u{1}';
    let mut raw = String::new();
    for node in p.descendants() {
        match node.value() {
            Node::Text(t) => raw.push_str(t),
            Node::Element(e) if e.name() == "br" => raw.push(BREAK),
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut lines = raw.split(BREAK).peekable();
    while let Some(line) = lines.next() {
        current.push(' ');
        current.push_str(line);
        // An empty line between two breaks ends the paragraph.
        if lines.peek().is_none_or(|next| next.trim().is_empty()) {
            let text = collapse_whitespace(&current);
            if !text.is_empty() {
                out.push(text);
            }
            current.clear();
        }
    }
    out
}

fn walk(el: ElementRef, base: &str, out: &mut Vec<Block>) {
    static IMG: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img").unwrap());
    static FIGCAPTION: LazyLock<Selector> = LazyLock::new(|| Selector::parse("figcaption").unwrap());
    for child in el.children().filter_map(ElementRef::wrap) {
        let push = |out: &mut Vec<Block>, make: fn(String) -> Block, t: String| {
            if t.chars().count() > 1 && !is_boilerplate(&t) {
                out.push(make(t));
            }
        };
        match child.value().name() {
            "p" => {
                for img in child.select(&IMG) {
                    if let Some(b) = image_block(img, None, base) {
                        out.push(b);
                    }
                }
                for text in paragraph_texts(child) {
                    push(out, |text| Block::Paragraph { text }, text);
                }
            }
            "h2" | "h3" | "h4" => push(out, |text| Block::Heading { text }, element_text(child)),
            "blockquote" => {
                let q = element_text(child);
                let l = q.to_lowercase();
                if !l.contains("pic.twitter.com") && !l.contains("instagram") {
                    push(out, |text| Block::Quote { text }, q);
                }
            }
            "ul" | "ol" => {
                for li in child.children().filter_map(ElementRef::wrap).filter(|c| c.value().name() == "li") {
                    push(out, |text| Block::ListItem { text }, element_text(li));
                }
            }
            "img" => {
                if let Some(b) = image_block(child, None, base) {
                    out.push(b);
                }
            }
            "figure" => {
                let caption = child.select(&FIGCAPTION).next().map(element_text);
                if let Some(b) = child.select(&IMG).next().and_then(|img| image_block(img, caption, base)) {
                    out.push(b);
                }
            }
            "table" | "h1" => {}
            _ => walk(child, base, out),
        }
    }
}

fn blocks_from(el: ElementRef, base: &str) -> Vec<Block> {
    let mut out = Vec::new();
    walk(el, base, &mut out);
    if let Some(cut) = out.iter().position(|b| matches!(b, Block::Heading { text } if SECTION_BREAKS.iter().any(|s| crate::text::fold(text).starts_with(s)))) {
        out.truncate(cut);
    }
    crate::cleanup::clean_blocks(out)
}

fn is_substantial(blocks: &[Block]) -> bool {
    let paragraphs = blocks.iter().filter(|b| matches!(b, Block::Paragraph { .. })).count();
    let words: usize = blocks.iter().filter_map(Block::text).map(|t| t.split_whitespace().count()).sum();
    paragraphs >= 2 && words >= 60
}

fn densest_block(doc: &Html) -> Option<ElementRef<'_>> {
    let s = sel("div, article, section, main")?;
    let mut best = None;
    let mut best_len = 300;
    for el in doc.select(&s) {
        let len: usize = el.children().filter_map(ElementRef::wrap).filter(|c| c.value().name() == "p").map(|p| p.text().map(str::len).sum::<usize>()).sum();
        if len > best_len {
            best = Some(el);
            best_len = len;
        }
    }
    best
}

fn clean_title(t: &str) -> String {
    TITLE_SUFFIXES.iter().find_map(|s| t.strip_suffix(s)).unwrap_or(t).to_string()
}

fn same_image(a: &str, b: &str) -> bool {
    let last = |u: &str| {
        url::Url::parse(u)
            .ok()
            .and_then(|p| p.path().rsplit('/').next().map(|s| s.rsplit_once('.').map(|x| x.0).unwrap_or(s).to_string()))
            .unwrap_or_default()
    };
    a == b || (!last(a).is_empty() && last(a) == last(b))
}

/// Author from JSON-LD, meta tags, outlet bylines and generic byline selectors (named
/// journalists beat desk bylines).
pub fn find_author(doc: &Html, structured_author: Option<&str>, source: Option<Source>) -> Option<String> {
    let metas: Vec<String> = ["author", "article:author", "dc.creator", "parsely-author", "sailthru.author"]
        .iter()
        .filter_map(|n| meta(doc, n))
        .filter(|v| !v.to_lowercase().starts_with("http"))
        .collect();
    const GENERIC: &[&str] = &[
        "[rel=author]", "[itemprop=author] [itemprop=name]", "[itemprop=author]", ".byline", ".author-name", ".author", "[class*=autor] a",
        "a[href*=\"/autor/\"]", "a[href*=\"/author/\"]",
    ];
    let from_selectors: Vec<String> = rules(source)
        .author
        .iter()
        .chain(GENERIC)
        .filter_map(|s| sel(s))
        .filter_map(|s| doc.select(&s).next().map(element_text))
        .collect();
    let candidates = std::iter::once(structured_author)
        .chain(metas.iter().map(|s| Some(s.as_str())))
        .chain(from_selectors.iter().map(|s| Some(s.as_str())));
    best_author(candidates)
}

/// The byline; when it is only the desk (or initials), the journalist the story itself names.
/// Reads only what belongs to the story: other stories listed on the page may name others.
fn story_author(doc: &Html, sd: &Structured, source: Option<Source>) -> Option<String> {
    static LINE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</(?:p|div|h\d|li)>|<br\s*/?>").unwrap());
    let byline = find_author(doc, sd.author.as_deref(), source);
    if byline.as_deref().is_some_and(|b| !is_desk(b) && !is_initials(b)) {
        return byline;
    }
    let mut parts: Vec<String> = ["og:title", "og:description"].iter().filter_map(|n| meta(doc, n)).map(|t| plain_text(&t)).collect();
    match sd.body.as_deref().filter(|b| b.chars().count() > 40) {
        Some(body) => parts.extend(LINE_END.replace_all(body, "\n").lines().map(plain_text)),
        None => parts.extend(sel("p").iter().flat_map(|s| doc.select(s)).take(120).map(element_text)),
    }
    crate::signoff::journalist(&parts.join("\n")).or(byline)
}

/// What a background hydration needs from an article page: the byline and the exact publish
/// time (JSON-LD `datePublished`, `article:published_time`, `<time datetime>`), no body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageMeta {
    pub author: Option<String>,
    pub published: Option<(i64, crate::model::Precision)>,
    /// When the outlet says it last edited the story.
    pub modified: Option<i64>,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub image: Option<String>,
    /// The page carries the story's own video, and its length in seconds when stated.
    pub has_video: bool,
    pub video_duration: Option<u32>,
}

/// "Data: 24-12-2026 14:32", "Date: …", "Dátum: …": the only place Agerpres prints the hour.
fn printed_label(html: &str) -> Option<(i64, crate::model::Precision)> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r">\s*(?:Data|Date|Dátum):\s*(\d[\d\-. :]{9,18}\d)\s*<").unwrap());
    parse_romanian_date(&LABEL.captures(html)?[1])
}

/// Digi24's /video/ pages print their time only as the clip's `uploadDate`.
fn upload_date(ld: &[Value]) -> Option<(i64, crate::model::Precision)> {
    let mut objects = Vec::new();
    ld.iter().for_each(|v| video_objects(v, &mut objects));
    objects.iter().find_map(|o| o.get("uploadDate").and_then(Value::as_str).and_then(parse_romanian_date))
}

pub fn extract_page_meta(html: &str, url: &str) -> PageMeta {
    let doc = Html::parse_document(html);
    let ld = json_ld(&doc);
    let sd = structured(&ld);
    let author = story_author(&doc, &sd, Source::of_url(url));
    let has_video = detect_video(&doc, url, &ld).is_some();
    let video_duration = if has_video { video_seconds(&ld) } else { None };
    let time_tag = || sel("time[datetime]").and_then(|s| doc.select(&s).next().and_then(|t| t.value().attr("datetime").map(str::to_string)));
    let published = [sd.date.clone(), meta(&doc, "article:published_time"), meta(&doc, "og:article:published_time"), meta(&doc, "datePublished")]
        .into_iter()
        .flatten()
        .find_map(|d| parse_romanian_date(&d))
        .or_else(|| printed_label(html))
        .or_else(|| upload_date(&ld))
        // Last: on some pages the first <time> belongs to another story.
        .or_else(|| time_tag().and_then(|d| parse_romanian_date(&d)));
    let modified = [meta(&doc, "article:modified_time"), meta(&doc, "og:updated_time"), sd.modified.clone()]
        .into_iter()
        .flatten()
        .filter_map(|d| parse_romanian_date(&d))
        .filter(|d| d.1 > crate::model::Precision::Day)
        .map(|d| d.0)
        .next();
    let title = meta(&doc, "og:title")
        .map(|t| clean_title(&t))
        .or(sd.headline.clone())
        .map(|t| crate::protv::headline(decode_entities(&t).trim(), url).to_string())
        .filter(|t| !t.is_empty());
    // Clip pages all carry the same slogan as description.
    let summary = meta(&doc, "og:description")
        .or_else(|| meta(&doc, "description"))
        .map(|t| plain_text(&t))
        .filter(|t| !t.is_empty() && !crate::protv::is_video_page(url));
    let image = crate::picture::of_page(&doc, sd.image.as_deref(), url).or_else(|| first_story_image(&doc, Source::of_url(url), url));
    PageMeta { author, published, modified, title, summary, image, has_video, video_duration }
}

/// Lightweight author-only pass for background enrichment (no body extraction).
pub fn extract_author(html: &str, url: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let sd = structured(&json_ld(&doc));
    story_author(&doc, &sd, Source::of_url(url))
}

fn remove_matching(doc: &mut Html, selectors: &[&str]) {
    let mut ids: Vec<NodeId> = Vec::new();
    for s in selectors.iter().filter_map(|s| sel(s)) {
        ids.extend(doc.select(&s).map(|e| e.id()));
    }
    for id in ids {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
}

/// Clean article from raw HTML; falls back to the feed title/summary when nothing readable is found.
pub fn extract_article(html: &str, url: &str, fallback_title: &str, fallback_summary: &str) -> ExtractedArticle {
    let mut doc = Html::parse_document(html);
    let source = Source::of_url(url);
    let r = rules(source);
    let ld = json_ld(&doc);
    let sd = structured(&ld);

    let h1 = sel("h1").and_then(|s| doc.select(&s).next().map(element_text));
    let title = [meta(&doc, "og:title").map(|t| clean_title(&t)), sd.headline.clone(), h1]
        .into_iter()
        .flatten()
        .map(|t| crate::protv::headline(decode_entities(&t).trim(), url).to_string())
        .find(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_title.to_string());
    let lead_image = crate::picture::of_page(&doc, sd.image.as_deref(), url);
    let author = story_author(&doc, &sd, source);
    let published_at = meta(&doc, "article:published_time").or(sd.date.clone()).and_then(|d| parse_romanian_date(&d)).map(|p| p.0);
    let lead_text = first_text(&doc, r.lead).unwrap_or_default();
    let video = detect_video(&doc, url, &ld);

    remove_matching(&mut doc, GLOBAL_REMOVE);
    remove_matching(&mut doc, r.remove);

    let mut blocks = Vec::new();
    let mut method = ExtractionMethod::SourceRules;
    for s in r.body.iter().filter_map(|s| sel(s)) {
        let Some(el) = doc.select(&s).next() else { continue };
        let candidate = blocks_from(el, url);
        if is_substantial(&candidate) {
            blocks = candidate;
            break;
        }
    }
    if !is_substantial(&blocks) {
        if let Some(body) = sd.body.as_deref().filter(|b| b.chars().count() > 200) {
            blocks = body.split('\n').map(plain_text).filter(|t| !t.is_empty()).map(|text| Block::Paragraph { text }).collect();
            method = ExtractionMethod::StructuredData;
        }
    }
    if !is_substantial(&blocks) {
        if let Some(el) = densest_block(&doc) {
            blocks = blocks_from(el, url);
            method = ExtractionMethod::Readability;
        }
    }
    if !is_substantial(&blocks) {
        let summary = fallback_summary.trim();
        let blocks = if summary.is_empty() { Vec::new() } else { vec![Block::Paragraph { text: summary.to_string() }] };
        return ExtractedArticle { title, author, published_at, lead_image, blocks, gallery: Vec::new(), video, method: ExtractionMethod::FeedSummary };
    }
    if !lead_text.is_empty() && !blocks.iter().any(|b| matches!(b, Block::Paragraph { text } if *text == lead_text)) {
        blocks.insert(0, Block::Paragraph { text: lead_text });
    }
    let mut gallery = Vec::new();
    blocks.retain(|b| match b {
        Block::Image { url: img, .. } => {
            if lead_image.as_deref().is_some_and(|l| same_image(img, l)) {
                return false;
            }
            gallery.push(img.clone());
            true
        }
        _ => true,
    });
    ExtractedArticle { title, author, published_at, lead_image, blocks, gallery, video, method }
}

