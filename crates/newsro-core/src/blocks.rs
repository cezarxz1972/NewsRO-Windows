//! From the cleaned page of a story to the blocks the Reader shows, in document order: running
//! text (also when it stands outside any `<p>`), lists, photos, tables, information boxes and
//! social posts. Also the removal of ads and widgets that goes before it.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use ego_tree::{NodeId, NodeRef};
use regex::Regex;
use scraper::{ElementRef, Html, Node, Selector};

use crate::cleanup::{clean_blocks, clean_text, is_boilerplate, is_editorial_image, is_orphan_filler};
use crate::embeds::{self, EmbedCard};
use crate::model::{ArticleVideo, Block};
use crate::text::{collapse_whitespace, fold};

/// What [`mark`] found before the junk pass: posts and boxes that pass would throw away.
#[derive(Default)]
pub struct Marks {
    posts: HashMap<NodeId, EmbedCard>,
    boxes: HashSet<NodeId>,
}

fn selector(css: &str) -> Selector {
    Selector::parse(css).unwrap()
}

fn text_of(element: ElementRef) -> String {
    collapse_whitespace(&element.text().collect::<String>())
}

fn name_of<'a>(element: &ElementRef<'a>) -> &'a str {
    element.value().name()
}

// ---------- Before the junk pass ----------

