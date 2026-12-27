//! Reader View text cleanup after the DOM walk: Romanian cross-promo ("Citește și:", "Vezi și:"),
//! WhatsApp / Google News / newsletter / app prompts, polls, tag lines, copyright footers and
//! orphan navigation leftovers, plus editorial-image filtering. Every rule is deliberately
//! narrow: a paragraph is dropped only when it *starts* with a related-link marker, is a short
//! call to action that names a channel, or is one of a small set of filler words on its own.
//! Short editorial lines (Q&A, quotes, list items, subheadings, "Sursa: Reuters") are kept.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::image_identity;
use crate::model::Block;
use crate::text::{collapse_whitespace, fold, plain_text};

const RELATED_PREFIXES: &[&str] = &[
    "citeste si", "cititi si", "citeste si despre", "citeste mai mult", "citeste mai multe", "vezi si", "vezi aici", "recomandari", "recomandarea noastra",
    "articole similare", "articole recomandate", "alte stiri", "mai mult despre", "nu rata", "te ar putea interesa",
    "s ar putea sa te intereseze", "afla mai multe", "stiri similare", "pe aceeasi tema", "legaturi utile", "adauga ne ca sursa", "adauga ca sursa",
    "setarile tale privind cookie",
];
const PROMO_CHANNELS: &[&str] = &[
    "google news", "google discover", "whatsapp", "telegram", "newsletter", "aplicatia", "aplicatie", "facebook", "instagram", "tiktok", "youtube", "canalul",
    "canal", "notificari", "podcast",
];
const PROMO_VERBS: &[&str] = &[
    "urmareste", "urmariti", "urmareste ne", "aboneaza", "abonati", "abonare", "alatura", "intra pe", "intra in", "descarca", "click",
    "apasa", "da follow", "fii la curent", "afla primul", "afla primii", "afla rapid", "comunitatea", "instaleaza", "activeaza",
    "inscrie te", "te poti abona",
];
const SELF_REFERENCES: &[&str] = &[
    "ne", "noastra", "nostru", "noastre", "nostri", "digi24", "protv", "pro tv", "observator", "hotnews", "kanal d", "kanald", "agerpres",
    "antena",
];
const SHORT_PREFIXES: &[&str] = &[
    "sursa foto", "foto sursa", "foto shutterstock", "foto: shutterstock", "foto profimedia", "foto inquam", "click aici", "loading",
    "publicitate", "continut sponsorizat", "articol sponsorizat", "material publicitar", "advertorial", "galerie foto", "vezi galeria",
    "vezi toate fotografiile", "vezi foto", "vezi video", "etichete", "tag uri", "taguri", "tags", "cuvinte cheie", "lasa un comentariu",
    "adauga un comentariu", "scrie un comentariu", "comentarii", "comenteaza", "distribuie", "editor",
];
const FOOTER_MARKERS: &[&str] = &[
    "toate drepturile rezervate", "all rights reserved", "copyright", "preluarea integrala", "reproducerea integrala",
    "este interzisa preluarea", "fara acordul scris", "fara acordul prealabil", "orice reproducere",
    "retransmisia integrala",
];
const FILLER_WORDS: &[&str] = &[
    "foto", "video", "foto video", "video foto", "galerie", "galerie foto", "distribuie", "share", "sursa", "sursa foto", "publicitate",
    "reclama", "sondaj", "comentarii", "comenteaza", "tweet", "print", "printeaza", "trimite", "email", "e mail", "abonare",
    "aboneaza te", "citeste", "citeste si", "vezi", "vezi si", "update", "loading", "se incarca", "advertorial", "continut sponsorizat",
    "foto galerie", "playlist", "urmatorul articol", "articolul anterior", "inapoi", "mai mult", "mai multe", "detalii", "facebook",
    "twitter", "whatsapp", "telegram", "x", "linkedin", "copiaza link", "copiaza linkul", "profimedia", "shutterstock", "inquam photos", "getty images",
    "hepta",
];

