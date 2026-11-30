//! Page-break tests for tables with a repeated header (`<thead>`).
//!
//! Each fixture is rendered by the `wkhtmltopdf` binary from `$PATH` (or
//! `WKHTMLTOPDF_BINARY`) with its default backend. The legacy binary needs
//! the patched QtWebKit for these tests. For the chrome backend, see
//! `crates/cli/tests/thead.rs`: Blink repeats `<thead>` only with
//! `break-inside: avoid`, and the backend adds this rule.  The word boxes
//! on each page come from `pdftotext -bbox` (poppler-utils).  The tests
//! check two layout faults:
//!
//! * words that overlap on one page (the repeated header painted over cell
//!   text, or two rows painted at the same place);
//! * a large blank band at the end of page 1 before a tall row.
//!
//! A test is skipped when the binary or `pdftotext` is absent.
//! Set `WKHTMLTOPDF_BINARY` to select a binary that is not in `$PATH`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// One word box from `pdftotext -bbox`, in PDF points.
#[derive(Debug, Clone)]
struct Word {
    text: String,
    x_min: f64,
    y_min: f64,
    x_max: f64,
    y_max: f64,
}

#[derive(Debug, Default)]
struct Page {
    height: f64,
    words: Vec<Word>,
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn find_binary(name: &str, env_override: Option<&str>) -> Option<PathBuf> {
    if let Some(var) = env_override {
        if let Ok(p) = std::env::var(var) {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
    }
    let path_var = std::env::var("PATH").ok()?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Return the value of `name="..."` in one `<word>` or `<page>` tag.
fn attr(tag: &str, name: &str) -> f64 {
    let key = format!("{}=\"", name);
    let start = tag.find(&key).expect("attribute present") + key.len();
    let end = start + tag[start..].find('"').expect("closing quote");
    tag[start..end].parse().expect("numeric attribute")
}

/// Parse the XHTML output of `pdftotext -bbox` into pages of word boxes.
fn parse_bbox(xhtml: &str) -> Vec<Page> {
    let mut pages = Vec::new();
    for line in xhtml.lines().map(str::trim) {
        if line.starts_with("<page ") {
            pages.push(Page {
                height: attr(line, "height"),
                words: Vec::new(),
            });
        } else if line.starts_with("<word ") {
            let text_start = line.find('>').expect("tag end") + 1;
            let text_end = line.rfind("</word>").expect("closing tag");
            let word = Word {
                text: line[text_start..text_end].to_string(),
                x_min: attr(line, "xMin"),
                y_min: attr(line, "yMin"),
                x_max: attr(line, "xMax"),
                y_max: attr(line, "yMax"),
            };
            pages.last_mut().expect("word inside page").words.push(word);
        }
    }
    pages
}

/// Render a fixture and return its pages, or `None` when a tool is absent.
fn render(name: &str) -> Option<Vec<Page>> {
    let Some(wkhtmltopdf) = find_binary("wkhtmltopdf", Some("WKHTMLTOPDF_BINARY")) else {
        eprintln!("wkhtmltopdf binary not found – skipping '{}'", name);
        return None;
    };
    let Some(pdftotext) = find_binary("pdftotext", None) else {
        eprintln!("pdftotext not found – skipping '{}'", name);
        return None;
    };

    let html = fixtures_dir().join(format!("{}.html", name));
    let dir = tempfile::tempdir().expect("temp dir");
    let pdf = dir.path().join(format!("{}.pdf", name));

    let status = Command::new(&wkhtmltopdf)
        .args(["--quiet", "--page-size", "A4"])
        .arg(&html)
        .arg(&pdf)
        .status()
        .expect("run wkhtmltopdf");
    assert!(
        status.success(),
        "wkhtmltopdf failed for {}: {}",
        name,
        status
    );

    let out = Command::new(&pdftotext)
        .arg("-bbox")
        .arg(&pdf)
        .arg("-")
        .output()
        .expect("run pdftotext");
    assert!(out.status.success(), "pdftotext failed for {}", name);

    let pages = parse_bbox(&String::from_utf8_lossy(&out.stdout));
    assert!(!pages.is_empty(), "no pages in {}", name);
    Some(pages)
}

/// Words overlap when their boxes share more than 1 pt in both directions.
fn overlaps(a: &Word, b: &Word) -> bool {
    const TOLERANCE: f64 = 1.0;
    let dx = a.x_max.min(b.x_max) - a.x_min.max(b.x_min);
    let dy = a.y_max.min(b.y_max) - a.y_min.max(b.y_min);
    dx > TOLERANCE && dy > TOLERANCE
}

fn assert_no_overlapping_words(name: &str, pages: &[Page]) {
    for (index, page) in pages.iter().enumerate() {
        for (i, a) in page.words.iter().enumerate() {
            if let Some(b) = page.words[i + 1..].iter().find(|b| overlaps(a, b)) {
                panic!(
                    "{}: page {}: word {:?} overlaps word {:?} ({:?} / {:?})",
                    name,
                    index + 1,
                    a.text,
                    b.text,
                    a,
                    b
                );
            }
        }
    }
}

/// The lowest word on page 1 must be in the bottom quarter of the page.
fn assert_first_page_filled(name: &str, pages: &[Page]) {
    let page = &pages[0];
    let lowest = page.words.iter().map(|w| w.y_max).fold(0.0, f64::max);
    assert!(
        lowest > page.height * 0.75,
        "{}: page 1 ends at {:.0} pt of {:.0} pt – blank band before a tall row",
        name,
        lowest,
        page.height
    );
}

/// Every header word must have some text below it on its page.  A header
/// at the very bottom of a page, with its rows on the next page, fails.
fn assert_header_followed_by_rows(name: &str, pages: &[Page], header: &str) {
    for (index, page) in pages.iter().enumerate() {
        for head in page.words.iter().filter(|w| w.text == header) {
            assert!(
                page.words.iter().any(|w| w.y_min > head.y_max),
                "{}: page {}: header {:?} at {:.0} pt has no rows below it",
                name,
                index + 1,
                header,
                head.y_max
            );
        }
    }
}

/// A cell taller than a page: the repeated header must not cover its text.
#[test]
fn thead_tall_cell() {
    let name = "thead_tall_cell";
    let Some(pages) = render(name) else { return };
    assert!(pages.len() > 1, "{}: expected several pages", name);
    assert_no_overlapping_words(name, &pages);
}

/// A tall row that does not fit the rest of page 1 is split, not moved whole.
#[test]
fn thead_remaining() {
    let name = "thead_remaining";
    let Some(pages) = render(name) else { return };
    assert_no_overlapping_words(name, &pages);
    assert_first_page_filled(name, &pages);
}

/// Many short rows: rows that cross a page break move whole below the header.
#[test]
fn thead_many_rows() {
    let name = "thead_many_rows";
    let Some(pages) = render(name) else { return };
    assert_no_overlapping_words(name, &pages);
}

/// Nested tables, each with a repeated header: the inner header is painted
/// below the outer one and is never left alone at the bottom of a page.
#[test]
fn thead_nested() {
    let name = "thead_nested";
    let Some(pages) = render(name) else { return };
    assert!(pages.len() > 1, "{}: expected several pages", name);
    assert_no_overlapping_words(name, &pages);
    assert_header_followed_by_rows(name, &pages, "Показатель");
}

/// A table without `<thead>` must keep the old page-break behaviour.
#[test]
fn no_thead_rows() {
    let name = "no_thead_rows";
    let Some(pages) = render(name) else { return };
    assert_no_overlapping_words(name, &pages);
}