/// Notes the social posts of the page and the information boxes inside `root`. `main_video` already
/// plays at the top of the Reader: its own embed is dropped, and so is a post shown twice.
pub fn mark(doc: &mut Html, root: Option<NodeId>, main_video: Option<&ArticleVideo>, base: &str) -> Marks {
    static POSTS: LazyLock<Selector> = LazyLock::new(|| selector("blockquote, iframe, .fb-post[data-href], .fb-video[data-href]"));
    static BOXES: LazyLock<Selector> = LazyLock::new(|| {
        let names = [
            "info-box", "infobox", "info_box", "box-info", "callout", "fact-box", "factbox", "key-facts", "highlight-box", "caseta", "data-box", "ai_info",
        ];
        let named: Vec<String> = names.iter().map(|n| format!("[class*={n}]")).collect();
        selector(&format!("{}, .wp-block-group.has-background, aside[role=note]", named.join(", ")))
    });
    static LINKS: LazyLock<Selector> = LazyLock::new(|| selector("a"));
    static NOT_A_BOX: LazyLock<Selector> = LazyLock::new(|| selector("form, input, button, table, iframe"));

    let mut marks = Marks::default();
    let mut repeated = Vec::new();
    let mut seen: HashSet<String> = main_video.into_iter().flat_map(|v| [Some(v.url.as_str()), v.embed_url.as_deref()]).flatten().filter_map(embeds::target).map(|t| t.url).collect();
    for element in doc.select(&POSTS) {
        let Some(card) = embeds::card(element, base) else { continue };
        if seen.insert(card.url.clone()) {
            marks.posts.insert(element.id(), card);
        } else {
            repeated.push(element.id());
        }
    }
    // Boxes inside the text only, so a sidebar never becomes one.
    if let Some(root) = root.and_then(|id| doc.tree.get(id)).and_then(ElementRef::wrap) {
        for element in root.select(&BOXES).filter(|e| e.id() != root.id()) {
            let text = text_of(element);
            let linked: usize = element.select(&LINKS).map(|a| text_of(a).chars().count()).sum();
            let length = text.chars().count();
            let holds_a_post = element.descendants().any(|n| marks.posts.contains_key(&n.id()));
            let is_box = (20..=1500).contains(&length) && linked * 2 < length && element.select(&NOT_A_BOX).next().is_none() && !holds_a_post && !is_boilerplate(&text);
            // A box inside a box belongs to the outer one.
            if is_box && !element.ancestors().any(|a| marks.boxes.contains(&a.id())) {
                marks.boxes.insert(element.id());
            }
        }
    }
    for id in repeated {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
    marks
}

// ---------- Ads, prompts, widgets ----------

/// Removes ad, promo and widget elements by selector without taking journalism with them. The
/// selectors match fragments of class names, and two kinds of element match by accident: containers
/// (HotNews writes the article's slug into `<body class>`, so a story about a "sondaj" lost its whole
/// page) and links inside a sentence (Kanal D tags ordinary ones `content-related`).
pub fn strip<'a>(doc: &mut Html, selectors: impl Iterator<Item = &'a str>, bodies: &[NodeId], marks: &Marks) {
    let mut kept: HashSet<NodeId> = HashSet::new();
    for id in bodies {
        let Some(node) = doc.tree.get(*id) else { continue };
        let is_paywall = node.value().as_element().and_then(|e| e.attr("class")).is_some_and(|c| c.to_lowercase().contains("paywall"));
        if !is_paywall {
            kept.insert(*id);
            kept.extend(node.ancestors().map(|a| a.id()));
        }
    }
    let mut gone = Vec::new();
    for css in selectors {
        let Ok(junk) = Selector::parse(css) else { continue };
        for element in doc.select(&junk) {
            let id = element.id();
            if matches!(name_of(&element), "html" | "body") || kept.contains(&id) || marks.posts.contains_key(&id) || marks.boxes.contains(&id) {
                continue;
            }
            if !is_inside_a_sentence(element) && !wraps_a_post(element, marks) {
                gone.push(id);
            }
        }
    }
    for id in gone {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
}

/// A link or a span with prose around it.
fn is_inside_a_sentence(element: ElementRef) -> bool {
    const INLINE: [&str; 6] = ["a", "span", "strong", "em", "b", "i"];
    if !INLINE.contains(&name_of(&element)) {
        return false;
    }
    let linked = text_of(element).chars().count();
    let Some(block) = element.ancestors().filter_map(ElementRef::wrap).find(|e| !INLINE.contains(&name_of(e))) else { return false };
    if linked == 0 {
        return false;
    }
    if ["p", "li", "td"].contains(&name_of(&block)) {
        return text_of(block).chars().count().saturating_sub(linked) >= 20;
    }
    // Kanal D cuts paragraphs in two with an ad `<div>`, which leaves the rest of the sentence,
    // links included, straight in the article's container.
    let is_prose = |node: Option<NodeRef<Node>>| node.and_then(|n| n.value().as_text().map(|t| collapse_whitespace(t).chars().count())).is_some_and(|n| n >= 10);
    is_prose(element.prev_sibling()) || is_prose(element.next_sibling())
}

/// A "social" wrapper around a recognised post is the post itself.
fn wraps_a_post(element: ElementRef, marks: &Marks) -> bool {
    if marks.posts.is_empty() || !element.descendants().any(|n| marks.posts.contains_key(&n.id())) {
        return false;
    }
    let is_of_a_post = |node: &NodeRef<Node>| node.ancestors().any(|a| marks.posts.contains_key(&a.id()));
    let own: String = element.descendants().filter(|n| n.value().is_text() && !is_of_a_post(n)).filter_map(|n| n.value().as_text().map(|t| t.to_string())).collect();
    collapse_whitespace(&own).chars().count() < 80
}

// ---------- The walk ----------

const SECTION_BREAKS: [&str; 18] = [
    "video recomandate", "recomandari", "recomandate", "citeste si", "cititi si", "citeste mai mult", "articole similare", "te ar putea interesa",
    "mai multe stiri", "cele mai citite", "stiri similare", "vezi si", "alte stiri", "nu rata", "articole recomandate", "comentarii",
    "lasa un comentariu", "pe aceeasi tema",
];
const INLINE_TAGS: [&str; 21] = [
    "a", "abbr", "b", "bdi", "cite", "code", "del", "em", "font", "i", "mark", "q", "s", "small", "span", "strong", "sub", "sup", "time", "u", "br",
];

/// The blocks of a story's container, cleaned of cross-promotion.
pub fn read(root: ElementRef, marks: &Marks, base: &str) -> Vec<Block> {
    let mut walk = Walk { marks, base, out: Vec::new() };
    walk.children(root);
    let mut out = without_related_lists(walk.out);
    // Everything after a "recommended / read also" heading promotes other stories.
    if let Some(cut) = out.iter().position(|b| matches!(b, Block::Heading { text } if SECTION_BREAKS.iter().any(|s| fold(text).starts_with(s)))) {
        out.truncate(cut);
    }
    clean_blocks(out)
}

/// "Citiți și:" on a line of its own and the headlines listed right under it (Agerpres). Only that
/// list goes: elsewhere the story continues below it.
fn without_related_lists(blocks: Vec<Block>) -> Vec<Block> {
    let mut out = Vec::with_capacity(blocks.len());
    let mut is_in_list = false;
    for block in blocks {
        match &block {
            Block::Paragraph { text } if is_related_label(text) => {
                is_in_list = true;
                continue;
            }
            Block::ListItem { .. } if is_in_list => continue,
            _ => is_in_list = false,
        }
        out.push(block);
    }
    out
}

fn is_related_label(text: &str) -> bool {
    text.chars().count() < 40 && text.ends_with(':') && is_boilerplate(text)
}

/// A paragraph that is only a link, with a bullet at most.
fn is_bare_link(paragraph: ElementRef) -> bool {
    static LINK: LazyLock<Selector> = LazyLock::new(|| selector("a"));
    let linked: usize = paragraph.select(&LINK).map(|a| text_of(a).chars().count()).sum();
    linked > 0 && text_of(paragraph).chars().count() <= linked + 3
}

/// A subheading that is only a link names another story.
fn is_headline_link(heading: ElementRef, base: &str) -> bool {
    static LINK: LazyLock<Selector> = LazyLock::new(|| selector("a[href]"));
    let Some(link) = heading.select(&LINK).next() else { return false };
    let (own, whole) = (text_of(link), text_of(heading));
    let path = |url: &url::Url| url.path().to_string();
    let Some(page) = url::Url::parse(base).ok() else { return false };
    let leads_elsewhere = page.join(link.attr("href").unwrap_or_default()).is_ok_and(|target| target.has_host() && path(&target) != path(&page));
    own.split_whitespace().count() >= 4 && own.chars().count() + 3 >= whole.chars().count() && leads_elsewhere
}

fn is_noise(text: &str) -> bool {
    is_boilerplate(text) || is_orphan_filler(text)
}

struct Walk<'a> {
    marks: &'a Marks,
    base: &'a str,
    out: Vec<Block>,
}

