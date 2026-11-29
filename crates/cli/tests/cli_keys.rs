//! wkhtmltopdf command-line switches with the chrome backend (DevTools).

mod common;
use common::*;

#[test]
fn parallel_runs() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let d = dir.path().join(format!("run{i}"));
            std::fs::create_dir(&d).unwrap();
            std::thread::spawn(move || {
                let html = format!("<html><body><h1>run number {i}</h1></body></html>");
                let input = write_html(&d, "in.html", &html);
                let pdf = convert(&d, &[], &input);
                (i, pdf_text(&pdf))
            })
        })
        .collect();
    for h in handles {
        let (i, text) = h.join().expect("thread");
        assert!(text.contains(&format!("run number {i}")), "run {i}: {text}");
    }
    assert_eq!(chromium_processes(), 0, "Chromium processes are left");
}

const BODY: &str =
    "<html><head><meta charset=\"utf-8\"></head><body><p>First line of text</p></body></html>";

/// Convert `BODY` (or `html`) with `args` and return the PDF path.
fn pdf_with(dir: &std::path::Path, args: &[&str], html: Option<&str>) -> std::path::PathBuf {
    let input = write_html(dir, "in.html", html.unwrap_or(BODY));
    convert(dir, args, &input)
}

macro_rules! size_test {
    ($name:ident, $args:expr, $w:expr, $h:expr) => {
        #[test]
        fn $name() {
            if !chrome_ready() {
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let pdf = pdf_with(dir.path(), &$args, None);
            assert_size(&pdf, $w, $h);
        }
    };
}

size_test!(default_is_a4_portrait, [], 595.0, 842.0);
size_test!(page_size_letter, ["-s", "Letter"], 612.0, 792.0);
size_test!(page_size_a3, ["-s", "A3"], 842.0, 1191.0);
size_test!(orientation_landscape, ["-O", "Landscape"], 842.0, 595.0);
size_test!(
    orientation_landscape_a3,
    ["-s", "A3", "-O", "Landscape"],
    1191.0,
    842.0
);
size_test!(
    custom_page_size,
    ["--page-width", "100mm", "--page-height", "150mm"],
    283.5,
    425.2
);

#[test]
fn margin_top() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pdf = pdf_with(dir.path(), &["-T", "40mm"], None);
    let words = first_page_words(&pdf);
    let top = words.iter().map(|w| w.2).fold(f64::MAX, f64::min);
    // 40 mm = 113.4 pt.
    assert!(top >= 113.0, "text starts at {top} pt");
}

#[test]
fn margin_left() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pdf = pdf_with(dir.path(), &["-L", "30mm"], None);
    let words = first_page_words(&pdf);
    let left = words.iter().map(|w| w.1).fold(f64::MAX, f64::min);
    // 30 mm = 85 pt.
    assert!(left >= 84.5, "text starts at {left} pt");
}

#[test]
fn margins_all_sides() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // A long right-aligned line touches the right margin.
    let html = "<html><body style=\"margin:0\"><p style=\"margin:0;text-align:right\">RIGHT</p>\
                <p style=\"margin:0\">LEFT</p></body></html>";
    let args = ["-T", "20mm", "-B", "20mm", "-L", "25mm", "-R", "15mm"];
    let pdf = pdf_with(dir.path(), &args, Some(html));
    let words = first_page_words(&pdf);
    let right = words.iter().find(|w| w.0 == "RIGHT").unwrap();
    let left = words.iter().find(|w| w.0 == "LEFT").unwrap();
    let (mm20, mm25, mm15) = (56.7, 70.9, 42.5);
    assert!(
        right.2 >= mm20 - 2.0 && right.2 < mm20 + 15.0,
        "top {}",
        right.2
    );
    assert!((left.1 - mm25).abs() < 2.0, "left {}", left.1);
    assert!((595.3 - right.3 - mm15).abs() < 2.0, "right {}", right.3);
}

#[test]
fn no_background() {
    if !chrome_ready() {
        return;
    }
    let html = "<html><body style=\"background:#ff0000\"><p>x</p></body></html>";
    let dir = tempfile::tempdir().unwrap();
    let with = pdf_with(dir.path(), &[], Some(html));
    assert_eq!(
        pixel(&with, 50.0, 50.0),
        (255, 0, 0),
        "background is missing"
    );
    let dir2 = tempfile::tempdir().unwrap();
    let without = pdf_with(dir2.path(), &["--no-background"], Some(html));
    assert_eq!(
        pixel(&without, 50.0, 50.0),
        (255, 255, 255),
        "background is printed"
    );
}

#[test]
fn css_page_wins() {
    if !chrome_ready() {
        return;
    }
    let html = "<html><head><style>@page { size: A4 landscape }</style></head>\
                <body><p>x</p></body></html>";
    let dir = tempfile::tempdir().unwrap();
    let pdf = pdf_with(dir.path(), &["-O", "Portrait"], Some(html));
    assert_size(&pdf, 842.0, 595.0);
}

const MEDIA: &str = "<html><head><style>\
    @media print { .s { display: none } }\
    @media screen { .p { display: none } }\
    </style></head><body><p class=\"p\">PRINTMODE</p><p class=\"s\">SCREENMODE</p></body></html>";

#[test]
fn print_media_type() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let text = pdf_text(&pdf_with(dir.path(), &["--print-media-type"], Some(MEDIA)));
    assert!(
        text.contains("PRINTMODE") && !text.contains("SCREENMODE"),
        "{text}"
    );
}

#[test]
fn screen_media_by_default() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let text = pdf_text(&pdf_with(dir.path(), &[], Some(MEDIA)));
    assert!(
        text.contains("SCREENMODE") && !text.contains("PRINTMODE"),
        "{text}"
    );
}

#[test]
fn javascript_delay() {
    if !chrome_ready() {
        return;
    }
    let html = "<html><body><p id=\"t\">waiting</p><script>\
                setTimeout(function(){document.getElementById('t').textContent='LATE TEXT'},300);\
                </script></body></html>";
    let dir = tempfile::tempdir().unwrap();
    let text = pdf_text(&pdf_with(
        dir.path(),
        &["--javascript-delay", "800"],
        Some(html),
    ));
    assert!(text.contains("LATE TEXT"), "{text}");
}

#[test]
fn window_status() {
    if !chrome_ready() {
        return;
    }
    let html = "<html><body><p id=\"t\">waiting</p><script>\
                setTimeout(function(){document.getElementById('t').textContent='READY TEXT';\
                window.status='ready'},700);</script></body></html>";
    let dir = tempfile::tempdir().unwrap();
    let args = ["--javascript-delay", "0", "--window-status", "ready"];
    let text = pdf_text(&pdf_with(dir.path(), &args, Some(html)));
    assert!(text.contains("READY TEXT"), "{text}");
}

#[test]
fn no_tagged_pdf() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html =
        "<html><body><h1>Title</h1><p>Text</p><table><tr><td>a</td></tr></table></body></html>";
    let pdf = pdf_with(dir.path(), &[], Some(html));
    assert_eq!(count_type(&pdf, b"StructElem"), 0);
    assert_eq!(count_type(&pdf, b"StructTreeRoot"), 0);
}

#[test]
fn missing_input_fails() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (o, _) = convert_raw(dir.path(), &[], &dir.path().join("missing.html"));
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("ERR_FILE_NOT_FOUND"));
    assert_eq!(chromium_processes(), 0);
}