static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:(?i:foto|video|galerie foto)\s*[:|/]|(?:FOTO|VIDEO)(?:\s|$))").unwrap());
static PROMO_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)([.!?…”"»)])\s+(?:cite[șşs]te\s+[șşs]i|vezi\s+[șşs]i|nu\s+rata|mai\s+mult\s+despre|urm[ăa]re[șşs]te-ne|abonea[zț]ă-te|aboneaz[ăa]-te|descarc[ăa]\s+aplica[țţt]ia)\b.*$"#,
    )
    .unwrap()
});
static CAPTION_BRACKET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[\s*(?:sursa|sursă|foto|credit)[^\]]*\]").unwrap());
static CAPTION_PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(\s*(?:sursa foto|sursă foto|foto)\s*:[^)]*\)").unwrap());
static CAPTION_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)\s*(?:sursa|sursă)\s+foto\s*:.*$").unwrap());

fn starts_with_word(folded: &str, prefix: &str) -> bool {
    folded == prefix || folded.starts_with(&format!("{prefix} "))
}

fn contains_word_prefix(folded: &str, word: &str) -> bool {
    format!(" {folded}").contains(&format!(" {word}"))
}

fn contains_word(folded: &str, word: &str) -> bool {
    format!(" {folded} ").contains(&format!(" {word} "))
}

/// Cross-promo, audience prompts, polls, tags, comment placeholders and footers.
pub fn is_boilerplate(text: &str) -> bool {
    let f = fold(text);
    if f.is_empty() {
        return true;
    }
    let len = f.chars().count();
    if RELATED_PREFIXES.iter().any(|p| starts_with_word(&f, p)) {
        return len < 400;
    }
    if len < 220 && PROMO_CHANNELS.iter().any(|c| contains_word_prefix(&f, c)) {
        let opens_with_call = PROMO_VERBS.iter().any(|v| starts_with_word(&f, v));
        let self_ref = SELF_REFERENCES.iter().any(|w| contains_word(&f, w));
        if opens_with_call || (self_ref && PROMO_VERBS.iter().any(|v| f.contains(v))) {
            return true;
        }
    }
    if len < 140 && SHORT_PREFIXES.iter().any(|p| starts_with_word(&f, p)) {
        return true;
    }
    if len < 140 && LABEL.is_match(text) {
        return true;
    }
    if len < 400 && (text.trim().starts_with('©') || FOOTER_MARKERS.iter().any(|m| f.contains(m))) {
        return true;
    }
    false
}

/// A standalone 1–3 word navigation leftover ("FOTO", "VIDEO", "Distribuie", "Sursa:").
pub fn is_orphan_filler(text: &str) -> bool {
    let f = fold(text);
    f.split(' ').count() <= 3 && FILLER_WORDS.contains(&f.as_str())
}

/// Cuts a "Citește și: …" / "Urmărește-ne pe Google News" tail glued after the last sentence.
fn strip_promo_tail(text: &str) -> String {
    let Some(m) = PROMO_TAIL.captures(text) else { return text.to_string() };
    let whole = m.get(0).unwrap();
    let kept = format!("{}{}", &text[..whole.start()], &m[1]);
    // Only trim when a real paragraph remains.
    if kept.chars().count() >= 40 {
        kept
    } else {
        text.to_string()
    }
}

/// The paragraph with any promo tail removed, or None when the whole line is boilerplate.
pub fn clean_text(text: &str) -> Option<String> {
    let trimmed = collapse_whitespace(text);
    // Trim a promo tail first, so "…a declarat el. Urmărește-ne pe Google News" keeps its sentence.
    let stripped = strip_promo_tail(&trimmed);
    let is_text = stripped.chars().count() > 1 && !is_boilerplate(&stripped) && !is_orphan_filler(&stripped) && crate::staff_line::staff(&stripped).is_none();
    is_text.then_some(stripped)
}

/// Caption without "[Sursa: …]" / "Sursa foto: …" duplicate credits; None when nothing remains.
pub fn clean_caption(caption: Option<&str>) -> Option<String> {
    let mut c = caption?.to_string();
    c = CAPTION_BRACKET.replace_all(&c, "").into_owned();
    c = CAPTION_PAREN.replace_all(&c, "").into_owned();
    c = CAPTION_TAIL.replace_all(&c, "").into_owned();
    let c = collapse_whitespace(&c);
    if c.chars().count() <= 1 || is_orphan_filler(&c) {
        return None;
    }
    // "G4Media" or "Digi24" under a photo names the outlet, not the picture.
    if c.chars().count() < 25 && crate::author::is_desk(&c) {
        return None;
    }
    let f = fold(&c);
    if f.starts_with("sursa foto") || (f.starts_with("foto ") && f.chars().count() < 40) {
        return None;
    }
    Some(c)
}

