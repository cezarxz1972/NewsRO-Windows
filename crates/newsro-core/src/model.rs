//! Shared data types, serialized to the WebView2 frontend as camelCase JSON.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use url::Url;

use crate::custom;

/// The six Romanian outlets (endpoints verified December 2026) plus the sites the user adds.
/// Serialized as its id: `"digi24"`, `"custom:g4media-ro"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Digi24,
    Protv,
    Observator,
    Agerpres,
    Kanald,
    Hotnews,
    /// A user-added site; the interned id keeps `Source` a small `Copy` value. Its name, feed and
    /// homepage live in the [`custom`] registry.
    Custom(&'static str),
    /// Any other site, for a page opened by its link; the interned id is `web:` plus its domain.
    Web(&'static str),
}

impl Serialize for Source {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for Source {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Source, D::Error> {
        let id = String::deserialize(d)?;
        Source::from_id(&id).ok_or_else(|| serde::de::Error::custom("sursă necunoscută"))
    }
}

impl Source {
    /// The built-in outlets.
    pub const ALL: [Source; 6] = [
        Source::Digi24,
        Source::Protv,
        Source::Observator,
        Source::Agerpres,
        Source::Kanald,
        Source::Hotnews,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Source::Digi24 => "digi24",
            Source::Protv => "protv",
            Source::Observator => "observator",
            Source::Agerpres => "agerpres",
            Source::Kanald => "kanald",
            Source::Hotnews => "hotnews",
            Source::Custom(id) | Source::Web(id) => id,
        }
    }

    /// Any well-formed custom id is accepted, so rows of a removed site still load.
    pub fn from_id(id: &str) -> Option<Source> {
        let known = Source::ALL.into_iter().find(|s| s.id() == id);
        known
            .or_else(|| custom::is_custom_id(id).then(|| Source::Custom(custom::intern(id))))
            .or_else(|| crate::external::is_web_id(id).then(|| Source::Web(custom::intern(id))))
    }

    /// What the feed, Latest, search and day archives read: the built-in outlets, then every
    /// enabled user-added site.
    pub fn active() -> Vec<Source> {
        Source::ALL.into_iter().chain(custom::enabled_sources()).collect()
    }

    /// The site answers the WordPress REST API (search, authors, exact days).
    pub fn is_wordpress(self) -> bool {
        match self {
            Source::Hotnews => true,
            Source::Custom(id) => custom::definition(id).is_some_and(|c| c.is_wordpress),
            _ => false,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Source::Digi24 => "Digi24",
            Source::Protv => "Știrile ProTV",
            Source::Observator => "Observator",
            Source::Agerpres => "Agerpres",
            Source::Kanald => "Kanal D",
            Source::Hotnews => "HotNews",
            Source::Custom(id) => custom::definition(id).map(|c| custom::intern(&c.name)).unwrap_or_else(|| custom::intern(&custom::fallback_name(id))),
            Source::Web(id) => crate::external::domain_of(id),
        }
    }

    /// RSS feed. Agerpres's /rss redirects to a third-party proxy, so its list comes from the homepage.
    pub fn rss(self) -> Option<&'static str> {
        match self {
            Source::Digi24 => Some("https://www.digi24.ro/rss"),
            Source::Protv => Some("https://rss.stirileprotv.ro/"),
            Source::Observator => Some("https://observatornews.ro/rss/"),
            Source::Agerpres => None,
            Source::Kanald => Some("https://www.kanald.ro/feed"),
            Source::Hotnews => Some("https://hotnews.ro/feed"),
            Source::Custom(id) => custom::definition(id).map(|c| custom::intern(&c.feed_url)),
            Source::Web(_) => None,
        }
    }

    pub fn home(self) -> &'static str {
        match self {
            Source::Digi24 => "https://www.digi24.ro",
            Source::Protv => "https://stirileprotv.ro",
            Source::Observator => "https://observatornews.ro",
            Source::Agerpres => "https://agerpres.ro",
            Source::Kanald => "https://www.kanald.ro",
            Source::Hotnews => "https://hotnews.ro",
            Source::Custom(id) => custom::definition(id).map(|c| custom::intern(c.site_url.trim_end_matches('/'))).unwrap_or("https://removed.invalid"),
            Source::Web(id) => custom::intern(&format!("https://{}", crate::external::domain_of(id))),
        }
    }

    fn bare_host(self) -> &'static str {
        match self {
            Source::Digi24 => "digi24.ro",
            Source::Protv => "stirileprotv.ro",
            Source::Observator => "observatornews.ro",
            Source::Agerpres => "agerpres.ro",
            Source::Kanald => "kanald.ro",
            Source::Hotnews => "hotnews.ro",
            Source::Custom(_) | Source::Web(_) => self.home().split("://").nth(1).unwrap_or("").trim_start_matches("www."),
        }
    }

    /// Outlet of an article URL by host (exact host or a subdomain), or None.
    pub fn of_url(url: &str) -> Option<Source> {
        let parsed = Url::parse(url).ok()?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        Source::ALL.into_iter().chain(custom::all_sources()).find(|s| {
            let bare = s.bare_host();
            host == bare || host.ends_with(&format!(".{bare}"))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    Actualitate,
    Politica,
    Economie,
    Extern,
    Sport,
    TechStiinta,
    Sanatate,
    Educatie,
    Divers,
}

impl Category {
    /// The eight categories listed in the sidebar (Diverse is only used internally).
    pub const SIDEBAR: [Category; 8] = [
        Category::Actualitate,
        Category::Politica,
        Category::Economie,
        Category::Extern,
        Category::Sport,
        Category::TechStiinta,
        Category::Sanatate,
        Category::Educatie,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Category::Actualitate => "Actualitate",
            Category::Politica => "Politică",
            Category::Economie => "Economie",
            Category::Extern => "Extern",
            Category::Sport => "Sport",
            Category::TechStiinta => "Tech & Știință",
            Category::Sanatate => "Sănătate",
            Category::Educatie => "Educație",
            Category::Divers => "Diverse",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Category::Actualitate => "actualitate",
            Category::Politica => "politica",
            Category::Economie => "economie",
            Category::Extern => "extern",
            Category::Sport => "sport",
            Category::TechStiinta => "techStiinta",
            Category::Sanatate => "sanatate",
            Category::Educatie => "educatie",
            Category::Divers => "divers",
        }
    }

    pub fn from_id(id: &str) -> Category {
        match id {
            "actualitate" => Category::Actualitate,
            "politica" => Category::Politica,
            "economie" => Category::Economie,
            "extern" => Category::Extern,
            "sport" => Category::Sport,
            "techStiinta" => Category::TechStiinta,
            "sanatate" => Category::Sanatate,
            "educatie" => Category::Educatie,
            _ => Category::Divers,
        }
    }
}

/// How precise a published timestamp is (Latest shows seconds only when the outlet gave them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Precision {
    /// No outlet printed a date: `published_at` is only a sort key and must never be shown.
    Unknown = 0,
    Day = 1,
    Minute = 2,
    Second = 3,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Article {
    /// Canonical URL (no www, query, fragment or trailing slash).
    pub id: String,
    pub source: Source,
    pub title: String,
    pub summary: String,
    pub url: String,
    pub image_url: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub published_at: i64,
    pub category: Category,
    pub is_noise: bool,
    pub author: Option<String>,
    /// The headline or the address says there is a video (no network, no preloading).
    pub video: bool,
    /// Whether the story has its own video; None until its page or listing said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_video: Option<bool>,
    /// Seconds, when the page states them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_duration: Option<u32>,
    /// The person whose topic page on the outlet's site lists this story. Not a byline: before
    /// November 2020 Știrile ProTV signed everything "Redacția" and filed a reporter's stories
    /// there. Known only while a search is open, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tagged_person: Option<String>,
    /// The Wayback Machine's copy this story was read from, when the outlet no longer has its page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_copy_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<Precision>,
    /// Headline before the outlet edited it on the same URL ("ACTUALIZAT").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_summary: Option<String>,
    /// When a meaningful edit of the headline or summary was detected locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_updated_at: Option<i64>,
    /// When the outlet itself says it last edited the story (feed, REST API or article page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outlet_updated_at: Option<i64>,
}

/// Outlets save a story several times while publishing it: only a later change is an edit.
pub const EDIT_THRESHOLD_MS: i64 = 5 * 60_000;

impl Article {
    /// A real publication date is known. Legacy rows (`precision == None`) count as verified.
    pub fn has_verified_date(&self) -> bool {
        self.precision != Some(Precision::Unknown)
    }

    /// Worth a `▶ Video` badge: what the page said, else what the headline says.
    pub fn shows_video(&self) -> bool {
        self.has_video.unwrap_or(self.video)
    }

    /// The same story found again: the richer facts win, whichever copy came first. The headline
    /// stays, unless it was only made from the address.
    pub fn merge(&mut self, other: &Article) {
        self.settle_date(other.published_at, other.precision, other.outlet_updated_at);
        self.take_headline(other);
        if self.summary.is_empty() {
            self.summary.clone_from(&other.summary);
        }
        if self.image_url.is_none() {
            self.image_url.clone_from(&other.image_url);
        }
        if self.author.as_deref().is_none_or(crate::author::is_desk) && other.author.is_some() {
            self.author.clone_from(&other.author);
        }
        self.video |= other.video;
        self.has_video = self.has_video.max(other.has_video);
        self.video_duration = self.video_duration.or(other.video_duration);
        self.tagged_person = self.tagged_person.take().or_else(|| other.tagged_person.clone());
        // Found on the outlet's own lists: it is not gone.
        self.archived_copy_url = self.archived_copy_url.take().filter(|_| other.archived_copy_url.is_some());
        self.previous_title = self.previous_title.take().or_else(|| other.previous_title.clone());
        self.previous_summary = self.previous_summary.take().or_else(|| other.previous_summary.clone());
        self.content_updated_at = self.content_updated_at.or(other.content_updated_at);
    }

    /// The headline is only the words of the address: a list or a sitemap gave no other.
    pub fn is_bare(&self) -> bool {
        self.title == crate::text::title_from_slug(&self.url)
    }

    /// A headline read somewhere takes the place of one made from the address, with what was
    /// concluded from it.
    pub fn take_headline(&mut self, other: &Article) {
        if self.is_bare() && !other.is_bare() {
            self.title.clone_from(&other.title);
            (self.category, self.is_noise) = (other.category, other.is_noise);
        }
    }

    /// The hour of publication is known, not only the day.
    pub fn has_exact_time(&self) -> bool {
        self.precision.is_none_or(|p| p > Precision::Day)
    }

    /// The outlet's own edit time, when it is a real edit of a story whose publication time is known.
    pub fn outlet_edit(&self) -> Option<i64> {
        self.outlet_updated_at.filter(|u| self.has_verified_date() && *u - self.published_at >= EDIT_THRESHOLD_MS)
    }

    /// Last known revision: the outlet's edit time, else when NewsRO noticed the change.
    pub fn last_revised_at(&self) -> Option<i64> {
        self.outlet_edit().or(self.content_updated_at)
    }

    /// Records an edit time given by the outlet; the latest one is kept.
    pub fn add_outlet_update(&mut self, at: Option<i64>) {
        self.outlet_updated_at = self.outlet_updated_at.max(at);
    }

    /// Two copies of one story: the first time an outlet gave is the publication, a later one its
    /// last edit. `old` is what was known before (`self` carries the fresh copy).
    pub fn settle_date(&mut self, old_published: i64, old_precision: Option<Precision>, old_update: Option<i64>) {
        self.add_outlet_update(old_update);
        let old = old_precision.unwrap_or(Precision::Second);
        let new = self.precision.unwrap_or(Precision::Second);
        if new < old {
            // A date never gets less certain.
            self.published_at = old_published;
            self.precision = old_precision;
        } else if new == old {
            // Under a minute apart it is the same time, printed with and without seconds.
            if old > Precision::Day && self.published_at - old_published >= 60_000 {
                self.add_outlet_update(Some(self.published_at));
            }
            self.published_at = self.published_at.min(old_published);
        }
    }

    /// The outlet edited the story after publishing it.
    pub fn is_updated(&self) -> bool {
        self.last_revised_at().is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreBreakdown {
    pub convergence: f64,
    pub prominence: f64,
    pub recency: f64,
    pub noise_penalty: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedStory {
    pub lead: Article,
    pub related: Vec<Article>,
    pub score: f64,
    pub breakdown: ScoreBreakdown,
    pub source_count: usize,
    pub homepage_rank: Option<usize>,
}

impl RankedStory {
    pub fn all_articles(&self) -> impl Iterator<Item = &Article> {
        std::iter::once(&self.lead).chain(self.related.iter())
    }

    pub fn sources(&self) -> Vec<Source> {
        let mut out: Vec<Source> = std::iter::once(&self.lead).chain(&self.related).map(|a| a.source).collect();
        out.sort();
        out.dedup();
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoKind {
    Stream,
    Embed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleVideo {
    pub kind: VideoKind,
    pub url: String,
    pub embed_url: Option<String>,
    pub poster_url: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Block {
    Paragraph { text: String },
    Heading { text: String },
    Quote { text: String },
    ListItem { text: String },
    Image { url: String, caption: Option<String> },
    /// A data table. `headers` is empty when the page marks none; every row has the same width.
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    /// An official data or information box set apart from the running text.
    Callout { title: Option<String>, lines: Vec<String> },
    /// A social post or an outside clip, shown as a static card.
    EmbedCard { platform: EmbedPlatform, title: String, excerpt: String, url: String },
}

/// Where an embedded post or clip lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EmbedPlatform {
    Youtube,
    Facebook,
    X,
    Instagram,
    Tiktok,
}

impl EmbedPlatform {
    pub fn title(self) -> &'static str {
        match self {
            EmbedPlatform::Youtube => "YouTube",
            EmbedPlatform::Facebook => "Facebook",
            EmbedPlatform::X => "X (Twitter)",
            EmbedPlatform::Instagram => "Instagram",
            EmbedPlatform::Tiktok => "TikTok",
        }
    }
}

impl Block {
    pub fn text(&self) -> Option<&str> {
        match self {
            Block::Paragraph { text } | Block::Heading { text } | Block::Quote { text } | Block::ListItem { text } => Some(text),
            _ => None,
        }
    }

    /// Every readable string of the block, in display order: the find bar, the copied text and the
    /// word count all read these, so a table cell is found like any paragraph.
    pub fn text_parts(&self) -> Vec<&str> {
        match self {
            Block::Paragraph { text } | Block::Heading { text } | Block::Quote { text } | Block::ListItem { text } => vec![text],
            Block::Image { caption, .. } => caption.iter().map(String::as_str).collect(),
            Block::Table { headers, rows } => headers.iter().chain(rows.iter().flatten()).map(String::as_str).collect(),
            Block::Callout { title, lines } => title.iter().chain(lines).map(String::as_str).collect(),
            Block::EmbedCard { title, excerpt, .. } => vec![title, excerpt],
        }
    }

    pub fn word_count(&self) -> usize {
        if matches!(self, Block::Image { .. }) {
            return 0;
        }
        self.text_parts().iter().map(|t| t.split_whitespace().count()).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtractionMethod {
    SourceRules,
    StructuredData,
    Readability,
    FeedSummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedArticle {
    pub title: String,
    pub author: Option<String>,
    pub published_at: Option<i64>,
    /// How exactly the page says when; None in copies kept by older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_precision: Option<Precision>,
    pub lead_image: Option<String>,
    pub blocks: Vec<Block>,
    pub gallery: Vec<String>,
    pub video: Option<ArticleVideo>,
    pub method: ExtractionMethod,
    /// The saved copy the text was read from, when the site no longer has the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_copy_url: Option<String>,
}

impl ExtractedArticle {
    pub fn word_count(&self) -> usize {
        self.blocks.iter().map(Block::word_count).sum()
    }

    pub fn reading_minutes(&self) -> usize {
        (self.word_count() / 220).max(1)
    }
}
/// An article for tests: its address comes from the headline.
#[cfg(test)]
pub(crate) fn sample(title: &str, source: Source, published_at: i64) -> Article {
    let url = format!("https://{}.example/{}", source.id(), crate::text::fold(title).replace(' ', "-"));
    Article {
        id: url.clone(),
        source,
        title: title.into(),
        summary: String::new(),
        url,
        image_url: None,
        published_at,
        category: Category::Actualitate,
        is_noise: false,
        author: None,
        video: false,
        precision: Some(Precision::Second),
        previous_title: None,
        previous_summary: None,
        content_updated_at: None,
        outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
    }
}

