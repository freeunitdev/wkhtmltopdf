//! HTML header and footer height, the default font and `<table rules>`
//! with the chrome backend, compared to wkhtmltopdf 0.12.
//!
//! wkhtmltopdf 0.12 measures the `--header-html` page and makes the top
//! margin larger when the band needs more space. The band has the scale of
//! the body (0.8 with smart shrinking). The default font of Qt WebKit is
//! the fontconfig match of Helvetica for all generic families.

mod common;
use common::*;

/// Points in 1 mm.
const PT_PER_MM: f64 = 72.0 / 25.4;

/// Band height in mm for a 96 px band at the scale 0.8.
const BAND_MM: f64 = 96.0 * 0.8 * 25.4 / 96.0;

/// The `pdftotext` box of a word uses the ascent and the descent of the
/// font. The boxes of two adjacent lines can overlap by about 1 pt.
const BOX_PT: f64 = 2.0;

/// Convert a body with the word BODY and a 96 px header with the word HEAD
/// at its bottom. Return the top of BODY and the bottom of HEAD in points.
fn body_and_header(args: &[&str]) -> (f64, f64) {
    let dir = tempfile::tempdir().unwrap();
    let header = write_html(
        dir.path(),
        "h.html",
        "<html><head><meta charset=\"utf-8\"></head><body style=\"margin:0\">\
         <div style=\"height:96px;position:relative\">\
         <span style=\"position:absolute;bottom:0\">HEAD</span></div></body></html>",
    );
    let input = write_html(
        dir.path(),
        "in.html",
        "<html><head><meta charset=\"utf-8\"></head>\
         <body style=\"margin:0\"><p style=\"margin:0\">BODY</p></body></html>",
    );
    let mut all = vec!["--header-html", header.to_str().unwrap()];
    all.extend_from_slice(args);
    let pdf = convert(dir.path(), &all, &input);
    let words = first_page_words(&pdf);
    let find = |w: &str| {
        words
            .iter()
            .find(|(t, ..)| t == w)
            .unwrap_or_else(|| panic!("{w} not found in {words:?}"))
            .clone()
    };
    (find("BODY").2, find("HEAD").4)
}

#[test]
fn tall_html_header_extends_top_margin() {
    if !chrome_ready() {
        return;
    }
    let (body, head) = body_and_header(&[]);
    let band = BAND_MM * PT_PER_MM;
    assert!(
        (band - BOX_PT..band + 8.0).contains(&body),
        "body top {body} pt, band {band} pt"
    );
    assert!(
        head <= body + BOX_PT,
        "header bottom {head} pt, body top {body} pt"
    );
}

#[test]
fn header_spacing_adds_to_band_height() {
    if !chrome_ready() {
        return;
    }
    let (body, head) = body_and_header(&["--header-spacing", "5"]);
    let band = (BAND_MM + 5.0) * PT_PER_MM;
    assert!(
        (band - BOX_PT..band + 8.0).contains(&body),
        "body top {body} pt, band {band} pt"
    );
    assert!(
        head <= body - 5.0 * PT_PER_MM + BOX_PT,
        "header bottom {head} pt, body top {body} pt"
    );
}

#[test]
fn larger_top_margin_is_kept() {
    if !chrome_ready() {
        return;
    }
    let (body, head) = body_and_header(&["-T", "40mm"]);
    let top = 40.0 * PT_PER_MM;
    assert!(
        (top - BOX_PT..top + 8.0).contains(&body),
        "body top {body} pt, margin {top} pt"
    );
    // The band sits on the body, as in wkhtmltopdf 0.12.
    assert!(
        (top - 10.0..=top + BOX_PT).contains(&head),
        "header bottom {head} pt, margin {top} pt"
    );
}

/// PostScript name of the fontconfig match for `family`.
fn fc_match(family: &str) -> String {
    let o = std::process::Command::new("fc-match")
        .args(["-f", "%{postscriptname}", family])
        .output()
        .expect("fc-match (fontconfig) is required");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn default_font_is_helvetica_match() {
    if !chrome_ready() {
        return;
    }
    let want = fc_match("Helvetica");
    assert!(!want.is_empty());
    for style in ["", "font-family:serif", "font-family:sans-serif"] {
        let dir = tempfile::tempdir().unwrap();
        let input = write_html(
            dir.path(),
            "in.html",
            &format!(
                "<html><head><meta charset=\"utf-8\"></head><body>\
                 <p style=\"{style}\">Text</p></body></html>"
            ),
        );
        let pdf = convert(dir.path(), &[], &input);
        let names: Vec<String> = fonts(&pdf).into_iter().map(|(n, _)| n).collect();
        assert!(
            names.iter().all(|n| n.ends_with(&format!("+{want}"))),
            "style '{style}': fonts {names:?}, expected {want}"
        );
    }
}

/// Number of dark runs in the row at `y` percent of page 1.
fn dark_runs(pdf: &std::path::Path, y: f64) -> usize {
    let row = pixel_row(pdf, y);
    let dark: Vec<bool> = row
        .iter()
        .map(|&(r, g, b)| r < 128 && g < 128 && b < 128)
        .collect();
    dark.windows(2).filter(|w| w[1] && !w[0]).count() + usize::from(dark[0])
}

#[test]
fn table_rules_keep_outer_borders() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cell = "<td style=\"border:20px solid #000;width:150px;height:150px\"></td>";
    let input = write_html(
        dir.path(),
        "in.html",
        &format!(
            "<html><head><meta charset=\"utf-8\"></head><body style=\"margin:40px\">\
             <table rules=\"all\"><tr>{cell}{cell}</tr></table></body></html>"
        ),
    );
    let pdf = convert(dir.path(), &[], &input);
    // Left border, middle rule and right border.
    assert_eq!(dark_runs(&pdf, 12.0), 3);
}
