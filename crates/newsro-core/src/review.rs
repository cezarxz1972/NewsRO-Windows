//! „Revista presei": the picked articles as an Excel-ready CSV, a self-contained page to print or
//! save as PDF, or a Markdown document.

use serde::Deserialize;

use crate::author::normalize_author;
use crate::citation::{escape_markdown, markdown_link, numeric_stamp, ExportEntry};
use crate::dates::{to_local, CalendarDay};
use crate::model::Article;
use crate::text::{collapse_whitespace, counted, plain_text};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Csv,
    Html,
    Markdown,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Html => "html",
            Format::Markdown => "md",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Csv => "CSV (Excel)",
            Format::Html => "HTML / PDF",
            Format::Markdown => "Markdown",
        }
    }
}

const COLUMNS: [&str; 8] = ["Data", "Ora", "Sursa", "Autor", "Categorie", "Titlu", "Rezumat", "Link"];

/// "NewsRO-Revista-Presei-2026-12-21.csv".
pub fn file_name(format: Format, now: i64) -> String {
    format!("NewsRO-Revista-Presei-{}.{}", CalendarDay::containing(now).iso(), format.extension())
}

pub fn render(format: Format, entries: &[ExportEntry], now: i64) -> String {
    let mut sorted: Vec<&ExportEntry> = entries.iter().collect();
    // Newest first; an unknown date goes last.
    sorted.sort_by(|a, b| {
        let (a, b) = (&a.article, &b.article);
        b.has_verified_date().cmp(&a.has_verified_date()).then(b.published_at.cmp(&a.published_at)).then_with(|| a.id.cmp(&b.id))
    });
    match format {
        Format::Csv => csv(&sorted),
        Format::Html => html(&sorted, now),
        Format::Markdown => markdown(&sorted, now),
    }
}

fn author(e: &ExportEntry) -> Option<String> {
    e.author.as_deref().or(e.article.author.as_deref()).and_then(normalize_author)
}

fn summary(a: &Article) -> String {
    collapse_whitespace(&plain_text(&a.summary))
}

/// "21.12.2026 14:05", only the day when the hour is not known, None without a date.
fn date_text(a: &Article) -> Option<String> {
    a.has_verified_date().then(|| {
        let stamp = numeric_stamp(a.published_at);
        if a.has_exact_time() { stamp } else { stamp[..10].to_string() }
    })
}

// ---------- CSV ----------

/// CRLF lines behind a byte-order mark, so Excel opens ăâîșț correctly.
fn csv(entries: &[&ExportEntry]) -> String {
    let mut lines = vec![COLUMNS.join(",")];
    for e in entries {
        let a = &e.article;
        let fields = [
            if a.has_verified_date() { numeric_stamp(a.published_at)[..10].to_string() } else { String::new() },
            if a.has_verified_date() && a.has_exact_time() { to_local(a.published_at).format("%H:%M").to_string() } else { String::new() },
            a.source.display_name().to_string(),
            author(e).unwrap_or_default(),
            a.category.display_name().to_string(),
            collapse_whitespace(&a.title),
            summary(a),
            a.url.clone(),
        ];
        lines.push(fields.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(","));
    }
    format!("\u{feff}{}\r\n", lines.join("\r\n"))
}