/// Cleans the extracted blocks in order. Never reorders; only drops, trims or joins.
pub fn clean_blocks(blocks: Vec<Block>) -> Vec<Block> {
    let blocks = with_credits(blocks);
    // A table of contents repeats the headings of the story as a list.
    let headings: HashSet<String> = blocks.iter().filter_map(|b| if let Block::Heading { text } = b { Some(fold(text)) } else { None }).collect();
    let mut out = Vec::with_capacity(blocks.len());
    let mut seen: Vec<String> = Vec::new();
    for block in blocks {
        match block {
            Block::Paragraph { text } => out.extend(clean_text(&text).map(|text| Block::Paragraph { text })),
            Block::ListItem { text } if headings.contains(&fold(&text)) => {}
            Block::ListItem { text } => out.extend(clean_text(&text).map(|text| Block::ListItem { text })),
            Block::Quote { text } => out.extend(clean_text(&text).map(|text| Block::Quote { text })),
            Block::Heading { text } => {
                if !is_boilerplate(&text) && !is_orphan_filler(&text) {
                    out.push(Block::Heading { text });
                }
            }
            Block::Image { url, caption } => {
                // The same photo is often repeated (lazy-load placeholder + real tag).
                if seen.iter().any(|s| image_identity::same(s, &url)) {
                    continue;
                }
                seen.push(url.clone());
                out.push(Block::Image { url, caption: clean_caption(caption.as_deref()) });
            }
            Block::Table { .. } | Block::Callout { .. } | Block::EmbedCard { .. } => out.push(block),
        }
    }
    without_repeats(out)
}

/// A photo credit written as a paragraph of its own ("Zürich. Sursa foto: arhivă personală") belongs
/// to the picture above it; without a picture it is a broken caption and goes.
fn with_credits(blocks: Vec<Block>) -> Vec<Block> {
    static CREDIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:surs[aă]\s+foto|foto|credit foto)\s*:\s*[^:]{2,80}$").unwrap());
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for block in blocks {
        match (&block, out.last_mut()) {
            (Block::Paragraph { text }, last) if text.chars().count() <= 220 && CREDIT.is_match(text) => {
                if let Some(Block::Image { caption: caption @ None, .. }) = last {
                    *caption = clean_caption(Some(text));
                }
            }
            _ => out.push(block),
        }
    }
    out
}

/// The lead is often the first sentence of the text again, sometimes with a credit added: the longer
/// of the two stays. Also drops a paragraph repeated right after itself.
fn without_repeats(mut blocks: Vec<Block>) -> Vec<Block> {
    if repeats_the_start(&blocks) {
        blocks.remove(0);
    }
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for block in blocks {
        if let Block::Paragraph { text } = &block {
            let count = out.len();
            // Key points or a photo may stand between the lead and its repetition.
            let places = [count.checked_sub(1), (2..=4).contains(&count).then_some(0)];
            let earlier = places.into_iter().flatten().find(|&i| matches!(&out[i], Block::Paragraph { text: t } if is_repeat(t, text)));
            if let Some(i) = earlier {
                if let Block::Paragraph { text: t } = &out[i] {
                    if text.chars().count() > t.chars().count() {
                        out[i] = block;
                    }
                }
                continue;
            }
        }
        out.push(block);
    }
    out
}

/// Whether the lead is the first paragraphs of the text run together (Digi24).
fn repeats_the_start(blocks: &[Block]) -> bool {
    let Some(Block::Paragraph { text: lead }) = blocks.first() else { return false };
    let lead = fold(lead);
    let (mut rest, mut count) = (lead.as_str(), 0);
    for block in &blocks[1..] {
        let Block::Paragraph { text } = block else { break };
        let Some(after) = rest.strip_prefix(fold(text).as_str()) else { break };
        rest = after.trim_start();
        count += 1;
        if rest.is_empty() {
            return count > 1;
        }
    }
    false
}

