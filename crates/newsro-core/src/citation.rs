//! Editorial citations and Markdown export for documentation work (`Ctrl+Shift+C`, "Copiază
//! briefing", "Exportă Markdown (.md)").

use crate::author::normalize_author;
use crate::briefing::clean_headline;
use crate::dates::to_local;
use crate::model::{Article, Block, ExtractedArticle};
use crate::text::collapse_whitespace;

/// "13.12.2026 14:05" in Europe/Bucharest.
pub fn numeric_stamp(ms: i64) -> String {
    to_local(ms).format("%d.%m.%Y %H:%M").to_string()
}

/// When a story was published, as far as it is known: "21.12.2026 14:05", only the day when no hour
/// was printed, None without a verified date. A citation never states a time nobody printed.
pub fn date_text(a: &Article) -> Option<String> {
    a.has_verified_date().then(|| {
        let stamp = numeric_stamp(a.published_at);
        if a.has_exact_time() { stamp } else { stamp[..10].to_string() }
    })
}

/// Escapes the characters that would break inline Markdown: `\`, `[`, `]`, `*`, `_`, backtick.
pub fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\[]*_`".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `Titlu — Autor, Sursă (DD.MM.YYYY HH:mm) | https://…` (what is unknown is left out).
pub fn reference(a: &Article, author: Option<&str>, title: Option<&str>) -> String {
    let headline = collapse_whitespace(title.unwrap_or(&a.title));
    let mut credit = a.source.display_name().to_string();
    if let Some(name) = author.and_then(normalize_author) {
        credit = format!("{name}, {credit}");
    }
    let date = date_text(a).map(|d| format!(" ({d})")).unwrap_or_default();
    format!("{headline} — {credit}{date} | {}", a.url)
}

/// `[Titlu](URL)` with brackets escaped and parentheses in the URL percent-encoded.
pub fn markdown_link(a: &Article, title: Option<&str>) -> String {
    let headline = escape_markdown(&collapse_whitespace(title.unwrap_or(&a.title)));
    let url = a.url.replace('(', "%28").replace(')', "%29").replace(' ', "%20");
    format!("[{headline}]({url})")
}

/// Plain-text article: title, byline, link, then the body (or the summary when no body).
pub fn clean_text(a: &Article, author: Option<&str>, content: Option<&ExtractedArticle>) -> String {
    let mut lines = vec![collapse_whitespace(content.map(|c| c.title.as_str()).unwrap_or(&a.title))];
    let mut byline = vec![a.source.display_name().to_string()];
    // The page's own date stands in for an unknown one, to the day: its hour is not checked here.
    byline.extend(date_text(a).or_else(|| Some(numeric_stamp(content?.published_at?)[..10].to_string())));
    if let Some(name) = author.and_then(normalize_author) {
        byline.insert(0, name);
    }
    lines.push(byline.join(", "));
    lines.push(a.url.clone());
    lines.push(String::new());
    let body: Vec<String> = content
        .map(|c| c.blocks.as_slice())
        .unwrap_or(&[])
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph { text } => Some(collapse_whitespace(text)),
            Block::Heading { text } => Some(collapse_whitespace(text).to_uppercase()),
            Block::Quote { text } => Some(format!("„{}”", collapse_whitespace(text))),
            Block::ListItem { text } => Some(format!("• {}", collapse_whitespace(text))),
            Block::Image { .. } => None,
            Block::Table { headers, rows } => Some(std::iter::once(headers).filter(|h| !h.is_empty()).chain(rows).map(|r| r.join("\t")).collect::<Vec<_>>().join("\n")),
            Block::Callout { title, lines } => Some(title.iter().chain(lines).map(String::as_str).collect::<Vec<_>>().join("\n")),
            Block::EmbedCard { platform, title, excerpt, url } => {
                let words: Vec<&str> = [title, excerpt, url].into_iter().map(String::as_str).filter(|w| !w.is_empty()).collect();
                Some(format!("[{}] {}", platform.title(), words.join(" · ")))
            }
        })
        .filter(|t| !t.is_empty())
        .collect();
    if body.is_empty() {
        lines.push(collapse_whitespace(&a.summary));
    } else {
        lines.push(body.join("\n\n"));
    }
    lines.join("\n").trim().to_string() + "\n"
}

/// One article in a Markdown export, with the byline resolved by the app.
#[derive(Debug, Clone)]
pub struct ExportEntry {
    pub article: Article,
    pub author: Option<String>,
    /// When it was saved / read, if relevant.
    pub date: Option<i64>,
}

/// A structured `.md` document: per article title, source, author, exact date, summary, URL.
pub fn collection(title: &str, entries: &[ExportEntry], date_label: &str, now: i64) -> String {
    let mut lines = vec![format!("# {}", escape_markdown(title)), String::new()];
    let count = if entries.len() == 1 { "1 articol".to_string() } else { format!("{} articole", entries.len()) };
    lines.push(format!("_Exportat din NewsRO la {} · {count}_", numeric_stamp(now)));
    for e in entries {
        let a = &e.article;
        lines.extend([String::new(), format!("## {}", escape_markdown(&collapse_whitespace(&a.title))), String::new()]);
        lines.push(format!("- **Sursă:** {}", a.source.display_name()));
        if let Some(name) = e.author.as_deref().or(a.author.as_deref()).and_then(normalize_author) {
            lines.push(format!("- **Autor:** {}", escape_markdown(&name)));
        }
        lines.extend(date_text(a).map(|d| format!("- **Data:** {d}")));
        if let Some(d) = e.date {
            lines.push(format!("- **{date_label}:** {}", numeric_stamp(d)));
        }
        lines.push(format!("- **Link:** <{}>", a.url));
        let summary = collapse_whitespace(&a.summary);
        if !summary.is_empty() {
            lines.extend([String::new(), format!("> {}", escape_markdown(&summary))]);
        }
    }
    lines.join("\n") + "\n"
}

