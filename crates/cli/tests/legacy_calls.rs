//! Typical wkhtmltopdf 0.12 calls of a PHP application, chrome backend.
//!
//! ```text
//! wkhtmltopdf --encoding UTF-8 --footer-right '[page]/[toPage]' <type keys>
//!     <orientation> --header-spacing 5 --header-html 'file://…' in.htm out.pdf
//! ```
//!
//! The type keys add the margins, `--zoom 0.82` and a second
//! `--footer-right "[page] / [toPage]"`. The CSS of the document type
//! stands before `<!DOCTYPE>`.

mod common;
use common::*;

/// The header file with `subst()` from the wkhtmltopdf 0.12 manual: it
/// reads the page numbers from the query string.
const HEADER: &str = "<!DOCTYPE HTML><html lang='en-US'>
<script>
  function subst() {
      var vars = {};
      var query_strings_from_url = document.location.search.substring(1).split('&');
      for (var query_string in query_strings_from_url) {
          if (query_strings_from_url.hasOwnProperty(query_string)) {
              var temp_var = query_strings_from_url[query_string].split('=', 2);
              vars[temp_var[0]] = decodeURI(temp_var[1]);
          }
      }
      var css_selector_classes = ['page', 'frompage', 'topage', 'webpage', 'section', 'subsection', 'date', 'isodate', 'time', 'title', 'doctitle', 'sitepage', 'sitepages'];
      for (var css_class in css_selector_classes) {
          if (css_selector_classes.hasOwnProperty(css_class)) {
              var element = document.getElementsByClassName(css_selector_classes[css_class]);
              for (var j = 0; j < element.length; ++j) {
                  element[j].textContent = vars[css_selector_classes[css_class]];
              }
          }
      }
  }
  </script>
<body onload='subst()'><style>table, img, blockquote {page-break-inside: avoid;}</style>
<table style='width: 100%'>
    <tr>
      <td><div style=\"float: left; text-align:center;\"><p style=\"margin-block-start: 0px; margin-block-end: 0px; font-size: 7px\">PAGE HEADER</p><img width=\"70\" src=\"qr.png\" /></div></td>
      <td style='text-align:right'>
        <span class='page'></span>/<span class='topage'></span>
      </td>
    </tr>
  </table>
  </body></html>";

/// CSS that keeps table rows, images and quotes on one page.
const CSS_AVOID_BREAK: &str = "<style>
	tr, td, th, tbody, thead, tfoot, img, blockquote {
    	page-break-inside: avoid !important;
	}
</style>";

/// A 1×1 PNG for the QR code of the header.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Cyrillic text in the rows. The test reads it back from the PDF to check
/// `--encoding UTF-8`.
const CYRILLIC: &str = "Привет мир";

/// A table with a header row and `rows` rows. No `<meta charset>`: the
/// project passes `--encoding UTF-8`.
fn report(css: &str, rows: usize) -> String {
    let rows: String = (1..=rows)
        .map(|i| format!("<tr><td>row {i}</td><td>{CYRILLIC}</td></tr>"))
        .collect();
    format!(
        "{css}\n<!DOCTYPE html><html><head><title>Report</title></head><body>\
         <table border=\"1\" style=\"width:100%\"><thead><tr><th>TABLE HEADER</th><th>Text</th></tr></thead>\
         <tbody>{rows}</tbody></table></body></html>"
    )
}

/// Margins of the document types: top, bottom, left, right.
const TYPE_MARGINS: [(&str, &str, &str, &str); 2] = [
    ("30mm", "10mm", "13mm", "8mm"),
    ("3mm", "10mm", "13mm", "8mm"),
];

#[test]
fn margins_of_document_types() {
    if !chrome_ready() {
        return;
    }
    let html = "<html><body style=\"margin:0\"><p style=\"margin:0;text-align:right\">RIGHT</p>\
                <p style=\"margin:0\">LEFT</p></body></html>";
    for (t, b, l, r) in TYPE_MARGINS {
        let dir = tempfile::tempdir().unwrap();
        let input = write_html(dir.path(), "in.html", html);
        let args = [
            "--encoding",
            "UTF-8",
            "--footer-right",
            "[page]/[toPage]",
            "--margin-top",
            t,
            "--margin-bottom",
            b,
            "--margin-left",
            l,
            "--margin-right",
            r,
        ];
        let pdf = convert(dir.path(), &args, &input);
        assert_size(&pdf, 595.0, 842.0);
        let words = first_page_words(&pdf);
        let right = words.iter().find(|w| w.0 == "RIGHT").unwrap();
        let left = words.iter().find(|w| w.0 == "LEFT").unwrap();
        let pt = |mm: &str| mm.trim_end_matches("mm").parse::<f64>().unwrap() * 72.0 / 25.4;
        assert!(
            right.2 >= pt(t) - 2.0 && right.2 < pt(t) + 15.0,
            "-T {t}: top {}",
            right.2
        );
        assert!((left.1 - pt(l)).abs() < 2.0, "-L {l}: left {}", left.1);
        assert!(
            (595.3 - right.3 - pt(r)).abs() < 2.0,
            "-R {r}: right {}",
            right.3
        );
    }
}

