//! Who signs a story: the byline of an article page, from every place the outlets print it.
//!
//! 1. JSON-LD `author`: a name, a person, a list, or a reference into the `@graph`;
//! 2. meta tags (`author`, `article:author`, `parsely-author`, `cXenseParse:author`, …);
//! 3. the page's own link to an author's archive: its `title`, its text or, when that is only
//!    initials ("M.I."), the name in the address;
//! 4. the Agerpres credit line "AGERPRES/(AS - autor: Ion Pop, editor: Maria Nica)", and Digi24's
//!    until 2020 (`staff_line`);
//! 5. the outlet's own elements, then the common ones;
//! 6. when all of that names only the desk: the journalist the story itself names (`signoff`).
//!
//! A named journalist wins over initials, and both over the desk. A name that is not certain is
//! left out: a politician or a section printed as the author is worse than "Redacția".
//!
//! Seen live in December 2026. Digi24: `Editor : <a href="/autor/maria-isopescu">M.I.</a>`, and
//! `cXenseParse:author` is a number. Observator: `<a href="/autori/iulia-iancu-id133.html"
//! title="Iulia Iancu">I.I.</a>`. Agerpres: meta `author` is "agerpres.ro", the names are in the
//! credit line. HotNews: a story by the desk has its section's link inside `class="… autori-userid-4"`.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use crate::author::{best_author, is_desk, is_initials, normalize_author};
use crate::resolver::name_from_slug;
use crate::text::{collapse_whitespace, plain_text};

fn is_named(name: &str) -> bool {
    !is_desk(name) && !is_initials(name)
}

/// The byline of a page. `ld` is its structured data, `body` the story's text there, `own` the
/// outlet's selectors for the byline.
pub(crate) fn of_page(doc: &Html, ld: &[Value], structured: Option<&Value>, body: Option<&str>, own: &[&str], url: &str) -> Option<String> {
    let mut candidates: Vec<String> = structured.and_then(|v| structured_name(v, ld)).into_iter().collect();
    candidates.extend(metas(doc));
    candidates.extend(link(doc));
    candidates.extend(agerpres_credit(doc, url));
    candidates.extend(crate::staff_line::byline(doc));
    candidates.extend(printed(doc, own));
    let byline = best_author(agreeing(&candidates).map(|c| Some(c.as_str())));
    if byline.as_deref().is_some_and(is_named) {
        return byline;
    }
    sign_off(doc, body, url).or(byline)
}

/// A story signed "R.V." is by nobody whose initials are others: that name stands on the page for
/// another story.
fn agreeing(candidates: &[String]) -> impl Iterator<Item = &String> {
    let letters = |text: &str| crate::text::normalize(text).chars().filter(|c| c.is_alphabetic()).collect::<Vec<char>>();
    let signed = candidates.iter().filter_map(|c| normalize_author(c)).find(|n| n.contains('.') && is_initials(n)).map(|n| letters(&n));
    candidates.iter().filter(move |candidate| {
        let (Some(signed), Some(name)) = (&signed, normalize_author(candidate)) else { return true };
        let mut rest = signed.iter().peekable();
        for word in name.split(|c: char| !c.is_alphabetic()) {
            rest.next_if(|c| letters(word).first() == Some(c));
        }
        !is_named(&name) || rest.peek().is_none()
    })
}

// ---------- Structured data ----------

/// The object with this `@id`, wherever the page keeps it.
fn node<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
    match v {
        Value::Array(all) => all.iter().find_map(|v| node(v, id)),
        Value::Object(o) => {
            if o.get("@id").and_then(Value::as_str) == Some(id) && o.contains_key("name") {
                return Some(v);
            }
            o.values().find_map(|v| node(v, id))
        }
        _ => None,
    }
}

fn structured_name(author: &Value, ld: &[Value]) -> Option<String> {
    match author {
        Value::String(name) => Some(name.clone()),
        // Several people make one byline, without the desk: "Ion Pop, Ana Ene".
        Value::Array(all) => {
            let names: Vec<String> = all.iter().filter_map(|v| structured_name(v, ld)).collect();
            let people: Vec<String> = names.iter().filter_map(|n| normalize_author(n)).filter(|n| !is_desk(n)).collect();
            if people.is_empty() { names.into_iter().next() } else { Some(people.join(", ")) }
        }
        Value::Object(o) => match o.get("name") {
            Some(name) => name.as_str().map(str::to_string),
            None => {
                let id = o.get("@id")?.as_str()?;
                ld.iter().find_map(|root| node(root, id))?.get("name")?.as_str().map(str::to_string)
            }
        },
        _ => None,
    }
}

// ---------- The page ----------