/// Safe file name: "Briefing NewsRO 2026-12-13 Dimineata.md".
pub fn file_name(base: &str) -> String {
    let cleaned: String = base.chars().map(|c| if "/:\\?%*|\"<>".contains(c) { '-' } else { c }).collect();
    format!("{}.md", cleaned.trim())
}

/// Headline for citations: media tags and clickbait prefixes removed.
pub fn citation_title(a: &Article) -> String {
    clean_headline(&a.title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::bucharest_time;
    use crate::model::{Category, ExtractionMethod, Precision, Source};

    fn article() -> Article {
        Article {
            id: "https://hotnews.ro/a-1".into(),
            source: Source::Hotnews,
            title: "Guvernul [a căzut]".into(),
            summary: "Rezumat scurt.".into(),
            url: "https://hotnews.ro/a-(1)".into(),
            image_url: None,
            published_at: bucharest_time(2026, 12, 13, 14, 5, 0).unwrap(),
            category: Category::Politica,
            is_noise: false,
            author: Some("Ion Popescu".into()),
            video: false,
            precision: Some(Precision::Minute),
            previous_title: None,
            previous_summary: None,
            content_updated_at: None, outlet_updated_at: None, has_video: None, video_duration: None, tagged_person: None, archived_copy_url: None,
        }
    }

    #[test]
    fn editorial_citation_markdown_link_and_clean_text() {
        let a = article();
        assert_eq!(reference(&a, Some("Scris de: Ion Popescu"), None), "Guvernul [a căzut] — Ion Popescu, HotNews (13.12.2026 14:05) | https://hotnews.ro/a-(1)");
        assert_eq!(reference(&a, None, None), "Guvernul [a căzut] — HotNews (13.12.2026 14:05) | https://hotnews.ro/a-(1)");
        // Only what the outlet printed: the day without an hour, or no date at all.
        let day = Article { precision: Some(Precision::Day), ..a.clone() };
        assert_eq!(reference(&day, None, None), "Guvernul [a căzut] — HotNews (13.12.2026) | https://hotnews.ro/a-(1)");
        assert!(clean_text(&day, None, None).contains("HotNews, 13.12.2026\n"));
        let unknown = Article { precision: Some(Precision::Unknown), ..a.clone() };
        assert_eq!(reference(&unknown, None, None), "Guvernul [a căzut] — HotNews | https://hotnews.ro/a-(1)");
        assert_eq!(crate::quotes::citation("Vom aloca bani", &unknown, None), "„Vom aloca bani” — HotNews | https://hotnews.ro/a-(1)");
        assert_eq!(markdown_link(&a, None), "[Guvernul \\[a căzut\\]](https://hotnews.ro/a-%281%29)");
        let content = ExtractedArticle {
            title: "Titlu".into(),
            author: None,
            published_at: None,
            lead_image: None,
            blocks: vec![
                Block::Paragraph { text: "Primul paragraf.".into() },
                Block::Heading { text: "Subtitlu".into() },
                Block::Quote { text: "Citat".into() },
                Block::Image { url: "x".into(), caption: None },
            ],
            gallery: vec![],
            video: None,
            method: ExtractionMethod::SourceRules, published_precision: None, archived_copy_url: None,
        };
        let text = clean_text(&a, Some("Ion Popescu"), Some(&content));
        assert!(text.starts_with("Titlu\nIon Popescu, HotNews, 13.12.2026 14:05\nhttps://hotnews.ro/a-(1)\n\nPrimul paragraf.\n\nSUBTITLU\n\n„Citat”"));
        assert!(clean_text(&a, None, None).ends_with("Rezumat scurt.\n"));
    }

    #[test]
    fn markdown_export_lists_exact_dates_and_skips_unverified_ones() {
        let mut undated = article();
        undated.id = "u".into();
        undated.precision = Some(Precision::Unknown);
        let md = collection("Articole salvate", &[ExportEntry { article: article(), author: None, date: Some(0) }, ExportEntry { article: undated, author: None, date: None }], "Salvat", 0);
        assert!(md.starts_with("# Articole salvate\n\n_Exportat din NewsRO la 01.01.1970 02:00 · 2 articole_"));
        assert_eq!(md.matches("**Data:**").count(), 1);
        assert!(md.contains("- **Autor:** Ion Popescu") && md.contains("- **Salvat:**") && md.contains("> Rezumat scurt."));
        assert_eq!(file_name("Briefing NewsRO 2026-12-13: Dimineața/Seara"), "Briefing NewsRO 2026-12-13- Dimineața-Seara.md");
    }
}