/// The full command of a type with the QR header, in landscape.
#[test]
fn full_command() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("qr.png"), PNG).unwrap();
    let header = dir.path().join("header_1.htm");
    std::fs::write(&header, HEADER).unwrap();
    let header = format!("file://{}", header.display());
    let input = write_html(dir.path(), "htm_1.htm", &report("", 120));
    let args = [
        "--encoding",
        "UTF-8",
        "--footer-right",
        "[page]/[toPage]",
        "--margin-top",
        "30mm",
        "--margin-bottom",
        "10mm",
        "--margin-left",
        "13mm",
        "--margin-right",
        "8mm",
        "--zoom",
        "0.82",
        "--footer-right",
        "[page] / [toPage]",
        "--orientation",
        "Landscape",
        "--header-spacing",
        "5",
        "--header-html",
        &header,
    ];
    let (o, pdf) = convert_raw(dir.path(), &args, &input);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for (w, h) in page_sizes(&pdf) {
        assert!(
            (w - 842.0).abs() < 1.0 && (h - 595.0).abs() < 1.0,
            "{w}x{h}"
        );
    }
    let pages = raw_page_texts(&pdf);
    let n = pages.len();
    assert!(n > 1, "the table must take more than one page");
    assert_eq!(images_per_page(&pdf), vec![1; n], "QR code on each page");
    for (i, t) in pages.iter().enumerate() {
        let p = i + 1;
        assert!(t.contains("PAGE HEADER"), "page {p}: {t}");
        assert!(t.contains("TABLE HEADER"), "page {p}: no <thead>: {t}");
        assert!(t.contains(CYRILLIC), "page {p}: no Cyrillic text: {t}");
        // The header: `subst()` fills `<span class=page>`.
        assert!(t.contains(&format!("{p}/{n}")), "page {p}: header: {t}");
        // The footer: the last `--footer-right` wins, as in 0.12.
        assert!(t.contains(&format!("{p} / {n}")), "page {p}: footer: {t}");
    }
}

/// `@font-face` with a path from the root, for a font in the application.
#[test]
fn font_face_root_path() {
    if !chrome_ready() {
        return;
    }
    let font = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf";
    if !std::path::Path::new(font).is_file() {
        eprintln!("skip: {font} not found");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fonts = dir.path().join("ttfonts");
    std::fs::create_dir(&fonts).unwrap();
    std::fs::copy(font, fonts.join("ProjectFont.ttf")).unwrap();
    let css = format!(
        "<style>@font-face {{ font-family: 'Arial'; \
         src: url('{}/ProjectFont.ttf') format('truetype'); }} \
         body {{ font-family: Arial; }}</style>",
        fonts.display()
    );
    let input = write_html(dir.path(), "in.htm", &report(&css, 3));
    let pdf = convert(dir.path(), &["--encoding", "UTF-8"], &input);
    let names: Vec<String> = fonts_of(&pdf);
    assert!(
        names.iter().any(|n| n.contains("DejaVuSansMono")),
        "{names:?}"
    );
}

/// Text of each page from `pdftotext -raw`. The `-layout` mode drops the
/// narrow spaces of `1 / 4`.
fn raw_page_texts(pdf: &std::path::Path) -> Vec<String> {
    let o = std::process::Command::new("pdftotext")
        .arg("-raw")
        .arg(pdf)
        .arg("-")
        .output()
        .expect("pdftotext (poppler-utils) is required");
    assert!(o.status.success(), "pdftotext failed");
    let text = String::from_utf8_lossy(&o.stdout);
    let mut pages: Vec<String> = text.split('\x0c').map(str::to_string).collect();
    if pages.last().is_some_and(|p| p.trim().is_empty()) {
        pages.pop();
    }
    pages
}

fn fonts_of(pdf: &std::path::Path) -> Vec<String> {
    fonts(pdf).into_iter().map(|(n, _)| n).collect()
}

/// The `!important` rule for `thead` keeps the header on each page.
#[test]
fn thead_with_important_rule() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.htm", &report(CSS_AVOID_BREAK, 120));
    let pdf = convert(dir.path(), &["--encoding", "UTF-8"], &input);
    let pages = page_texts(&pdf);
    assert!(pages.len() > 1, "the table must take more than one page");
    for (i, t) in pages.iter().enumerate() {
        assert!(t.contains("TABLE HEADER"), "page {}: {t}", i + 1);
    }
}
