//! An address as a QR code, for reading on the phone what is open here. Drawn on this computer:
//! the address goes nowhere.

use std::fmt::Write;

use qrcodegen::{QrCode, QrCodeEcc};

/// The standard asks for four empty modules around the code.
const QUIET: i32 = 4;

/// A black code on its own white plate, so phones read it in the dark theme too. `None` for more
/// text than a code holds (2331 bytes).
pub fn svg(text: &str) -> Option<String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let side = code.size() + 2 * QUIET;
    let mut path = String::new();
    for y in 0..code.size() {
        for x in (0..code.size()).filter(|x| code.get_module(*x, y)) {
            let _ = write!(path, "M{} {}h1v1h-1z", x + QUIET, y + QUIET);
        }
    }
    Some(format!(
        r##"<svg class="qr" viewBox="0 0 {side} {side}" shape-rendering="crispEdges" role="img" aria-label="Cod QR"><path fill="#fff" d="M0 0h{side}v{side}H0z"/><path d="{path}"/></svg>"##
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_becomes_a_code_with_its_white_margin() {
        let drawn = svg("https://stirileprotv.ro/stiri/actualitate/inundatii.html").unwrap();
        // 56 bytes at level M fit version 4: 33 modules a side.
        assert!(drawn.contains(r#"viewBox="0 0 41 41""#), "{}", &drawn[..80]);
        // The three corner squares start right after the margin; the fourth corner has none.
        for corner in ["M4 4h1", "M36 4h1", "M4 36h1"] {
            assert!(drawn.contains(corner), "{corner}");
        }
        assert!(!drawn.contains("M3 ") && !drawn.contains("M37 "));
        assert_eq!(svg(&"a".repeat(3000)), None);
    }
}
