//! „Revista presei": the picked articles as an Excel-ready CSV, a self-contained page to print or
//! save as PDF, or a Markdown document.

use serde::Deserialize;

use crate::author::normalize_author;
use crate::briefing::DailyBriefing;
use crate::citation::{date_text, escape_markdown, markdown_link, numeric_stamp, ExportEntry};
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

/// The first and last day a press review is about: today for the current news, the days of the
/// stories themselves for older ones (picked today from the archive of 14 May 2012, it is the press
/// review of 14 May 2012).
fn days_of(entries: &[ExportEntry], now: i64) -> (CalendarDay, CalendarDay) {
    let today = CalendarDay::containing(now);
    let days = || entries.iter().map(|e| &e.article).filter(|a| a.has_verified_date()).map(|a| CalendarDay::containing(a.published_at));
    match (days().min(), days().max()) {
        (Some(first), Some(last)) if last < today.adding(-1) => (first, last),
        _ => (today, today),
    }
}

/// "NewsRO-Revista-Presei-2026-12-21.csv", with the days of its stories when they are older;
/// "NewsRO-Editia-2014-05-03.csv" for the stories of one day.
pub fn file_name(format: Format, entries: &[ExportEntry], edition: Option<CalendarDay>, now: i64) -> String {
    let (name, (first, last)) = edition.map_or_else(|| ("Revista-Presei", days_of(entries, now)), |day| ("Editia", (day, day)));
    let days = if first == last { first.iso() } else { format!("{}-{}", first.iso(), last.iso()) };
    format!("NewsRO-{name}-{days}.{}", format.extension())
}

/// `edition`: the day all the stories belong to, when they are not a selection of the person's.
pub fn render(format: Format, entries: &[ExportEntry], edition: Option<CalendarDay>, now: i64) -> String {
    let mut sorted: Vec<&ExportEntry> = entries.iter().collect();
    // Newest first; an unknown date goes last.
    sorted.sort_by(|a, b| {
        let (a, b) = (&a.article, &b.article);
        b.has_verified_date().cmp(&a.has_verified_date()).then(b.published_at.cmp(&a.published_at)).then_with(|| a.id.cmp(&b.id))
    });
    let (title, day) = heading(entries, edition, now);
    match format {
        Format::Csv => csv(&sorted),
        Format::Html => html(&sorted, title, &day, now),
        Format::Markdown => markdown(&sorted, title, &day),
    }
}

fn author(e: &ExportEntry) -> Option<String> {
    e.author.as_deref().or(e.article.author.as_deref()).and_then(normalize_author)
}

fn summary(a: &Article) -> String {
    collapse_whitespace(&plain_text(&a.summary))
}

// ---------- CSV ----------

/// CRLF lines behind a byte-order mark, so Excel opens ăâîșț correctly.
fn table<const N: usize>(columns: [&str; N], rows: impl Iterator<Item = [String; N]>) -> String {
    let mut lines = vec![columns.join(",")];
    lines.extend(rows.map(|fields| fields.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(",")));
    format!("\u{feff}{}\r\n", lines.join("\r\n"))
}

/// The day and the hour of a story in two columns, empty when not known.
fn day_and_hour(a: &Article) -> (String, String) {
    let day = if a.has_verified_date() { numeric_stamp(a.published_at)[..10].to_string() } else { String::new() };
    let hour = if a.has_verified_date() && a.has_exact_time() { to_local(a.published_at).format("%H:%M").to_string() } else { String::new() };
    (day, hour)
}

fn csv(entries: &[&ExportEntry]) -> String {
    table(COLUMNS, entries.iter().map(|e| {
        let a = &e.article;
        let (day, hour) = day_and_hour(a);
        [
            day,
            hour,
            a.source.display_name().to_string(),
            author(e).unwrap_or_default(),
            a.category.display_name().to_string(),
            collapse_whitespace(&a.title),
            summary(a),
            a.url.clone(),
        ]
    }))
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
h2 { font-size: 13px; text-transform: uppercase; letter-spacing: .08em; color: var(--muted); margin: 32px 0 0; break-after: avoid; }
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

/// One story of the printed page. `byline` is HTML already.
fn entry_html(byline: &[String], title: &str, text: &str, url: &str) -> String {
    let url = escape(url);
    let mut out = format!("<li class=\"entry\">\n<p class=\"byline\">{}</p>\n<h3><a href=\"{url}\">{}</a></h3>\n", byline.join(" · "), escape(&collapse_whitespace(title)));
    if !text.is_empty() {
        out += &format!("<p class=\"summary\">{}</p>\n", escape(text));
    }
    out + &format!("<a class=\"link\" href=\"{url}\">{url}</a>\n</li>\n")
}

/// A page that needs nothing from the network and prints on A4 ("Salvează ca PDF" in any browser).
fn document(title: &str, meta: &str, body: &str, now: i64) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"ro\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title}, {meta}</title>\n<style>\n{STYLE}\n</style>\n</head>\n<body>\n<main>\n<header>\n<p class=\"kicker\">NewsRO</p>\n\
         <h1>{title}</h1>\n<p class=\"meta\">{meta}</p>\n</header>\n{body}\
         <footer>Generat local de NewsRO la {}.</footer>\n</main>\n</body>\n</html>\n",
        numeric_stamp(now)
    )
}