impl Walk<'_> {
    fn children(&mut self, element: ElementRef) {
        // Text written straight into a container, without a `<p>` around it.
        let mut loose: Vec<NodeRef<Node>> = Vec::new();
        for node in element.children() {
            let Some(child) = ElementRef::wrap(node) else {
                if node.value().is_text() {
                    loose.push(node);
                }
                continue;
            };
            if INLINE_TAGS.contains(&name_of(&child)) && !self.holds_blocks(child) {
                loose.push(node);
                continue;
            }
            self.flush(&mut loose);
            self.element(child);
        }
        self.flush(&mut loose);
    }

    /// An inline wrapper (`<span><p>…`) that holds whole blocks.
    fn holds_blocks(&self, element: ElementRef) -> bool {
        const BLOCKS: [&str; 11] = ["p", "div", "ul", "ol", "table", "figure", "img", "blockquote", "h2", "h3", "h4"];
        element.descendants().skip(1).any(|n| n.value().as_element().is_some_and(|e| BLOCKS.contains(&e.name())) || self.is_marked(n.id()))
    }

    fn is_marked(&self, id: NodeId) -> bool {
        self.marks.posts.contains_key(&id) || self.marks.boxes.contains(&id)
    }

    fn element(&mut self, child: ElementRef) {
        static CAPTION: LazyLock<Selector> = LazyLock::new(|| selector("caption"));
        if let Some(card) = self.marks.posts.get(&child.id()) {
            self.out.push(card.block());
            return;
        }
        if self.marks.boxes.contains(&child.id()) {
            self.out.extend(information_box(child));
            return;
        }
        match name_of(&child) {
            // "Citește și:" and, each in its own paragraph, the headlines it leads to.
            "p" if matches!(self.out.last(), Some(Block::Paragraph { text }) if is_related_label(text)) && is_bare_link(child) => {}
            "p" => {
                self.pictures(child);
                let lines = lines_of(child.children(), self.marks);
                self.out.extend(text_blocks(&lines));
                self.posts_in(child);
            }
            // Up to eleven headlines of other stories in a row (Digi24, 2015).
            "h2" | "h3" | "h4" if is_headline_link(child, self.base) => {}
            "h2" | "h3" | "h4" => self.push(text_of(child), |text| Block::Heading { text }),
            "blockquote" => {
                self.push(text_of(child), |text| Block::Quote { text });
                self.posts_in(child);
            }
            "ul" | "ol" => {
                for item in child.children().filter_map(ElementRef::wrap).filter(|c| name_of(c) == "li") {
                    self.push(collapse_whitespace(&lines_of(item.children(), self.marks).join(" ")), |text| Block::ListItem { text });
                    self.posts_in(item);
                }
            }
            "img" => self.out.extend(picture(child, None, self.base)),
            "figure" => self.figure(child),
            "table" => {
                if let Some(caption) = child.select(&CAPTION).next() {
                    self.push(text_of(caption), |text| Block::Paragraph { text });
                }
                match table(child) {
                    Some(table) => self.out.push(table),
                    None => self.cells(child),
                }
            }
            "h1" | "caption" | "script" | "style" | "noscript" | "template" => {}
            // WordPress; Observator's pictures inside the text.
            _ if child.value().classes().any(|c| c == "wp-caption" || c == "article-image") => self.figure(child),
            _ => self.children(child),
        }
    }

    /// The cells of a table that only lays out the page, read as ordinary text.
    fn cells(&mut self, table: ElementRef) {
        static CELLS: LazyLock<Selector> = LazyLock::new(|| selector("td, th"));
        static INNER: LazyLock<Selector> = LazyLock::new(|| selector("table"));
        for cell in table.select(&CELLS).filter(|c| c.select(&INNER).next().is_none()) {
            self.children(cell);
        }
    }

    fn figure(&mut self, figure: ElementRef) {
        static CAPTIONS: LazyLock<Selector> = LazyLock::new(|| selector("figcaption, .wp-caption-text, .photo-caption"));
        static IMG: LazyLock<Selector> = LazyLock::new(|| selector("img"));
        static TABLE: LazyLock<Selector> = LazyLock::new(|| selector("table"));
        static PARAGRAPH: LazyLock<Selector> = LazyLock::new(|| selector("p"));
        let caption = figure.select(&CAPTIONS).next();
        let words = caption.map(|c| c.select(&PARAGRAPH).map(text_of).reduce(|all, next| format!("{all} {next}")).unwrap_or_else(|| text_of(c))).filter(|t| !t.is_empty());
        if figure.select(&TABLE).next().is_none() {
            if let Some(img) = figure.select(&IMG).next() {
                self.out.extend(picture(img, words, self.base));
                self.posts_in(figure);
                return;
            }
        }
        // A table, quote or post wrapped in `<figure>`. Without one, a caption alone says nothing.
        let before = self.out.len();
        for child in figure.children().filter_map(ElementRef::wrap).filter(|c| Some(c.id()) != caption.map(|c| c.id())) {
            self.element(child);
        }
        if self.out.len() > before {
            if let Some(words) = words {
                self.push(words, |text| Block::Paragraph { text });
            }
        }
    }

    fn pictures(&mut self, element: ElementRef) {
        static IMG: LazyLock<Selector> = LazyLock::new(|| selector("img"));
        self.out.extend(element.select(&IMG).filter_map(|img| picture(img, None, self.base)));
    }

    fn posts_in(&mut self, element: ElementRef) {
        self.out.extend(element.descendants().skip(1).filter_map(|n| self.marks.posts.get(&n.id())).map(EmbedCard::block));
    }

    fn push(&mut self, text: String, make: fn(String) -> Block) {
        if text.chars().count() > 1 && !is_noise(&text) {
            self.out.push(make(text));
        }
    }

    /// Loose text is kept only when it is prose of its own, not a stray label or a bare link.
    fn flush(&mut self, nodes: &mut Vec<NodeRef<Node>>) {
        let nodes = std::mem::take(nodes);
        let own: usize = nodes
            .iter()
            .map(|n| match (n.value(), ElementRef::wrap(*n)) {
                (Node::Text(t), _) => collapse_whitespace(t).chars().count(),
                (_, Some(e)) if name_of(&e) != "a" => text_of(e).chars().count(),
                _ => 0,
            })
            .sum();
        if own == 0 {
            return;
        }
        let mut blocks = text_blocks(&lines_of(nodes.into_iter(), self.marks));
        // An ad in the middle of a paragraph makes the browser's parser close it early; the rest of
        // the sentence lands here and is joined back.
        if let (Some(Block::Paragraph { text: start }), Some(Block::Paragraph { text: rest })) = (self.out.last_mut(), blocks.first()) {
            if continues(start, rest) {
                *start = format!("{start} {rest}");
                blocks.remove(0);
                self.out.extend(blocks);
                return;
            }
        }
        if own >= 60 {
            self.out.extend(blocks);
        }
    }
}

