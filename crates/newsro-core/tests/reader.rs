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

// ---------- Old pages ----------

fn digi24(body: &str, head: &str) -> ExtractedArticle {
    let body = format!(
        "<div class=\"entry data-app-meta-article\"><p>Echipa din Oradea s-a impus pe terenul adversarilor prin golurile marcate în prima repriză și în prelungiri, din penalti.</p>\
         <p>În urma victoriei, echipa a urcat pe locul zece în clasament, la egalitate de puncte cu formația din Cluj, și se pregătește acum să primească vizita celor de la Mediaș.</p>{body}</div>"
    );
    read("https://www.digi24.ro/regional/digi24-oradea/fotbal-victorie-in-deplasare-453226", head, "", &body)
}

fn paragraphs(story: &ExtractedArticle) -> Vec<&str> {
    story.blocks.iter().filter_map(|b| if let Block::Paragraph { text } = b { Some(text.as_str()) } else { None }).collect()
}

#[test]
fn digi24s_local_desks_sign_in_the_last_line() {
    for (line, author) in [
        ("<p>Redactor: Nicolae Mihalcea<br>Editor web: Adrian Laboș</p>", "Nicolae Mihalcea"),
        ("<p>Reporter: Anca Deac<br>Operator: Constantin Gheorghiţă<br>Editor web: Adrian Laboş</p>", "Anca Deac"),
        ("<p><em>Reporter: Claudiu Loghin / Operator: Mihai Stan</em></p>", "Claudiu Loghin"),
        ("<p>Reporter: Marius Ţuca</p><p>Operator: Liviu Hagiu</p><p>Editor web: Dana Costache</p>", "Marius Ţuca"),
        ("<p>Reporteri: Ana-Maria Pop, Ion Ene</p>", "Ana-Maria Pop, Ion Ene"),
        ("<p>Reporter: Ionuţ Preda<br>Editor web: Călin Moga<br>Car Digi Oradea</p>", "Ionuţ Preda"),
        ("<p>Editor web: Dana Costache</p>", "Dana Costache"),
    ] {
        let story = digi24(line, "");
        assert_eq!(story.author.as_deref(), Some(author), "{line}");
        assert_eq!(paragraphs(&story).len(), 2, "{line}: {:?}", paragraphs(&story));
        assert!(!paragraphs(&story).concat().contains(author));
        assert_eq!(newsro_core::extract::extract_author(&format!("<html><body>{line}</body></html>"), "https://www.digi24.ro/regional/x-453226").as_deref(), Some(author));
    }
}

#[test]
fn an_interviews_questions_name_nobody_and_stay() {
    for line in [
        "Reporter: Unde ai lucrat?", "Reporter: Praf, căldură, salopetă, bocanci. Nu e greu?", "Reporter: A fost o coproducție?", "Reporter: Da.",
        "Reprezentant firmă: Nu pot să vă spun.", "Autor: angie (Angela Burza)",
    ] {
        let story = digi24(&format!("<p>{line}</p>"), "");
        assert_eq!(story.author, None, "{line}");
        assert_eq!(paragraphs(&story).last(), Some(&line));
    }
    assert!(newsro_core::staff_line::staff("Video: Balada pescarului").is_none());
}

#[test]
fn the_editors_initials_under_a_signed_story_do_not_replace_its_reporter() {
    let story = digi24(
        "<div class=\"author-meta\"><a href=\"/autor/toma-petcu\">Toma Petcu</a></div><p>Editor : <a href=\"/autor/georgiana-marina\">G.M.</a></p>",
        "<script type=\"application/ld+json\">{\"@type\":\"NewsArticle\",\"author\":{\"@type\":\"Person\",\"name\":\"Toma Petcu\"}}</script>",
    );
    assert_eq!(story.author.as_deref(), Some("Toma Petcu"));
}

#[test]
fn headlines_of_other_stories_are_not_the_storys_text() {
    let link = "<a href=\"/stiri/actualitate/o-alta-stire-453100\">Declarația martorului care a anunțat primul Departamentul de Urgență</a>";
    let story = digi24(
        &format!("<h3>{link}</h3><h2>Ce urmează pentru echipă</h2><p>Următorul meci se joacă peste o săptămână.</p><p><strong>Citeşte şi:</strong></p><p><strong>{link}</strong></p><p>{link}</p><p>Biletele se pun în vânzare luni.</p>"),
        "",
    );
    let headings: Vec<&str> = story.blocks.iter().filter_map(|b| if let Block::Heading { text } = b { Some(text.as_str()) } else { None }).collect();
    assert_eq!(headings, ["Ce urmează pentru echipă"]);
    assert_eq!(paragraphs(&story)[2..], ["Următorul meci se joacă peste o săptămână.", "Biletele se pun în vânzare luni."]);
    // Without that line, a paragraph that is only a link is a sentence of the story.
    assert_eq!(paragraphs(&digi24(&format!("<p>{link}</p>"), "")).last(), Some(&"Declarația martorului care a anunțat primul Departamentul de Urgență"));
}

#[test]
fn an_outlets_own_card_is_not_the_storys_picture() {
    let gateway = "https://s.iw.ro/gateway/g/ZmlsZVNvdXJjZT1odHRwcyUzQSUyRiUy/Rnd3dy5kaWdpMjQucm8lMkZzdGF0aWMl/MkZ0aGVtZS1yZXBvJTJGYmluJTJGaW1h/Z2VzJTJGZGlnaTI0LXJvLnBuZyZ3PTEy/MDAmaD02MzAmemM9MSZoYXNoPTMyOTg3/N2FkNmU5OGJkNmM2YzhhMWUyMzlmOWNkMDYw.thumb.jpg";
    for card in [gateway, "https://hotnews.ro/wp-content/uploads/2024/04/hotnews.jpg"] {
        assert!(newsro_core::hygiene::is_promo_image(card), "{card}");
        assert_eq!(digi24("", &format!("<meta property=\"og:image\" content=\"{card}\">")).lead_image, None);
    }
    assert!(!newsro_core::hygiene::is_promo_image("https://hotnews.ro/wp-content/uploads/2024/04/protest-hotnews.jpg"));
}

#[test]
fn a_story_of_one_sentence_is_shown_whole() {
    let text = "Iata ca si stalpii se pot odihni din cand in cand. Multumim primariei, vecinilor cu scara si, mai ales, vantului de marti, care a avut rabdare pana cand ultimul cablu a fost legat la loc.";
    let html = format!("<html><head><meta property=\"og:title\" content=\"Stalpii de pe strada\"></head><body><div class=\"article-single-content\"><p id=\"1\"><strong>{text}</strong></p></div></body></html>");
    let story = extract_article(&html, "https://hotnews.ro/stalpii-de-pe-strada-noastra-1642007", "", "Iata ca si stalpii se pot odihni din cand in cand. Multumim primariei…");
    assert_eq!(story.blocks, [p(text)]);
}