fn heading(entries: &[ExportEntry], edition: Option<CalendarDay>, now: i64) -> (&'static str, String) {
    if let Some(day) = edition {
        return ("Ediția zilei", day.long_title());
    }
    let (first, last) = days_of(entries, now);
    let numeric = |d: CalendarDay| format!("{:02}.{:02}.{}", d.day, d.month, d.year);
    ("Revista presei", if first == last { first.long_title() } else { format!("{} – {}", numeric(first), numeric(last)) })
}

fn html(entries: &[&ExportEntry], title: &str, day: &str, now: i64) -> String {
    let mut body = String::from("<ol class=\"entries\">\n");
    for e in entries {
        let a = &e.article;
        let mut byline = vec![format!("<span class=\"source\">{}</span>", escape(a.source.display_name()))];
        byline.extend(author(e).map(|n| escape(&n)));
        byline.extend(date_text(a));
        byline.push(escape(a.category.display_name()));
        body += &entry_html(&byline, &a.title, &summary(a), &a.url);
    }
    body += "</ol>\n";
    document(title, &format!("{day} · {}", counted(entries.len(), "articol", "articole")), &body, now)
}

// ---------- Briefing ----------

/// "NewsRO-Briefing-2016-05-03-toata-ziua.html".
pub fn briefing_file_name(format: Format, briefing: &DailyBriefing) -> String {
    format!("NewsRO-Briefing-{}-{}.{}", briefing.day, crate::text::fold(briefing.period_label).replace(' ', "-"), format.extension())
}

pub fn render_briefing(format: Format, briefing: &DailyBriefing) -> String {
    let author = |a: &Article| a.author.as_deref().and_then(normalize_author);
    let outlets = |sources: &[crate::model::Source]| sources.iter().map(|s| s.display_name()).collect::<Vec<_>>().join(", ");
    match format {
        Format::Markdown => briefing.markdown(),
        Format::Csv => {
            let items = briefing.sections.iter().flat_map(|s| s.items.iter().map(move |i| (s.title, i)));
            table(["Domeniu", "Data", "Ora", "Surse", "Autor", "Titlu", "Rezumat", "Link"], items.map(|(domain, item)| {
                let (day, hour) = day_and_hour(&item.article);
                let author = author(&item.article).unwrap_or_default();
                [domain.to_string(), day, hour, outlets(&item.sources), author, collapse_whitespace(&item.headline), collapse_whitespace(&item.summary), item.article.url.clone()]
            }))
        }
        Format::Html => {
            let mut body = String::new();
            for section in &briefing.sections {
                body += &format!("<h2>{}</h2>\n<ol class=\"entries\">\n", escape(section.title));
                for item in &section.items {
                    let mut byline = vec![format!("<span class=\"source\">{}</span>", escape(&outlets(&item.sources)))];
                    byline.extend(author(&item.article).map(|n| escape(&n)));
                    byline.extend(item.time.clone());
                    body += &entry_html(&byline, &item.headline, &item.summary, &item.article.url);
                }
                body += "</ol>\n";
            }
            let meta = format!("{} · {} · {}", briefing.date_title, briefing.period_label, counted(briefing.story_count, "știre", "știri"));
            document("Briefing", &meta, &body, briefing.generated_at)
        }
    }
}

// ---------- Markdown ----------

