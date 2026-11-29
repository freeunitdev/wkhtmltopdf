//! Russian text and default fonts with the chrome backend.
//!
//! The expected fonts come from the test image (`crates/tests/Dockerfile.test`):
//! DejaVu, Liberation and the aliases in `29-custom-fonts.conf`.

mod common;
use common::*;

const PANGRAM: &str = "съешь же ещё этих мягких французских булок";

#[test]
fn ru_text_with_meta() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html =
        format!("<html><head><meta charset=\"utf-8\"></head><body><p>{PANGRAM}</p></body></html>");
    let input = write_html(dir.path(), "in.html", &html);
    let pdf = convert(dir.path(), &[], &input);
    let text = pdf_text(&pdf);
    assert!(text.contains(PANGRAM), "text not found in: {text}");
}

#[test]
fn ru_default_font_embedded() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html =
        format!("<html><head><meta charset=\"utf-8\"></head><body><p>{PANGRAM}</p></body></html>");
    let input = write_html(dir.path(), "in.html", &html);
    let pdf = convert(dir.path(), &[], &input);
    let fonts = fonts(&pdf);
    assert!(!fonts.is_empty(), "no fonts in the PDF");
    for (name, embedded) in &fonts {
        assert!(embedded, "font {name} is not embedded");
    }
}