/// Quoted when needed. A leading `=`, `+`, `-` or `@` gets a `'`, so Excel never runs a headline
/// as a formula.
fn csv_field(value: &str) -> String {
    let mut chars = value.chars();
    let (first, second) = (chars.next(), chars.next());
    let formula = first.is_some_and(|c| "=+-@".contains(c)) && second.is_some_and(|c| first != Some('-') || !c.is_whitespace());
    let text = if formula { format!("'{value}") } else { value.to_string() };
    if text.contains([',', '"', '\n', '\r']) || text.starts_with(' ') || text.ends_with(' ') {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

// ---------- HTML ----------

const STYLE: &str = r#":root { color-scheme: light dark; --ink: #1d1d1f; --muted: #6e6e73; --rule: #d2d2d7; --accent: #0071e3; --paper: #ffffff; }
@media (prefers-color-scheme: dark) { :root { --ink: #f5f5f7; --muted: #a1a1a6; --rule: #424245; --accent: #2997ff; --paper: #1d1d1f; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--paper); color: var(--ink); font: 15px/1.5 "Segoe UI Variable Text", "Segoe UI", -apple-system, "Helvetica Neue", Arial, sans-serif; }
main { max-width: 760px; margin: 0 auto; padding: 48px 32px 64px; }
header { border-bottom: 2px solid var(--ink); padding-bottom: 14px; margin-bottom: 28px; }
header .kicker { text-transform: uppercase; letter-spacing: .08em; font-size: 12px; font-weight: 600; color: var(--muted); margin: 0; }
h1 { font-size: 34px; line-height: 1.15; letter-spacing: -.02em; margin: 6px 0 4px; }
header .meta { color: var(--muted); margin: 0; }
ol.entries { list-style: none; margin: 0; padding: 0; }
li.entry { padding: 16px 0; border-bottom: 1px solid var(--rule); break-inside: avoid; }
.byline { font-size: 12px; color: var(--muted); margin: 0 0 4px; font-variant-numeric: tabular-nums; }
.byline .source { font-weight: 600; color: var(--ink); }
.entry h3 { font-size: 18px; line-height: 1.3; margin: 0 0 6px; }
.entry h3 a { color: inherit; text-decoration: none; }
.summary { margin: 0 0 6px; }
.link { font-size: 12px; color: var(--accent); word-break: break-all; text-decoration: none; }
footer { margin-top: 32px; font-size: 12px; color: var(--muted); }
@media print {
  :root { --ink: #000; --muted: #444; --rule: #bbb; --accent: #000; --paper: #fff; }
  @page { size: A4; margin: 16mm 14mm; }
  body { font-size: 10.5pt; }
  main { max-width: none; padding: 0; }
  h1 { font-size: 22pt; }
  .entry h3 { font-size: 12.5pt; }
}"#;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn html(entries: &[&ExportEntry], now: i64) -> String {
    let mut body = String::new();
    for e in entries {
        let a = &e.article;
        let mut byline = vec![format!("<span class=\"source\">{}</span>", escape(a.source.display_name()))];
        byline.extend(author(e).map(|n| escape(&n)));
        byline.extend(date_text(a));
        byline.push(escape(a.category.display_name()));
        let (url, text) = (escape(&a.url), summary(a));
        body += &format!("<li class=\"entry\">\n<p class=\"byline\">{}</p>\n<h3><a href=\"{url}\">{}</a></h3>\n", byline.join(" · "), escape(&collapse_whitespace(&a.title)));
        if !text.is_empty() {
            body += &format!("<p class=\"summary\">{}</p>\n", escape(&text));
        }
        body += &format!("<a class=\"link\" href=\"{url}\">{url}</a>\n</li>\n");
    }
    let day = CalendarDay::containing(now).long_title();
    let count = counted(entries.len(), "articol", "articole");
    format!(
        "<!DOCTYPE html>\n<html lang=\"ro\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Revista presei, {day}</title>\n<style>\n{STYLE}\n</style>\n</head>\n<body>\n<main>\n<header>\n<p class=\"kicker\">NewsRO</p>\n\
         <h1>Revista presei</h1>\n<p class=\"meta\">{day} · {count}</p>\n</header>\n<ol class=\"entries\">\n{body}</ol>\n\
         <footer>Generat local de NewsRO la {}.</footer>\n</main>\n</body>\n</html>\n",
        numeric_stamp(now)
    )
}

// ---------- Markdown ----------

fn markdown(entries: &[&ExportEntry], now: i64) -> String {
    let count = counted(entries.len(), "articol", "articole");
    let mut lines = vec!["# Revista presei".to_string(), String::new(), format!("_{} · {count} · exportat din NewsRO_", CalendarDay::containing(now).long_title())];
    for e in entries {
        let a = &e.article;
        lines.extend([String::new(), format!("## {}", markdown_link(a, None)), String::new()]);
        let mut meta = vec![format!("**{}**", escape_markdown(a.source.display_name()))];
        meta.extend(author(e).map(|n| escape_markdown(&n)));
        meta.extend(date_text(a));
        meta.push(escape_markdown(a.category.display_name()));
        lines.push(meta.join(" · "));
        let text = summary(a);
        if !text.is_empty() {
            lines.extend([String::new(), format!("> {}", escape_markdown(&text))]);
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::bucharest_time;
    use crate::model::{sample, Precision, Source};

    fn entries() -> Vec<ExportEntry> {
        let at = bucharest_time(2026, 12, 21, 14, 5, 0).unwrap();
        let mut old = sample("Un titlu, cu \"virgulă\"", Source::Digi24, at);
        old.summary = "Rezumat <b>scurt</b> &amp; clar".into();
        let mut new = sample("=SUM(A1) <script>", Source::Hotnews, at + 60_000);
        new.precision = Some(Precision::Day);
        let mut undated = sample("Fără dată", Source::Protv, at + 999_000);
        undated.precision = Some(Precision::Unknown);
        let entry = |article| ExportEntry { article, author: None, date: None };
        let mut list = vec![entry(undated), entry(old), entry(new)];
        list[1].author = Some("Ana Pop".into());
        list
    }

    #[test]
    fn csv_opens_in_excel_and_runs_no_formula() {
        let text = render(Format::Csv, &entries(), 0);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[0], "\u{feff}Data,Ora,Sursa,Autor,Categorie,Titlu,Rezumat,Link");
        assert!(lines[1].starts_with("21.12.2026,,HotNews,,Actualitate,'=SUM(A1) <script>,"));
        assert!(lines[2].starts_with("21.12.2026,14:05,Digi24,Ana Pop,Actualitate,\"Un titlu, cu \"\"virgulă\"\"\",Rezumat scurt & clar,https://"));
        assert!(lines[3].starts_with(",,Știrile ProTV,"));
        assert_eq!(csv_field("- citat"), "- citat");
    }

    #[test]
    fn html_and_markdown_escape_what_outlets_write() {
        let now = bucharest_time(2026, 12, 21, 18, 0, 0).unwrap();
        let page = render(Format::Html, &entries(), now);
        assert!(page.contains("=SUM(A1) &lt;script&gt;") && !page.contains("<script"));
        assert!(page.contains("3 articole") && page.contains("Generat local de NewsRO la 21.12.2026 18:00."));
        assert!(page.contains("Ana Pop · 21.12.2026 14:05 · Actualitate"));
        let md = render(Format::Markdown, &entries(), now);
        assert!(md.starts_with("# Revista presei\n\n_") && md.contains("**HotNews** · 21.12.2026 · Actualitate"));
        assert_eq!(file_name(Format::Csv, now), "NewsRO-Revista-Presei-2026-12-21.csv");
    }
}