fn continues(start: &str, rest: &str) -> bool {
    let (Some(end), Some(next)) = (start.chars().last(), rest.chars().next()) else { return false };
    if ".!?:…;”\"»)".contains(end) {
        return false;
    }
    let is_an_amount = end.is_numeric() && ["lei", "euro", "dolari"].iter().any(|u| rest.to_lowercase().starts_with(u));
    !next.is_uppercase() || ",–-".contains(end) || is_an_amount
}

/// Text of sibling nodes split at `<br>`; an empty string marks a blank line (`<br><br>`).
fn lines_of<'a>(nodes: impl Iterator<Item = NodeRef<'a, Node>>, marks: &Marks) -> Vec<String> {
    fn visit(node: NodeRef<Node>, marks: &Marks, lines: &mut Vec<String>) {
        match node.value() {
            Node::Text(t) => lines.last_mut().unwrap().push_str(t),
            Node::Element(e) if e.name() == "br" => lines.push(String::new()),
            Node::Element(e) if ["script", "style"].contains(&e.name()) || marks.posts.contains_key(&node.id()) || marks.boxes.contains(&node.id()) => {}
            Node::Element(_) => node.children().for_each(|c| visit(c, marks, lines)),
            _ => {}
        }
    }
    let mut lines = vec![String::new()];
    nodes.for_each(|n| visit(n, marks, &mut lines));
    lines.iter().map(|l| collapse_whitespace(l)).collect()
}

