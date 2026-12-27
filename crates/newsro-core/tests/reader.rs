//! What a live check of real pages found wrong in the Reader (markup copied from those pages), shared
//! with the macOS app's tests.

use newsro_core::cleanup::{clean_blocks, clean_text};
use newsro_core::dates::parse_romanian_date;
use newsro_core::extract::extract_article;
use newsro_core::model::{ExtractedArticle, ExtractionMethod};
use newsro_core::Block;

const ONE: &str = "Guvernul a aprobat sâmbătă noul pachet de măsuri fiscale, după o ședință care a durat aproape opt ore, au declarat surse oficiale.";
const TWO: &str = "Ministrul Finanțelor a explicat că măsurile vor intra în vigoare de la 1 ianuarie și vor afecta companiile mari din energie.";
const SITE: &str = "https://www.g4media.ro/o-stire.html";

fn p(text: &str) -> Block {
    Block::Paragraph { text: text.into() }
}

fn read(url: &str, head: &str, body_class: &str, body: &str) -> ExtractedArticle {
    extract_article(&format!(r#"<html><head><meta property="og:title" content="Titlu">{head}</head><body class="{body_class}">{body}</body></html>"#), url, "", "")
}

fn entry(inner: &str) -> String {
    format!(r#"<div class="entry-content"><p>{ONE}</p>{inner}<p>{TWO}</p></div>"#)
}

#[test]
fn the_lead_photo_and_a_repeated_photo_show_once_and_a_run_of_photos_is_a_gallery() {
    let photos: String = (1..=5).map(|n| format!(r#"<p><img src="https://www.g4media.ro/wp-content/uploads/2025/09/WhatsApp-Image-2025-09-08-{n}.jpeg"></p>"#)).collect();
    let body = entry(&format!(
        r#"<img src="https://www.g4media.ro/wp-content/uploads/2026/12/sedinta-guvern-1024x576.jpg">
        <figure><img src="https://www.g4media.ro/wp-content/uploads/2026/12/protest-piata.jpg?w=800"></figure><p>Piața Victoriei. Sursa foto: Inquam Photos</p>
        <p>Protestatarii s-au adunat în fața Guvernului.</p>
        <figure><img src="https://www.g4media.ro/wp-content/uploads/2026/12/protest-piata-300x200.jpg"></figure>{photos}"#
    ));
    let story = read(SITE, r#"<meta property="og:image" content="https://www.g4media.ro/wp-content/uploads/2026/12/sedinta-guvern-scaled.jpg">"#, "", &body);
    let images: Vec<_> = story.blocks.iter().filter_map(|b| if let Block::Image { url, caption } = b { Some((url.as_str(), caption.as_deref())) } else { None }).collect();
    assert_eq!(images, [("https://www.g4media.ro/wp-content/uploads/2026/12/protest-piata.jpg?w=800", Some("Piața Victoriei."))]);
    assert_eq!(story.gallery.len(), 6, "{:?}", story.gallery);
    assert!(!story.gallery.iter().any(|g| g.contains("sedinta")));
}

#[test]
fn one_paragraph_of_agerpres_is_a_whole_story_without_links_or_credit() {
    let body = format!(
        r#"<div class="mx-auto pt-3"><p>{ONE}<br /><br />{TWO} AGERPRES/(AS - redactor: Mariana Nica, editor: Ion Pop, editor online: Ana Ene)<br /><br />
        Citiţi şi:<br /><br />* O altă știre fără legătură<br /><br />* Încă o știre fără legătură</p></div><div class="mx-auto pt-3">Afisari: 12</div>"#
    );
    let story = read("https://agerpres.ro/economic/2026/12/20/bursa--1624226", "", "", &body);
    assert_eq!(story.method, ExtractionMethod::SourceRules);
    assert_eq!(story.blocks, [p(ONE), p(TWO)]);
    assert_eq!(story.author.as_deref(), Some("Mariana Nica"));
}

#[test]
fn a_word_in_the_page_s_class_never_wipes_it_and_a_story_for_subscribers_stays_closed() {
    let body = format!(r#"<div class="article-single-content"><p>{ONE}</p><p>{TWO}</p></div>"#);
    let story = read("https://hotnews.ro/sondaj-inscop-2000001", "", "single postid-1 un-sondaj-social-share-comment", &body);
    assert_eq!(story.blocks, [p(ONE), p(TWO)]);
    let closed = format!(r#"<html><body><div class="article-single-content hn-paywall"><p>{ONE}</p><p>{TWO}</p></div></body></html>"#);
    assert_eq!(extract_article(&closed, "https://hotnews.ro/premium-1", "", "Rezumat public").blocks, [p("Rezumat public")]);
    // Also when the open part is short.
    let partly = format!(r#"<html><body><div class="article-single-content"><p>Fragment deschis.</p><div class="hn-paywall"><p>{ONE}</p></div></div></body></html>"#);
    assert_eq!(extract_article(&partly, "https://hotnews.ro/premium-2", "", "Rezumat public").blocks, [p("Rezumat public")]);
}

#[test]
fn links_stay_in_a_kanal_d_sentence_and_an_ad_does_not_cut_it() {
    let body = format!(
        r#"<div class="article-body entry-content"><p>În ediția de duminică a emisiunii „<a class="content-related" href="/x">Casa iubirii</a>”, prezentată de Andreea Mantea,
        <div class="ads_teads"></div><script>1</script>concurenții au aflat rezultatul final de la <a class="content-related" href="/y">producător</a> în direct.</p><p>{TWO}</p></div>"#
    );
    let whole = "În ediția de duminică a emisiunii „Casa iubirii”, prezentată de Andreea Mantea, concurenții au aflat rezultatul final de la producător în direct.";
    assert_eq!(read("https://www.kanald.ro/casa-iubirii-1", "", "", &body).blocks, [p(whole), p(TWO)]);
}

#[test]
fn a_repeated_lead_shows_once_and_a_table_of_contents_is_not_a_list() {
    let first = format!("{}, transmite Agerpres.", ONE.trim_end_matches('.'));
    let body = format!(
        r#"<div class="article-content__lead">{ONE}</div><div class="article-content__text"><ul><li>Ce urmează</li><li>Vot final în plen</li></ul>
        <p>{first}</p><h2>Ce urmează</h2><p>{TWO}</p></div>"#
    );
    let story = read("https://stirileprotv.ro/stiri/x.html", "", "", &body);
    let expected = [p(&first), Block::ListItem { text: "Vot final în plen".into() }, Block::Heading { text: "Ce urmează".into() }, p(TWO)];
    assert_eq!(story.blocks, expected);
    assert_eq!(clean_blocks(vec![p(ONE), p(&first)]).len(), 1);
    assert_eq!(clean_blocks(vec![p(ONE), p(TWO)]).len(), 2);
}

#[test]
fn paragraphs_alike_except_for_their_figures_all_stay() {
    let forecast = [("Iași", 9), ("Cluj", 12), ("Arad", 14)].map(|(town, degrees)| p(&format!("La {town} se vor înregistra mâine la prânz cel mult {degrees} grade, potrivit prognozei meteorologilor.")));
    assert_eq!(clean_blocks(forecast.to_vec()), forecast);
    assert_eq!(clean_blocks(vec![forecast[0].clone(), forecast[0].clone()]), [forecast[0].clone()]);
}

#[test]
fn promo_lines_and_broken_captions_are_dropped() {
    for line in [
        "Adaugă-ne ca sursă preferată în Google",
        "Urmărește Economedia în Google Discover",
        "Setarile tale privind cookie-urile nu permit afisarea continutul din aceasta sectiune.",
        "Citiţi şi: o altă știre",
        "Program disponibil prin retransmisia integrală și nealterată a canalelor TVR conform regulilor must-carry.",
    ] {
        assert_eq!(clean_text(line), None, "{line}");
    }
    assert_eq!(clean_blocks(vec![p(ONE), p("San Francisco. Sursa foto: arhivă personală")]), [p(ONE)]);
}

#[test]
fn page_dates_without_a_zone_or_seconds() {
    let expected = parse_romanian_date("2026-12-20T16:15:00+02:00").unwrap().0;
    for stamp in ["2026-12-20 16:15:00", "2026-12-20T16:15+02:00", "2026-12-20T16:15:00+0200"] {
        let story = read(SITE, &format!(r#"<meta property="article:published_time" content="{stamp}">"#), "", &entry(""));
        assert_eq!(story.published_at, Some(expected), "{stamp}");
    }
}
