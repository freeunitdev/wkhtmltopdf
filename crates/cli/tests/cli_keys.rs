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

// ---------------------------------------------------------------------------
// Headers and footers
// ---------------------------------------------------------------------------

/// Convert a document of `pages` pages and return the text of each page.
fn band_pages(args: &[&str], pages: usize) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", &pages_html(pages, "Doc title"));
    let texts = page_texts(&convert(dir.path(), args, &input));
    assert_eq!(texts.len(), pages, "{texts:?}");
    texts
}

#[test]
fn footer_right_page_numbers() {
    if !chrome_ready() {
        return;
    }
    let texts = band_pages(&["--footer-right", "[page]/[toPage]"], 3);
    for (i, t) in texts.iter().enumerate() {
        assert!(t.contains(&format!("{}/3", i + 1)), "page {}: {t}", i + 1);
    }
}

#[test]
fn footer_topage_lowercase() {
    if !chrome_ready() {
        return;
    }
    let texts = band_pages(&["--footer-left", "[page] of [topage]"], 2);
    assert!(texts[1].contains("2 of 2"), "{}", texts[1]);
}

#[test]
fn footer_center_title_date() {
    if !chrome_ready() {
        return;
    }
    let texts = band_pages(&["--footer-center", "[title] [date]"], 1);
    let line = texts[0]
        .lines()
        .find(|l| l.contains("Doc title"))
        .unwrap_or_else(|| panic!("no title in {}", texts[0]));
    let after = line.split("Doc title").nth(1).unwrap();
    assert!(
        after.chars().any(|c| c.is_ascii_digit()),
        "no date in {line}"
    );
}

#[test]
fn footer_section_is_empty_with_warning() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", &pages_html(1, "T"));
    let (o, pdf) = convert_raw(dir.path(), &["--footer-left", "S[section]E"], &input);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("[section] is not supported"));
    assert!(pdf_text(&pdf).contains("SE"));
}

const SUBST_HEADER: &str = "<!DOCTYPE html><html><head><script>\
    function subst() { var vars = {}; document.title = 'x'; }\
    </script></head><body style=\"border:0;margin:0\" onload=\"subst()\">\
    <table style=\"width:100%\"><tr><td><img src=\"qr.png\" width=\"40\" height=\"40\"></td>\
    <td style=\"text-align:right\">HDR <span class=\"page\"></span> of <span class=\"topage\"></span></td>\
    </tr></table></body></html>";

/// Write the header file and a 1×1 image next to it.
fn header_file(dir: &std::path::Path, html: &str) -> String {
    std::fs::write(dir.join("qr.png"), RED_PNG).unwrap();
    let path = dir.join("header.html");
    std::fs::write(&path, html).unwrap();
    format!("file://{}", path.display())
}

#[test]
fn header_html_qr() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let header = header_file(dir.path(), SUBST_HEADER);
    let input = write_html(dir.path(), "in.html", &pages_html(3, "T"));
    let pdf = convert(
        dir.path(),
        &["-T", "25mm", "--header-html", &header],
        &input,
    );
    assert_eq!(images_per_page(&pdf), vec![1, 1, 1]);
}

#[test]
fn header_html_subst_removed() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let header = header_file(dir.path(), SUBST_HEADER);
    let input = write_html(dir.path(), "in.html", &pages_html(3, "T"));
    let (o, pdf) = convert_raw(
        dir.path(),
        &["-T", "25mm", "--header-html", &header],
        &input,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for (i, t) in page_texts(&pdf).iter().enumerate() {
        assert!(
            t.contains(&format!("HDR {} of 3", i + 1)),
            "page {}: {t}",
            i + 1
        );
    }
}