fn markdown(entries: &[&ExportEntry], title: &str, day: &str) -> String {
    let count = counted(entries.len(), "articol", "articole");
    let mut lines = vec![format!("# {title}"), String::new(), format!("_{day} · {count} · exportat din NewsRO_")];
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
        let text = render(Format::Csv, &entries(), None, 0);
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
        let page = render(Format::Html, &entries(), None, now);
        assert!(page.contains("=SUM(A1) &lt;script&gt;") && !page.contains("<script"));
        assert!(page.contains("3 articole") && page.contains("Generat local de NewsRO la 21.12.2026 18:00."));
        assert!(page.contains("Ana Pop · 21.12.2026 14:05 · Actualitate"));
        let md = render(Format::Markdown, &entries(), None, now);
        assert!(md.starts_with("# Revista presei\n\n_") && md.contains("**HotNews** · 21.12.2026 · Actualitate"));
        assert_eq!(file_name(Format::Csv, &entries(), None, now), "NewsRO-Revista-Presei-2026-12-21.csv");
        let day = CalendarDay::new(2014, 5, 3);
        assert_eq!(file_name(Format::Html, &entries(), day, now), "NewsRO-Editia-2014-05-03.html");
        assert!(render(Format::Html, &entries(), day, now).contains("<h1>Ediția zilei</h1>\n<p class=\"meta\">Sâmbătă, 3 mai 2014 · 3 articole"));
    }

    #[test]
    fn a_press_review_of_old_stories_carries_their_days() {
        let now = bucharest_time(2026, 12, 21, 18, 0, 0).unwrap();
        let at = |d| ExportEntry { article: sample("Titlu", Source::Protv, bucharest_time(2012, 5, d, 9, 0, 0).unwrap()), author: None, date: None };
        assert_eq!(file_name(Format::Csv, &[at(14)], None, now), "NewsRO-Revista-Presei-2012-05-14.csv");
        assert!(render(Format::Markdown, &[at(14)], None, now).contains("_Luni, 14 mai 2012 · 1 articol"));
        assert_eq!(file_name(Format::Csv, &[at(14), at(12)], None, now), "NewsRO-Revista-Presei-2012-05-12-2012-05-14.csv");
        assert!(render(Format::Html, &[at(14), at(12)], None, now).contains("12.05.2012 – 14.05.2012 · 2 articole"));
        // One story of today makes it today's review.
        let mixed: Vec<ExportEntry> = entries().into_iter().chain([at(14)]).collect();
        assert_eq!(file_name(Format::Csv, &mixed, None, now), "NewsRO-Revista-Presei-2026-12-21.csv");
    }

    #[test]
    fn a_briefing_of_an_old_day_is_exported_without_made_up_hours() {
        use crate::briefing::{BriefingPeriod, BriefingScope, DailyBriefingBuilder};
        let day = CalendarDay::new(2016, 5, 3).unwrap();
        let noon = bucharest_time(2016, 5, 3, 12, 0, 0).unwrap();
        let mut budget = sample("Guvernul a aprobat bugetul, \"cu amendamente\"", Source::Protv, noon);
        (budget.precision, budget.category) = (Some(Precision::Day), crate::model::Category::Politica);
        let mut quake = sample("Cutremur în Vrancea <4,5 pe Richter>", Source::Hotnews, noon + 3_600_000);
        quake.author = Some("Ana Pop".into());
        let stories = crate::ranking::rank(&[budget, quake], &Default::default(), day.end(), &Default::default());
        let build = |period| DailyBriefingBuilder::default().build(&stories, day, period, &BriefingScope::default(), noon);
        let briefing = build(BriefingPeriod::AllDay);
        assert_eq!(briefing.story_count, 2);
        let csv = render_briefing(Format::Csv, &briefing);
        assert!(csv.starts_with("\u{feff}Domeniu,Data,Ora,Surse,Autor,Titlu,Rezumat,Link\r\n"));
        assert!(csv.contains("Politic,03.05.2016,,Știrile ProTV,,\"Guvernul a aprobat bugetul, \"\"cu amendamente\"\"\","), "{csv}");
        assert!(csv.contains(",03.05.2016,13:00,HotNews,Ana Pop,"), "{csv}");
        let html = render_briefing(Format::Html, &briefing);
        assert!(html.contains("<h2>Politic</h2>") && html.contains("&lt;4,5 pe Richter&gt;") && html.contains("Marți, 3 mai 2016 · Toată ziua · 2 știri"), "{html}");
        for text in [&html, &render_briefing(Format::Markdown, &briefing)] {
            assert!(text.contains("13:00") && !text.contains("Știrile ProTV · 12:00") && !text.contains("</span> · 12:00"), "{text}");
        }
        assert_eq!(briefing_file_name(Format::Html, &briefing), "NewsRO-Briefing-2016-05-03-toata-ziua.html");
        // A story whose hour is not known belongs to both halves of the day.
        assert_eq!([BriefingPeriod::Morning, BriefingPeriod::Evening].map(|p| build(p).story_count), [1, 2]);
    }
}