fn is_repeat(a: &str, b: &str) -> bool {
    let (a, b) = (fold(a), fold(b));
    let (first, second): (Vec<&str>, Vec<&str>) = (a.split(' ').collect(), b.split(' ').collect());
    let (short, long) = if first.len() <= second.len() { (&first, &second) } else { (&second, &first) };
    if short.len() < 6 {
        return first == second;
    }
    let words: HashSet<&str> = long.iter().copied().collect();
    // "La Cluj vor fi 12 grade" after "La Iași vor fi 9 grade": same sentence, another fact.
    if short.iter().any(|w| w.contains(char::is_numeric) && !words.contains(w)) {
        return false;
    }
    let shared = short.iter().filter(|w| words.contains(*w)).count();
    // Nearly every word of the shorter one, and no long new text in the longer one.
    shared as f64 >= short.len() as f64 * 0.9 && long.len() as f64 <= short.len() as f64 * 1.5 + 4.0
}

/// Agerpres signs its texts inside the last paragraph: "… AGERPRES/(AS - redactor: …)".
pub fn without_agency_credit(blocks: Vec<Block>) -> Vec<Block> {
    static CREDIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\(?AGERPRES\s*[/,]?\s*\((?:[^()]|\([^()]*\))*\)?\s*$").unwrap());
    let cut = |block: Block| match block {
        Block::Paragraph { text } => {
            let kept = CREDIT.find(&text).map_or(text.as_str(), |m| &text[..m.start()]);
            (kept.chars().count() > 1).then(|| Block::Paragraph { text: kept.to_string() })
        }
        other => Some(other),
    };
    blocks.into_iter().filter_map(cut).collect()
}

// ---------- Editorial image filter ----------

const BLOCKED_TOKENS: &[&str] = &[
    "avatar", "avatars", "gravatar", "author", "authors", "autor", "autori", "profile", "profil", "pixel", "tracking", "tracker", "beacon",
    "spacer", "blank", "transparent", "placeholder", "lazy", "share", "sharing", "social", "facebook", "fb", "twitter", "whatsapp",
    "telegram", "instagram", "tiktok", "linkedin", "pinterest", "youtube", "googlenews", "gnews", "appstore", "googleplay", "playstore",
    "badge", "badges", "banner", "banners", "promo", "promotion", "sponsor", "sponsored", "advert", "ads", "adserver", "emoji", "emojis",
    "icon", "icons", "favicon", "logo", "logos", "sprite", "button", "btn", "1x1", "newsletter",
];
const BLOCKED_ATTRIBUTE_WORDS: &[&str] = &[
    "avatar", "author", "autor", "gravatar", "emoji", "icon", "logo", "share", "social", "badge", "banner", "promo", "sponsor", "pixel",
    "tracking", "newsletter",
];

/// Rejects images that are not editorial photos: tracking pixels, author avatars, social share
/// icons, logos, badges and promo banners. `attributes` are the `class`/`id`/`alt` of the image
/// and its wrapper; `width`/`height` the declared size, if any.
pub fn is_editorial_image(url: &str, width: Option<u32>, height: Option<u32>, attributes: &[&str]) -> bool {
    let lower = url.to_lowercase();
    if lower.starts_with("data:") || crate::hygiene::is_promo_image(url) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(url) else { return false };
    let path = parsed.path().to_lowercase();
    if [".svg", ".gif", ".ico"].iter().any(|e| path.ends_with(e)) {
        return false;
    }
    // Photos received over WhatsApp keep the app's file name ("WhatsApp-Image-2025-09-08…").
    let name = path.replace("whatsapp-image", "photo");
    let tokens: HashSet<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    if BLOCKED_TOKENS.iter().any(|t| tokens.contains(t)) {
        return false;
    }
    if lower.contains("gravatar.com") || lower.contains("/wp-content/plugins/") {
        return false;
    }
    let query = |names: &[&str]| parsed.query_pairs().find(|(k, _)| names.contains(&k.to_lowercase().as_str())).and_then(|(_, v)| v.parse::<u32>().ok());
    if width.or_else(|| query(&["w", "width", "resize_w"])).is_some_and(|w| w < 200) {
        return false;
    }
    if height.or_else(|| query(&["h", "height", "resize_h"])).is_some_and(|h| h < 100) {
        return false;
    }
    let attrs = attributes.join(" ").to_lowercase();
    !BLOCKED_ATTRIBUTE_WORDS.iter().any(|w| attrs.contains(w))
}

/// Plain text of an HTML fragment (used by callers cleaning raw snippets).
pub fn snippet_text(html: &str) -> String {
    plain_text(html)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: &str) -> Block {
        Block::Paragraph { text: t.into() }
    }

    #[test]
    fn cross_promo_prompts_polls_and_footers_are_removed_but_editorial_lines_kept() {
        let blocks = vec![
            p("Premierul a declarat că bugetul va fi adoptat până la sfârșitul anului, după negocieri cu coaliția."),
            p("Citește și: Cum se schimbă pensiile din ianuarie"),
            p("Urmărește-ne pe Google News pentru cele mai noi știri"),
            p("Intră în comunitatea noastră de WhatsApp"),
            p("Abonează-te la newsletter-ul HotNews"),
            p("FOTO"),
            p("Distribuie"),
            p("© 2026 Digi24. Toate drepturile rezervate."),
            p("Sursa foto: Inquam Photos"),
            p("Vezi și: alte știri"),
            p("— Cum ați primit vestea? — Cu surprindere."),
            p("Sursa: Reuters"),
            p("Poliția a deschis un dosar penal pentru ultraj în urma incidentului de ieri. Citește și: Ce spune ministrul de interne despre cazul de la Cluj"),
            p("Mesajul a fost trimis pe WhatsApp de către martor, a spus polițistul pentru presă."),
        ];
        let out: Vec<String> = clean_blocks(blocks).into_iter().filter_map(|b| b.text().map(str::to_string)).collect();
        assert_eq!(out.len(), 5, "{out:#?}");
        assert!(out[0].starts_with("Premierul"));
        assert_eq!(out[1], "— Cum ați primit vestea? — Cu surprindere.");
        assert_eq!(out[2], "Sursa: Reuters");
        assert_eq!(out[3], "Poliția a deschis un dosar penal pentru ultraj în urma incidentului de ieri.", "promo tail trimmed, sentence kept");
        assert!(out[4].contains("WhatsApp"), "a story that merely mentions WhatsApp stays");
    }

    #[test]
    fn a_lead_made_of_the_first_two_paragraphs_is_shown_once() {
        let (one, two, three) = ("Suveranul pontif s-a rugat pentru cei bolnavi.", "O imagine îl arată pe Papa pe o stradă pustie.", "Slujbele au fost anulate.");
        let lead = format!("{one} {two}");
        assert_eq!(clean_blocks(vec![p(&lead), p(one), p(two), p(three)]), [p(one), p(two), p(three)]);
        assert_eq!(clean_blocks(vec![p(&lead), p(one), p(three)]).len(), 3, "the lead says more than what follows");
    }

    #[test]
    fn captions_lose_duplicate_credits_and_images_are_deduplicated() {
        let blocks = vec![
            Block::Image { url: "https://x.ro/a.jpg?w=1".into(), caption: Some("Primarul [Sursa foto: Inquam] la ceremonie".into()) },
            Block::Image { url: "https://x.ro/a.jpg?w=2".into(), caption: None },
            Block::Image { url: "https://x.ro/b.jpg".into(), caption: Some("Sursa foto: Shutterstock".into()) },
        ];
        let out = clean_blocks(blocks);
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[0], Block::Image { caption: Some(c), .. } if c == "Primarul la ceremonie"));
        assert!(matches!(&out[1], Block::Image { caption: None, .. }));
    }

    #[test]
    fn only_editorial_photos_pass_the_image_filter() {
        assert!(is_editorial_image("https://cdn.digi24.ro/2026/12/15/photo.jpg?w=900", None, None, &[]));
        for bad in [
            "https://x.ro/avatars/ion.jpg",
            "https://x.ro/share/facebook.png",
            "https://x.ro/pixel.png",
            "https://x.ro/a.svg",
            "https://x.ro/banner-promo.jpg",
            "https://x.ro/photo.jpg?w=60",
        ] {
            assert!(!is_editorial_image(bad, None, None, &[]), "{bad}");
        }
        assert!(!is_editorial_image("https://x.ro/photo.jpg", Some(120), None, &[]));
        assert!(!is_editorial_image("https://x.ro/photo.jpg", None, None, &["author-photo"]));
    }
}