#[test]
fn header_spacing() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html = "<html><body style=\"margin:0\"><p style=\"margin:0\">BODYTOP</p></body></html>";
    let input = write_html(dir.path(), "in.html", html);
    let args = [
        "-T",
        "20mm",
        "--header-left",
        "HEADERTEXT",
        "--header-spacing",
        "5",
    ];
    let words = first_page_words(&convert(dir.path(), &args, &input));
    let header = words.iter().find(|w| w.0 == "HEADERTEXT").unwrap();
    let body = words.iter().find(|w| w.0 == "BODYTOP").unwrap();
    // 5 mm = 14.2 pt; glyph boxes take about 1 pt of it.
    assert!(body.2 - header.4 >= 13.0, "gap {}", body.2 - header.4);
    // The band does not cover the body and stays inside the margin.
    assert!(header.2 > 0.0 && header.4 < 56.7);
}

#[test]
fn footer_sits_in_bottom_margin() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", BODY);
    let args = ["-B", "20mm", "-L", "30mm", "--footer-left", "FOOTERTEXT"];
    let words = first_page_words(&convert(dir.path(), &args, &input));
    let footer = words.iter().find(|w| w.0 == "FOOTERTEXT").unwrap();
    // The body ends at 842 - 56.7 = 785.2 pt.
    assert!(
        footer.2 > 783.0 && footer.4 < 842.0,
        "footer y {}",
        footer.2
    );
    assert!((footer.1 - 85.0).abs() < 2.0, "footer x {}", footer.1);
}

#[test]
fn header_html_http_rejected() {
    if !chrome_ready() {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", BODY);
    let (o, _) = convert_raw(dir.path(), &["--header-html", &url], &input);
    assert!(!o.status.success());
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("header-html: only local files"), "{stderr}");
    assert!(listener.accept().is_err(), "the header URL was requested");
    assert_eq!(chromium_processes(), 0);
}

#[test]
fn header_html_style_applied() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html = "<html><head><style>.hide{display:none}</style></head>\
                <body><span class=\"hide\">HIDDENTEXT</span><span>VISIBLETEXT</span></body></html>";
    let header = header_file(dir.path(), html);
    let input = write_html(dir.path(), "in.html", BODY);
    let text = pdf_text(&convert(
        dir.path(),
        &["-T", "20mm", "--header-html", &header],
        &input,
    ));
    assert!(
        text.contains("VISIBLETEXT") && !text.contains("HIDDENTEXT"),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// Zoom and smart shrinking
// ---------------------------------------------------------------------------

/// Width in points of the word `First` on page 1 of `BODY`.
fn word_width(args: &[&str]) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    let words = first_page_words(&pdf_with(dir.path(), args, None));
    let w = words.iter().find(|w| w.0 == "First").expect("word First");
    w.3 - w.1
}

#[test]
fn zoom_shrinks_text() {
    if !chrome_ready() {
        return;
    }
    let normal = word_width(&[]);
    let half = word_width(&["--zoom", "0.5"]);
    let ratio = half / normal;
    assert!((ratio - 0.5).abs() < 0.025, "ratio {ratio}");
}

#[test]
fn zoom_out_of_range() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", BODY);
    let (o, pdf) = convert_raw(dir.path(), &["--zoom", "5"], &input);
    assert!(o.status.success());
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("out of the range"), "{stderr}");
    assert!(pdf_text(&pdf).contains("First line"));
}

#[test]
fn smart_shrinking_by_default() {
    if !chrome_ready() {
        return;
    }
    // Qt WebKit lays out the page 1.25 times wider and shrinks it.
    let shrunk = word_width(&[]);
    let full = word_width(&["--disable-smart-shrinking"]);
    let ratio = shrunk / full;
    assert!((ratio - 0.8).abs() < 0.02, "ratio {ratio}");
}