/// Blank lines separate paragraphs, bulleted or numbered lines are list items, and any other single
/// `<br>` is a soft wrap (Agerpres puts the whole story in one `<p>`).
fn text_blocks(lines: &[String]) -> Vec<Block> {
    static DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[–-]\s+\S").unwrap());
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,2}[.)]\s+\S").unwrap());
    static BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[*•●▪■➤]\s*").unwrap());
    static BULLET_OR_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[*•●▪■➤–-]\s*").unwrap());
    fn close(paragraph: &mut Vec<&str>, out: &mut Vec<Block>) {
        let lines = std::mem::take(paragraph);
        if crate::staff_line::staff_of(&lines).is_some() {
            return;
        }
        let text = lines.join(" ");
        if text.chars().count() > 1 && (is_related_label(&text) || !is_noise(&text)) {
            out.push(Block::Paragraph { text });
        }
    }
    let is_dashed = lines.iter().filter(|l| l.chars().count() <= 160 && DASH.is_match(l)).count() >= 2;
    let is_numbered = lines.iter().filter(|l| NUMBER.is_match(l)).count() >= 2;
    let bullet = if is_dashed { &BULLET_OR_DASH } else { &BULLET };
    let (mut out, mut paragraph) = (Vec::new(), Vec::new());
    for line in lines {
        let after_bullet = if lines.len() > 1 { bullet.find(line).map(|m| &line[m.end()..]).filter(|r| !r.is_empty()) } else { None };
        if line.is_empty() {
            close(&mut paragraph, &mut out);
        } else if let Some(item) = after_bullet {
            close(&mut paragraph, &mut out);
            if item.chars().count() > 1 && !is_noise(item) {
                out.push(Block::ListItem { text: item.to_string() });
            }
        } else if is_numbered && NUMBER.is_match(line) {
            close(&mut paragraph, &mut out);
            out.push(Block::ListItem { text: line.clone() });
        } else {
            paragraph.push(line);
        }
    }
    close(&mut paragraph, &mut out);
    out
}