fn metas(doc: &Html) -> Vec<String> {
    static META: LazyLock<Selector> = LazyLock::new(|| Selector::parse("meta[content]").unwrap());
    const NAMES: &[&str] = &["author", "article:author", "dc.creator", "parsely-author", "sailthru.author", "cxenseparse:author"];
    let named = |e: &ElementRef| {
        let label = e.attr("name").or(e.attr("property")).unwrap_or_default().to_lowercase();
        NAMES.iter().position(|n| *n == label)
    };
    let mut found: Vec<(usize, String)> = doc
        .select(&META)
        .filter_map(|e| Some((named(&e)?, e.attr("content")?.trim().to_string())))
        .filter(|(_, v)| !v.is_empty() && !v.to_lowercase().starts_with("http"))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, name)| name).collect()
}

fn text_of(e: ElementRef) -> String {
    collapse_whitespace(&e.text().collect::<String>())
}

/// Inside a menu, a side column or the foot of the page, where other people's names are.
fn is_aside(e: &ElementRef) -> bool {
    e.ancestors().filter_map(ElementRef::wrap).any(|a| matches!(a.value().name(), "nav" | "aside" | "footer"))
}

/// The first link to an author's archive is the story's own, also when it gives only initials
/// ("R.V." at Kanal D); later ones belong to other stories.
fn link(doc: &Html) -> Option<String> {
    static LINKS: LazyLock<Selector> = LazyLock::new(|| Selector::parse(r#"a[href*="/autor"], a[href*="/author/"]"#).unwrap());
    static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/(?:autor|autori|author)/([^/?#]+)").unwrap());
    let (e, slug) = doc.select(&LINKS).filter(|e| !is_aside(e)).find_map(|e| Some((e, SLUG.captures(e.attr("href")?)?[1].to_string())))?;
    let printed: Vec<String> = [e.attr("title").map(str::to_string), Some(text_of(e)).filter(|t| t.chars().count() < 60)]
        .into_iter()
        .flatten()
        .filter_map(|t| normalize_author(&t))
        .collect();
    let full = printed.iter().find(|name| !is_initials(name)).cloned();
    full.or_else(|| name_from_slug(slug.split('.').next().unwrap_or(&slug))).or_else(|| printed.into_iter().next())
}

/// "AGERPRES/(AS - autor: Ion Pop, editor: Maria Nica, editor online: …)": who wrote the story, else
/// who edited it.
fn agerpres_credit(doc: &Html, url: &str) -> Option<String> {
    static CREDIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"AGERPRES\s*/\s*\(([^)]{3,300})\)").unwrap());
    if !url.contains("agerpres.ro/") {
        return None;
    }
    credited(&CREDIT.captures(&doc.root_element().text().collect::<String>())?[1])
}

fn credited(credit: &str) -> Option<String> {
    let mut roles: Vec<(String, Vec<String>)> = Vec::new();
    for part in plain_text(credit).split([',', ';']) {
        let name = match part.split_once(':') {
            Some((label, name)) => {
                let label = label.rsplit(['-', '–']).next().unwrap_or(label);
                roles.push((collapse_whitespace(&crate::text::normalize(label)).trim().to_string(), Vec::new()));
                name
            }
            // "autori: Ion Pop, Ana Ene": one more name for the same work.
            None => part,
        };
        if let (Some((_, names)), Some(name)) = (roles.last_mut(), normalize_author(name)) {
            names.push(name);
        }
    }
    ["autor", "autori", "redactor", "redactori", "editor", "editori", "editor online"]
        .iter()
        .find_map(|wanted| roles.iter().find(|(label, names)| label == wanted && !names.is_empty()))
        .map(|(_, names)| names.join(", "))
}

fn printed(doc: &Html, own: &[&str]) -> Vec<String> {
    const COMMON: &[&str] = &[
        "[rel=author]", "[itemprop=author] [itemprop=name]", "[itemprop=author]", ".byline", ".author-name", ".author",
        "a[href*=\"/autor/\"]", "a[href*=\"/author/\"]",
    ];
    static BOX: LazyLock<Selector> = LazyLock::new(|| Selector::parse("[class*=autor]").unwrap());
    static LINK: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a").unwrap());
    let first = |s: &&str| doc.select(&Selector::parse(s).ok()?).next().map(text_of);
    // A box for the author holds little else: one with the whole story in it also has the section.
    let boxed = doc.select(&BOX).filter(|e| text_of(*e).chars().count() <= 200).find_map(|e| e.select(&LINK).next().map(text_of));
    own.iter().chain(COMMON).filter_map(first).chain(boxed).collect()
}

// ---------- The story itself ----------

/// Reads only what belongs to the story: other stories listed on the page may name others.
fn sign_off(doc: &Html, body: Option<&str>, url: &str) -> Option<String> {
    static LINE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</(?:p|div|h\d|li)>|<br\s*/?>").unwrap());
    static PARAGRAPH: LazyLock<Selector> = LazyLock::new(|| Selector::parse("p").unwrap());
    static CARD: LazyLock<Selector> = LazyLock::new(|| Selector::parse(r#"meta[property="og:title"], meta[property="og:description"]"#).unwrap());
    let card: Vec<String> = doc.select(&CARD).filter_map(|e| e.attr("content")).map(plain_text).collect();
    if crate::protv::is_video_page(url) {
        return crate::signoff::of_bulletin(&card.join("\n"));
    }
    let mut parts = card;
    match body.filter(|b| b.chars().count() > 40) {
        Some(body) => parts.extend(LINE_END.replace_all(body, "\n").lines().map(plain_text)),
        None => parts.extend(doc.select(&PARAGRAPH).take(120).map(text_of)),
    }
    crate::signoff::journalist(&parts.join("\n"))
}

#[cfg(test)]
mod tests {
    use crate::author::is_desk;
    use crate::extract::extract_author;

    const DIGI24: &str = "https://www.digi24.ro/stiri/externe/macron-2633479";

    fn author(html: &str, url: &str) -> Option<String> {
        extract_author(html, url)
    }

    #[test]
    fn digi24_prints_initials_and_the_address_has_the_name() {
        let html = r#"<meta property="cXenseParse:author" content="717"/>
            <nav><a href="/autor/">Autori</a><a href="/autor/din-meniu">Din Meniu</a></nav>
            <p>Data publicării: 31.12.2023 22:52</p><div class="entry">…</div>
            <div class="author-meta">Editor : <a href="https://www.digi24.ro/autor/maria-isopescu">M.I.</a></div>
            <div><a href="https://www.digi24.ro/autor/alt-om">Alt Om</a></div>"#;
        assert_eq!(author(html, DIGI24).as_deref(), Some("Maria Isopescu"));
    }

    #[test]
    fn observator_names_the_editor_in_the_links_title() {
        let html = r#"<div class="headline-author">Editor <a href="https://observatornews.ro/autori/iulia-iancu-id133.html" title="Iulia Iancu">I.I.</a></div>"#;
        assert_eq!(author(html, "https://observatornews.ro/politic/x-670311.html").as_deref(), Some("Iulia Iancu"));
        let html = r#"<a href="/autori/iulia-iancu-id133.html">I.I.</a>"#;
        assert_eq!(author(html, "https://observatornews.ro/politic/x-670311.html").as_deref(), Some("Iulia Iancu"));
    }

    #[test]
    fn protv_signs_in_the_data_or_with_a_link() {
        let url = "https://stirileprotv.ro/stiri/a.html";
        let data = r#"<script type="application/ld+json">{"@type":"NewsArticle","author":[{"@type":"Person","name":"Electra Ghiza","url":"https://stirileprotv.ro/autor/electra-ghiza/"}]}</script>"#;
        assert_eq!(author(data, url).as_deref(), Some("Electra Ghiza"));
        assert_eq!(author(r#"<p>autor <a href="https://stirileprotv.ro/autor/alexandru-toader/">Alexandru Toader</a></p>"#, url).as_deref(), Some("Alexandru Toader"));
    }

    #[test]
    fn agerpres_names_the_reporter_in_its_credit_line() {
        let url = "https://agerpres.ro/economic/2026/12/13/fort--1621956";
        let page = |credit: &str| format!(r#"<meta name="author" content="agerpres.ro"><p>Pensia va fi reprezentată de Numărul Total de Puncte.<br> {credit}</p>"#);
        for (credit, name) in [
            ("AGERPRES/(AS - editor: Mariana Nica&nbsp;, editor online: Andreea Preda)", "Mariana Nica"),
            ("AGERPRES/(A - autor: Ion Popescu, editor: Maria Ionescu, editor online: Ana Pop)", "Ion Popescu"),
            ("AGERPRES/(AS - autor: Florentina Cernat, editor: Mariana Nica, imagine: Dan Mihalcea, redactor video: Ana Pop)", "Florentina Cernat"),
            ("AGERPRES/ (AS - autori: Ion Popescu, Ana Ene, editor: Maria Ionescu)", "Ion Popescu, Ana Ene"),
            ("AGERPRES/(AS - redactor: Irinela Vișan, editor: Claudia Stănescu)", "Irinela Vișan"),
            ("AGERPRES/(AS - editor online: Andreea Preda)", "Andreea Preda"),
            ("AGERPRES/(AS - autor: George Coman; editor: Mariana Nica, editor online: Anda Badea)", "George Coman"),
            ("AGERPRES", "agerpres.ro"),
        ] {
            assert_eq!(author(&page(credit), url).as_deref(), Some(name), "{credit}");
        }
    }

    #[test]
    fn a_section_is_not_an_author() {
        // hotnews.ro/…-365220 (10 August 2018), shortened.
        let html = r#"<script type="application/ld+json">[{"@type":"WebPage"},[{"@type":"Person","@id":"https://hotnews.ro/autor/redactia-hotnews-4","name":"Redactia Hotnews"}],
            {"@type":"NewsArticle","articleSection":"Diaspora","author":[{"@id":"https://hotnews.ro/autor/redactia-hotnews-4"}]}]</script>
            <div class="post-365220 hentry category-diaspora autori-userid-4"><a href="https://hotnews.ro/c/actualitate/diaspora">Diaspora</a>
            <h1>VIDEO Protest la Manchester</h1><a href="https://hotnews.ro/autor/redactia-hotnews-4" rel="author"><img alt="Redactia Hotnews"></a>
            <a href="https://hotnews.ro/autor/redactia-hotnews-4">Redactia Hotnews</a><div>Text destul de lung ca să nu încapă într-o casetă de autor: mai mulți români au
            protestat duminică în centrul orașului Manchester față de modificarea codurilor penale, cu pancarte și steaguri, vreme de două ore și jumătate.</div></div>
            <div class="card"><a href="https://hotnews.ro/autor/alt-om-7">Alt Om</a></div>"#;
        assert_eq!(author(html, "https://hotnews.ro/video-protest-la-manchester-438364").as_deref(), Some("Redactia Hotnews"));
        let burse = r#"<meta name="parsely-author" content="Burse"><a href="https://hotnews.ro/autor/redactia-hotnews-4">Redactia Hotnews</a>"#;
        assert!(author(burse, "https://hotnews.ro/x-761096").is_some_and(|name| is_desk(&name)));
        assert_eq!(author(r#"<div class="autor-articol">Text: <a href="/echipa/ion-pop">Ion Pop</a></div>"#, "https://exemplu.ro/a").as_deref(), Some("Ion Pop"));
    }

    #[test]
    fn kanal_d_and_hotnews_sign_in_meta_tags() {
        assert_eq!(author(r#"<meta property="article:author" content=" Cristina Mocanu">"#, "https://www.kanald.ro/x-20552473").as_deref(), Some("Cristina Mocanu"));
        assert_eq!(author(r#"<meta property="cXenseParse:author" content="Cristina Mocanu">"#, "https://www.kanald.ro/x-20552473").as_deref(), Some("Cristina Mocanu"));
        assert_eq!(author(r#"<meta name="parsely-author" content="Ana Teșcan" />"#, "https://hotnews.ro/x-1").as_deref(), Some("Ana Teșcan"));
    }

    #[test]
    fn a_link_on_another_storys_card_names_nobody_here() {
        // kanald.ro/…-20022939 (26 May 2019), shortened.
        let html = r#"<meta property="article:author" content=" R.V."><span class="author">Autor: <a href="/autor/r.v./">R.V.</a></span>
            <p>Un cutremur a avut loc duminică dimineața.</p><div class="card"><span class="author">Author: <a href="/autor/diana-bostan/">Diana Bostan</a></span></div>"#;
        assert_eq!(author(html, "https://www.kanald.ro/cutremur-20022939").as_deref(), Some("R.V."));
        // The same page, had it printed the name with a class the common rules read.
        let card = r#"<div class="card"><a href="/alta-2">Altă știre</a><a class="author-name" href="/autor/diana-bostan/">Diana Bostan</a></div>"#;
        let page = |initials: &str| format!(r#"<meta property="article:author" content=" {initials}"><p>Autor: <a href="/autor/{initials}/">{initials}</a></p>{card}"#);
        assert_eq!(author(&page("R.V."), "https://www.kanald.ro/cutremur-20022939").as_deref(), Some("R.V."));
        assert_eq!(author(&page("D.B."), "https://www.kanald.ro/cutremur-20022939").as_deref(), Some("Diana Bostan"));
    }

    #[test]
    fn references_and_several_authors() {
        let reference = r##"<script type="application/ld+json">{"@graph":[{"@type":"NewsArticle","author":{"@id":"https://x.ro/#/person/1"}},
            {"@type":"Person","@id":"https://x.ro/#/person/1","name":"Andrei Luca"}]}</script>"##;
        assert_eq!(author(reference, "https://x.ro/a").as_deref(), Some("Andrei Luca"));
        let several = r#"<script type="application/ld+json">{"@type":"NewsArticle","author":[{"name":"Ion Popescu"},{"name":"Maria Ionescu"},{"name":"Redacția"}]}</script>"#;
        assert_eq!(author(several, "https://x.ro/a").as_deref(), Some("Ion Popescu, Maria Ionescu"));
    }
}