#[test]
fn smart_shrinking_fits_wide_page() {
    if !chrome_ready() {
        return;
    }
    // 1100 px is 1.53 times the A4 printable width (718 px).
    let html = "<html><body style=\"margin:0\"><div style=\"width:1100px\">\
                <span>LEFTEDGE</span><span style=\"float:right\">RIGHTEDGE</span></div></body></html>";
    let dir = tempfile::tempdir().unwrap();
    let words = first_page_words(&pdf_with(dir.path(), &[], Some(html)));
    let right = words
        .iter()
        .find(|w| w.0 == "RIGHTEDGE")
        .expect("right edge is cut off");
    // The right margin starts at 595.3 - 28.3 = 567 pt.
    assert!(right.3 <= 568.0, "right edge at {}", right.3);
}

#[test]
fn multiple_inputs() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = write_html(
        dir.path(),
        "a.html",
        &pages_html(2, "A").replace("PAGE", "ALPHA"),
    );
    let b = write_html(
        dir.path(),
        "b.html",
        &pages_html(3, "B").replace("PAGE", "BETA"),
    );
    let out = dir.path().join("out.pdf");
    let o = run(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let texts: Vec<String> = page_texts(&out)
        .iter()
        .map(|t| t.trim().to_string())
        .collect();
    assert_eq!(texts, ["ALPHA 1", "ALPHA 2", "BETA 1", "BETA 2", "BETA 3"]);
    let doc = load(&out);
    let root = doc
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let count = doc.get_dictionary(root).unwrap().get(b"Count").unwrap();
    assert_eq!(count.as_i64().unwrap(), 5);
    assert_eq!(count_type(&out, b"Pages"), 1);
    for (w, h) in page_sizes(&out) {
        assert!(
            (w - 595.0).abs() < 2.0 && (h - 842.0).abs() < 2.0,
            "{w}x{h}"
        );
    }
}

#[test]
fn page_numbers_count_all_inputs() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = write_html(dir.path(), "a.html", &pages_html(2, "A"));
    let b = write_html(dir.path(), "b.html", &pages_html(3, "B"));
    let out = dir.path().join("out.pdf");
    let o = run(&[
        "--footer-right",
        "N[page]/[topage]E",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let texts = page_texts(&out);
    assert_eq!(texts.len(), 5);
    for (i, t) in texts.iter().enumerate() {
        assert!(t.contains(&format!("N{}/5E", i + 1)), "page {}: {t}", i + 1);
    }
}

#[test]
fn file_url_input() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in x.html", "<p>FILEURLTEXT</p>");
    let url = format!("file://{}", input.to_str().unwrap().replace(' ', "%20"));
    let out = dir.path().join("out.pdf");
    let o = run(&[&url, out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(pdf_text(&out).contains("FILEURLTEXT"));
}

#[test]
fn encoding_keeps_anchor_links_inside() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html = "<a href=\"#end\">go</a><div style=\"height:2000px\"></div><h1 id=\"end\">END</h1>";
    let input = write_html(dir.path(), "in.html", html);
    let pdf = convert(dir.path(), &["--encoding", "UTF-8"], &input);
    let doc = load(&pdf);
    let mut external = 0;
    for obj in doc.objects.values() {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()) == Some(b"Link") {
                let uri = d
                    .get(b"A")
                    .ok()
                    .and_then(|a| a.as_dict().ok())
                    .is_some_and(|a| a.has(b"URI"));
                external += uri as usize;
            }
        }
    }
    assert_eq!(external, 0, "anchor link became an external URI");
    // The copy must not stay next to the original.
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".wkhtmltopdf-"))
        .collect();
    assert!(left.is_empty(), "temp copy left: {left:?}");
}