/// The photo an `<img>` shows, when it is one and not a badge, an avatar or a tracking pixel.
pub fn picture(img: ElementRef, caption: Option<String>, base: &str) -> Option<Block> {
    let url = url::Url::parse(base).ok()?.join(crate::picture::of_element(img)?.trim()).ok()?.to_string();
    let size = |name: &str| img.value().attr(name).and_then(|w| w.trim().parse::<u32>().ok());
    let mut attributes: Vec<&str> = ["class", "id", "alt"].iter().filter_map(|a| img.value().attr(a)).collect();
    if let Some(parent) = img.parent().and_then(ElementRef::wrap) {
        attributes.extend(["class", "id"].iter().filter_map(|a| parent.value().attr(a)));
    }
    is_editorial_image(&url, size("width"), size("height"), &attributes).then(|| Block::Image { url, caption: caption.filter(|c| !c.is_empty()) })
}

// ---------- Information boxes ----------

/// An official box ("Ce trebuie să știi", emergency numbers, key figures).
fn information_box(element: ElementRef) -> Option<Block> {
    static TITLE: LazyLock<Selector> = LazyLock::new(|| selector("h2, h3, h4, h5, strong:first-child"));
    static PARTS: LazyLock<Selector> = LazyLock::new(|| selector("p, li, h2, h3, h4, h5"));
    let title = element.select(&TITLE).next().map(text_of).filter(|t| (2..=120).contains(&t.chars().count()));
    let none = Marks::default();
    let mut texts: Vec<String> = element.select(&PARTS).flat_map(|p| lines_of(p.children(), &none)).collect();
    if texts.is_empty() {
        texts = lines_of(element.children(), &none);
    }
    let mut lines: Vec<String> = Vec::new();
    for text in texts {
        if text.chars().count() <= 1 || Some(&text) == title.as_ref() || lines.contains(&text) {
            continue;
        }
        // "**Titlu:** restul frazei" in one paragraph: the title is not said twice.
        let rest = title.as_deref().and_then(|t| text.strip_prefix(t)).unwrap_or(&text);
        lines.extend(clean_text(rest));
    }
    (!lines.is_empty()).then_some(Block::Callout { title, lines })
}

// ---------- Tables ----------

const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 12;

/// The rows of a data table. None for one that only lays out the page (one column, one row, other
/// tables inside, whole paragraphs in its cells).
fn table(element: ElementRef) -> Option<Block> {
    static INNER: LazyLock<Selector> = LazyLock::new(|| selector("table"));
    static ROWS: LazyLock<Selector> = LazyLock::new(|| selector("tr"));
    if element.select(&INNER).next().is_some() {
        return None;
    }
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut is_head = Vec::new();
    // Column → (text, rows it still covers) of a `rowspan` cell from above.
    let mut carried: HashMap<usize, (String, usize)> = HashMap::new();
    for row in element.select(&ROWS).take(MAX_ROWS) {
        let cells: Vec<ElementRef> = row.children().filter_map(ElementRef::wrap).filter(|c| ["td", "th"].contains(&name_of(c))).collect();
        let mut values: Vec<String> = Vec::new();
        let fill = |values: &mut Vec<String>, carried: &mut HashMap<usize, (String, usize)>| {
            while values.len() < MAX_COLUMNS {
                let Some(above) = carried.get_mut(&values.len()).filter(|a| a.1 > 0) else { break };
                above.1 -= 1;
                values.push(above.0.clone());
            }
        };
        for cell in &cells {
            fill(&mut values, &mut carried);
            let span = |name: &str| cell.value().attr(name).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).max(1);
            let (text, down, across) = (text_of(*cell), span("rowspan"), span("colspan").min(MAX_COLUMNS));
            for offset in 0..across {
                if values.len() >= MAX_COLUMNS {
                    break;
                }
                let value = if offset == 0 { text.clone() } else { String::new() };
                if down > 1 {
                    carried.insert(values.len(), (value.clone(), down - 1));
                }
                values.push(value);
            }
        }
        fill(&mut values, &mut carried);
        if values.iter().any(|v| !v.is_empty()) {
            rows.push(values);
            is_head.push(is_header(&cells));
        }
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    // Real data is made of short cells.
    if width < 2 || rows.len() < 2 || rows.iter().flatten().any(|v| v.chars().count() > 400) {
        return None;
    }
    rows.iter_mut().for_each(|r| r.resize(width, String::new()));
    // Columns that are empty everywhere only keep a distance.
    let columns: Vec<usize> = (0..width).filter(|&c| rows.iter().any(|r| !r[c].is_empty())).collect();
    if columns.len() < 2 {
        return None;
    }
    let mut rows: Vec<Vec<String>> = rows.iter().map(|r| columns.iter().map(|&c| r[c].clone()).collect()).collect();
    let headers = if is_head[0] { rows.remove(0) } else { Vec::new() };
    Some(Block::Table { headers, rows })
}

