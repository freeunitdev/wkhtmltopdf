//! The table header (`<thead>`) on each page with the chrome backend.
//!
//! wkhtmltopdf 0.12 repeats `<thead>` on each page. Blink repeats it only
//! with `break-inside: avoid`, which its style sheet sets for the `print`
//! media type only. The default media type of wkhtmltopdf is `screen`.

mod common;
use common::*;

const HEADER: &str = "ШАПКА";

/// A table with one header row and enough rows for several pages.
fn table(style: &str) -> String {
    let rows: String = (1..=200)
        .map(|i| format!("<tr><td>строка {i}</td></tr>"))
        .collect();
    format!(
        "<html><head><meta charset=\"utf-8\"><style>{style}</style></head><body>\
         <table border=\"1\"><thead><tr><th>{HEADER}</th></tr></thead>\
         <tbody>{rows}</tbody></table></body></html>"
    )
}

/// Number of pages and number of pages with the header.
fn header_pages(args: &[&str], style: &str) -> (usize, usize) {
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", &table(style));
    let pdf = convert(dir.path(), args, &input);
    let pages = page_texts(&pdf);
    let with_header = pages.iter().filter(|p| p.contains(HEADER)).count();
    (pages.len(), with_header)
}

#[test]
fn thead_repeats_with_screen_media() {
    if !chrome_ready() {
        return;
    }
    let (pages, with_header) = header_pages(&[], "");
    assert!(pages > 1, "the table must take more than one page");
    assert_eq!(
        with_header, pages,
        "header on {with_header} of {pages} pages"
    );
}

#[test]
fn thead_repeats_with_print_media() {
    if !chrome_ready() {
        return;
    }
    let (pages, with_header) = header_pages(&["--print-media-type"], "");
    assert!(pages > 1, "the table must take more than one page");
    assert_eq!(
        with_header, pages,
        "header on {with_header} of {pages} pages"
    );
}

#[test]
fn author_rule_for_thead_wins() {
    if !chrome_ready() {
        return;
    }
    let (pages, with_header) = header_pages(&[], "thead { break-inside: auto; }");
    assert!(pages > 1, "the table must take more than one page");
    assert_eq!(with_header, 1, "header on {with_header} of {pages} pages");
}