#[test]
fn merged_inputs_keep_anchor_links() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // The same anchor name in both files.
    let html = "<a href=\"#end\">go</a><div style=\"height:2000px\"></div><h1 id=\"end\">END</h1>";
    let a = write_html(dir.path(), "a.html", html);
    let b = write_html(dir.path(), "b.html", html);
    let out = dir.path().join("out.pdf");
    let o = run(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let doc = load(&out);
    let dests = match doc.catalog().unwrap().get(b"Dests").unwrap() {
        lopdf::Object::Reference(id) => doc.get_dictionary(*id).unwrap().clone(),
        lopdf::Object::Dictionary(d) => d.clone(),
        other => panic!("Dests: {other:?}"),
    };
    let mut names = Vec::new();
    for obj in doc.objects.values() {
        if let Ok(d) = obj.as_dict() {
            if d.get(b"Subtype").ok().and_then(|s| s.as_name().ok()) == Some(b"Link") {
                let name = d.get(b"Dest").unwrap().as_name().unwrap().to_vec();
                assert!(
                    dests.has(&name),
                    "no destination {:?}",
                    String::from_utf8_lossy(&name)
                );
                names.push(name);
            }
        }
    }
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1], "both files use one name");
}

#[test]
fn foreign_chromium_is_not_counted() {
    // Copies of `sleep` named like Chromium: one of this run, one foreign.
    let dir = tempfile::tempdir().unwrap();
    let sleep = ["/bin/sleep", "/usr/bin/sleep"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .expect("sleep");
    let spawn = |name: &str, marked: bool| {
        let exe = dir.path().join(name);
        std::fs::copy(sleep, &exe).unwrap();
        let mut cmd = std::process::Command::new(&exe);
        // Each Chromium runs in its own process group, as `launch` does.
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        cmd.arg("30").env_remove(MARK);
        if marked {
            cmd.env(MARK, mark_value());
        }
        cmd.spawn().unwrap()
    };
    let mut foreign = spawn("chrome-foreign", false);
    std::thread::sleep(std::time::Duration::from_millis(200));
    let without_own = chromium_processes();
    let mut own = spawn("chrome-own", true);
    std::thread::sleep(std::time::Duration::from_millis(200));
    let with_own = chromium_processes();
    for c in [&mut foreign, &mut own] {
        c.kill().unwrap();
        c.wait().unwrap();
    }
    assert_eq!(without_own, 0, "a foreign Chromium is counted");
    assert_eq!(with_own, 1, "a Chromium of this run is not counted");
}

#[test]
fn script_redirect_before_load() {
    if !chrome_ready() {
        return;
    }
    // The script starts a new navigation before `load` of the first
    // document. The new document has another loaderId.
    let dir = tempfile::tempdir().unwrap();
    write_html(
        dir.path(),
        "b.html",
        "<html><body><p>REDIRECTED TEXT</p></body></html>",
    );
    let a = write_html(
        dir.path(),
        "a.html",
        "<html><head><script>location.replace('b.html')</script></head>\
         <body><p>FIRST</p><img src=\"slow.png\"></body></html>",
    );
    let out = dir.path().join("out.pdf");
    let start = std::time::Instant::now();
    let o = std::process::Command::new(bin())
        .env("WKHTMLTOPDF_CHROME_TIMEOUT", "20")
        .env(MARK, mark_value())
        .args(["--backend", "chrome"])
        .arg(&a)
        .arg(&out)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(start.elapsed().as_secs() < 15, "took {:?}", start.elapsed());
    let text = pdf_text(&out);
    assert!(text.contains("REDIRECTED TEXT"), "{text}");
    assert_eq!(chromium_processes(), 0);
}

#[test]
fn read_only_home() {
    if !chrome_ready() {
        return;
    }
    // PHP workers run as www-data with HOME=/var/www owned by root.
    // Chromium must not need a writable HOME. /dev/null is not a
    // directory, so nothing can be created under it, even by root.
    let dir = tempfile::tempdir().unwrap();
    let a = write_html(dir.path(), "a.html", "<p>HOME TEXT</p>");
    let out = dir.path().join("out.pdf");
    let o = std::process::Command::new(bin())
        .env("HOME", "/dev/null")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env(MARK, mark_value())
        .args(["--backend", "chrome"])
        .arg(&a)
        .arg(&out)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(pdf_text(&out).contains("HOME TEXT"));
    assert_eq!(chromium_processes(), 0);
}