/// A row of `<th>`, inside `<thead>`, or with every cell in bold.
fn is_header(cells: &[ElementRef]) -> bool {
    static BOLD: LazyLock<Selector> = LazyLock::new(|| selector("strong, b"));
    let Some(first) = cells.first() else { return false };
    let is_in_head = first.ancestors().filter_map(ElementRef::wrap).take(2).any(|e| name_of(&e) == "thead");
    let is_bold = |cell: &ElementRef| {
        let text = text_of(*cell);
        let mut bold = cell.select(&BOLD);
        !text.is_empty() && bold.next().is_some_and(|b| text_of(b) == text)
    };
    is_in_head || cells.iter().all(|c| name_of(c) == "th") || cells.iter().all(is_bold)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(inner: &str) -> Vec<Block> {
        let mut doc = Html::parse_document(&format!("<body><div id=\"b\">{inner}</div></body>"));
        let body = selector("#b");
        let root = doc.select(&body).next().map(|e| e.id());
        let marks = mark(&mut doc, root, None, "https://a.ro/x.html");
        strip(&mut doc, ["iframe", "aside", "[class*=social]", "[class*=related]"].into_iter(), &root.into_iter().collect::<Vec<_>>(), &marks);
        let root = doc.select(&body).next().unwrap();
        read(root, &marks, "https://a.ro/x.html")
    }

    fn text(t: &str) -> Block {
        Block::Paragraph { text: t.into() }
    }

    #[test]
    fn text_outside_a_paragraph_is_kept_and_joined_back() {
        // `<figure>` inside `<p>` makes the parser close the paragraph: the sentence continues loose.
        let found = blocks("<p>Clipul explica pe larg cum pot fi codificate mesajele, gratuit, cu o tehnica</p><div class=ad></div>numita criptare, spune <em>Snowden</em> in inregistrarea lui.");
        assert_eq!(found, [text("Clipul explica pe larg cum pot fi codificate mesajele, gratuit, cu o tehnica numita criptare, spune Snowden in inregistrarea lui.")]);
        let long = "Folosind aceasta tehnica veti putea permite oricui din lume sa va trimita mesaje pe care doar voi le puteti deschide.";
        assert_eq!(blocks(&format!("<p>O propozitie intreaga, cu punct la capat.</p><p><figure><img src=\"https://a.ro/img/poza.jpg\"></figure>{long}</p>")).last(), Some(&text(long)));
        assert!(blocks("Etichetă <a href=x>un titlu cu mult mai lung decât eticheta de lângă el, care duce la altă știre</a>").is_empty());
    }

    #[test]
    fn lines_make_paragraphs_and_lists() {
        assert_eq!(
            blocks("<p>Programul zilei este următorul:<br>- ora 10, ședința<br>- ora 12, votul<br><br>Urmează conferința<br>de presă a premierului.</p>"),
            [
                text("Programul zilei este următorul:"),
                Block::ListItem { text: "ora 10, ședința".into() },
                Block::ListItem { text: "ora 12, votul".into() },
                text("Urmează conferința de presă a premierului."),
            ]
        );
        assert_eq!(blocks("<p>- un singur rând cu liniuță rămâne cum este scris</p>"), [text("- un singur rând cu liniuță rămâne cum este scris")]);
        let links = "<p><strong>Citeşte şi:</strong></p><p>&nbsp;</p><p><a href=/a>USR: vizitele erau suspendate</a></p><p>* <a href=/b>Iohannis - mesaj către români</a></p>";
        let story = "<p>Povestea merge mai departe, <a href=/c>cu o legătură</a>.</p>";
        assert_eq!(blocks(&format!("{links}{story}")), [text("Povestea merge mai departe, cu o legătură.")]);
        assert_eq!(blocks("<p><a href=/a>O propoziție întreagă care este legătură.</a></p>"), [text("O propoziție întreagă care este legătură.")]);
        // Agerpres lists other headlines under "Citiți și:", then the story goes on.
        assert_eq!(blocks("<p>Citiți și:</p><ul><li>Un titlu de altundeva</li></ul><p>Povestea merge mai departe aici.</p>"), [text("Povestea merge mai departe aici.")]);
    }

    #[test]
    fn a_story_about_whatsapp_keeps_its_short_paragraph() {
        assert_eq!(blocks("<p>WhatsApp introduce mesaje care dispar.</p><p>Urmărește-ne pe WhatsApp</p>"), [text("WhatsApp introduce mesaje care dispar.")]);
    }

    #[test]
    fn a_picture_takes_the_words_under_it() {
        let picture = |caption: &str| Block::Image { url: "https://a.ro/img/poza.jpg?w=800".into(), caption: Some(caption.into()) };
        let story = "<p>Povestea merge mai departe aici.</p>";
        // Observator's own markup.
        let observator = r#"<div class="article-image"><div class="controller"><div class="thumb"><img src="https://a.ro/img/poza.jpg?w=800" width="800" height="600"></div><div class="photo-caption"><p>O nuntă în Kazahstan</p><p class="photo-credits">Instagram/yuri</p></div></div></div>"#;
        assert_eq!(blocks(&format!("{observator}{story}")), [picture("O nuntă în Kazahstan Instagram/yuri"), text("Povestea merge mai departe aici.")]);
        let figure = r#"<figure><img src="https://a.ro/img/poza.jpg?w=800"><figcaption>Piața Victoriei</figcaption></figure>"#;
        assert_eq!(blocks(&format!("{figure}{story}")), [picture("Piața Victoriei"), text("Povestea merge mai departe aici.")]);
    }

    #[test]
    fn tables_keep_rows_spans_and_headers() {
        let found = blocks("<table><tr><th>Județ</th><th>Cazuri</th><th></th></tr><tr><td rowspan=2>Cluj</td><td>12</td><td></td></tr><tr><td>15</td><td></td></tr></table>");
        let row = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        assert_eq!(found, [Block::Table { headers: row("Județ", "Cazuri"), rows: vec![row("Cluj", "12"), row("Cluj", "15")] }]);
        // One that only lays out the page is read as text.
        assert_eq!(blocks("<table><tr><td><p>Un paragraf întreg pus într-un tabel.</p></td></tr></table>"), [text("Un paragraf întreg pus într-un tabel.")]);
    }

    #[test]
    fn boxes_and_posts_survive_the_junk_pass() {
        let found = blocks(
            "<aside class=\"info-box\"><h3>Ce trebuie să știi</h3><p>Numărul unic de urgență este 112.</p></aside>\
             <div class=\"social-embed\"><blockquote class=\"twitter-tweet\"><p>Un mesaj public</p>&mdash; Nume (@nume) <a href=\"https://twitter.com/nume/status/123\">10 mai</a></blockquote></div>\
             <aside class=\"related\"><p>Altă știre de pe site, cu un titlu lung.</p></aside>",
        );
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0], Block::Callout { title: Some("Ce trebuie să știi".into()), lines: vec!["Numărul unic de urgență este 112.".into()] });
        assert!(matches!(&found[1], Block::EmbedCard { title, excerpt, url, .. } if title == "Nume (@nume)" && excerpt == "Un mesaj public" && url == "https://twitter.com/nume/status/123"));
    }

    #[test]
    fn a_link_in_a_sentence_is_not_a_related_story() {
        let found = blocks("<p>Ministrul <a class=\"content-related\" href=/x>Ion Pop</a> a anunțat astăzi noile măsuri.</p><div class=related><a href=y>Alt titlu</a></div>");
        assert_eq!(found, [text("Ministrul Ion Pop a anunțat astăzi noile măsuri.")]);
    }
}
