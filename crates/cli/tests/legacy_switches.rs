//! Switches of wkhtmltopdf 0.12 with the chrome backend:
//! `--user-style-sheet`, `--run-script`, `-n` and `-g`.
//!
//! Each test repeats a result of wkhtmltopdf 0.12.7 (Qt WebKit).

mod common;
use common::*;

use std::path::{Path, PathBuf};

/// A page with a hidden paragraph, an author rule and a script.
const PAGE: &str = "<html><head><meta charset=\"utf-8\">\
    <style>#a { color: blue; }</style></head><body>\
    <p id=\"h\">HIDDENTEXT</p><p id=\"a\">AUTHOR</p>\
    <script>document.write('<p>JSTEXT</p>');</script></body></html>";

/// A script that adds the paragraph `text` at the end of the body.
fn add_text(text: &str) -> String {
    format!("document.body.insertAdjacentHTML('beforeend', '<p>{text}</p>')")
}

/// Write `PAGE` and the user style sheet `css`. Return the paths.
fn files(dir: &Path, css: &str) -> (PathBuf, String) {
    let input = write_html(dir, "in.html", PAGE);
    let css_path = dir.join("user.css");
    std::fs::write(&css_path, css).unwrap();
    (input, css_path.to_str().unwrap().to_string())
}

/// Text of the PDF of `PAGE` with `args`.
fn text_with(args: &[&str]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", PAGE);
    pdf_text(&convert(dir.path(), args, &input))
}

// ---------------------------------------------------------------------------
// --user-style-sheet
// ---------------------------------------------------------------------------

#[test]
fn user_style_sheet_path() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (input, css) = files(dir.path(), "#h { display: none; }");
    let text = pdf_text(&convert(dir.path(), &["--user-style-sheet", &css], &input));
    assert!(!text.contains("HIDDENTEXT"), "{text}");
    assert!(text.contains("AUTHOR") && text.contains("JSTEXT"), "{text}");
}

#[test]
fn user_style_sheet_file_url() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (input, css) = files(dir.path(), "#h { display: none; }");
    let url = format!("file://{css}");
    let text = pdf_text(&convert(dir.path(), &["--user-style-sheet", &url], &input));
    assert!(!text.contains("HIDDENTEXT"), "{text}");
}

#[test]
fn user_style_sheet_author_rule_wins() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html = "<html><head><style>#a { display: block; }</style></head>\
                <body><p id=\"a\">AUTHOR</p></body></html>";
    let input = write_html(dir.path(), "in.html", html);
    let css = dir.path().join("user.css");
    std::fs::write(&css, "#a { display: none; }").unwrap();
    let args = ["--user-style-sheet", css.to_str().unwrap()];
    let text = pdf_text(&convert(dir.path(), &args, &input));
    assert!(text.contains("AUTHOR"), "{text}");
}

#[test]
fn user_style_sheet_important_wins() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let html = "<html><head><style>#a { display: block !important; }</style></head>\
                <body><p id=\"a\">AUTHOR</p><p>OTHER</p></body></html>";
    let input = write_html(dir.path(), "in.html", html);
    let css = dir.path().join("user.css");
    std::fs::write(&css, "#a { display: none !important; }").unwrap();
    let args = ["--user-style-sheet", css.to_str().unwrap()];
    let text = pdf_text(&convert(dir.path(), &args, &input));
    assert!(!text.contains("AUTHOR"), "{text}");
    assert!(text.contains("OTHER"), "{text}");
}

#[test]
fn user_style_sheet_keeps_thead() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let rows: String = (1..=200)
        .map(|i| format!("<tr><td>row {i}</td></tr>"))
        .collect();
    let html = format!(
        "<html><body><table><thead><tr><th>HEADROW</th></tr></thead>\
         <tbody>{rows}</tbody></table></body></html>"
    );
    let input = write_html(dir.path(), "in.html", &html);
    let css = dir.path().join("user.css");
    std::fs::write(&css, "td { color: green; }").unwrap();
    let args = ["--user-style-sheet", css.to_str().unwrap()];
    let pages = page_texts(&convert(dir.path(), &args, &input));
    assert!(pages.len() > 1);
    assert!(pages.iter().all(|p| p.contains("HEADROW")), "{pages:?}");
}

#[test]
fn user_style_sheet_missing_warns() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", PAGE);
    let missing = dir.path().join("missing.css");
    let (out, pdf) = convert_raw(
        dir.path(),
        &["--user-style-sheet", missing.to_str().unwrap()],
        &input,
    );
    assert!(out.status.success(), "0.12 ignores a missing style sheet");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Warning: --user-style-sheet"), "{err}");
    assert!(pdf_text(&pdf).contains("HIDDENTEXT"));
}

// ---------------------------------------------------------------------------
// --run-script
// ---------------------------------------------------------------------------

#[test]
fn run_script_in_order_after_load() {
    if !chrome_ready() {
        return;
    }
    let (r1, r2) = (add_text("RUNONE"), add_text("RUNTWO"));
    let text = text_with(&["--run-script", &r1, "--run-script", &r2]);
    let pos = |w: &str| text.find(w).unwrap_or_else(|| panic!("{w} in {text}"));
    assert!(pos("JSTEXT") < pos("RUNONE"), "{text}");
    assert!(pos("RUNONE") < pos("RUNTWO"), "{text}");
}

#[test]
fn run_script_before_window_status() {
    if !chrome_ready() {
        return;
    }
    let text = text_with(&[
        "--run-script",
        &format!("{}; window.status = 'ready'", add_text("RUNSCRIPT")),
        "--window-status",
        "ready",
    ]);
    assert!(text.contains("RUNSCRIPT"), "{text}");
}

#[test]
fn run_script_exception_warns() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", PAGE);
    let after = add_text("AFTERERROR");
    let args = [
        "--run-script",
        "throw new Error('boom')",
        "--run-script",
        &after,
    ];
    let (out, pdf) = convert_raw(dir.path(), &args, &input);
    assert!(out.status.success(), "0.12 goes on after an error");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("Warning: --run-script") && err.contains("boom"),
        "{err}"
    );
    assert!(pdf_text(&pdf).contains("AFTERERROR"));
}

// ---------------------------------------------------------------------------
// -n, --disable-javascript
// ---------------------------------------------------------------------------

#[test]
fn disable_javascript_short() {
    if !chrome_ready() {
        return;
    }
    let text = text_with(&["-n"]);
    assert!(!text.contains("JSTEXT"), "{text}");
    assert!(text.contains("HIDDENTEXT"), "{text}");
}

#[test]
fn disable_javascript_long() {
    if !chrome_ready() {
        return;
    }
    let text = text_with(&["--disable-javascript"]);
    assert!(!text.contains("JSTEXT"), "{text}");
}

#[test]
fn enable_javascript_after_disable() {
    if !chrome_ready() {
        return;
    }
    let text = text_with(&["-n", "--enable-javascript"]);
    assert!(text.contains("JSTEXT"), "{text}");
}

#[test]
fn disable_javascript_skips_run_script_keeps_style() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (input, css) = files(dir.path(), "#h { display: none; }");
    let script = add_text("RUNSCRIPT");
    let args = ["-n", "--run-script", &script, "--user-style-sheet", &css];
    let text = pdf_text(&convert(dir.path(), &args, &input));
    assert!(!text.contains("RUNSCRIPT"), "0.12 does not run it: {text}");
    assert!(!text.contains("HIDDENTEXT"), "{text}");
    assert!(text.contains("AUTHOR"), "{text}");
}

#[test]
fn disable_javascript_keeps_thead() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let rows: String = (1..=200)
        .map(|i| format!("<tr><td>row {i}</td></tr>"))
        .collect();
    let html = format!(
        "<html><body><table><thead><tr><th>HEADROW</th></tr></thead>\
         <tbody>{rows}</tbody></table></body></html>"
    );
    let input = write_html(dir.path(), "in.html", &html);
    let pages = page_texts(&convert(dir.path(), &["-n"], &input));
    assert!(pages.len() > 1);
    assert!(pages.iter().all(|p| p.contains("HEADROW")), "{pages:?}");
}

// ---------------------------------------------------------------------------
// -g, --grayscale
// ---------------------------------------------------------------------------

/// A red block at the top of the page.
const RED_BLOCK: &str = "<html><body style=\"margin:0\">\
    <div style=\"background:#ff0000;height:600px\">REDBLOCK</div></body></html>";

/// A red 1×1 PNG, scaled to a large square.
const RED_IMAGE: &str = "<html><body style=\"margin:0\"><img width=\"600\" height=\"600\" \
    src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC\">\
    </body></html>";

/// Color of the point at 50 % width and 20 % height of page 1.
fn color_of(html: &str, args: &[&str]) -> ((u8, u8, u8), String) {
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", html);
    let pdf = convert(dir.path(), args, &input);
    (pixel(&pdf, 50.0, 20.0), pdf_text(&pdf))
}

fn is_gray((r, g, b): (u8, u8, u8)) -> bool {
    r == g && g == b
}

#[test]
fn color_by_default() {
    if !chrome_ready() {
        return;
    }
    let (c, _) = color_of(RED_BLOCK, &[]);
    assert!(c.0 > 200 && c.1 < 50 && c.2 < 50, "{c:?}");
}

#[test]
fn grayscale_short() {
    if !chrome_ready() {
        return;
    }
    let (c, text) = color_of(RED_BLOCK, &["-g"]);
    assert!(is_gray(c) && c.0 < 200, "{c:?}");
    assert!(text.contains("REDBLOCK"), "text stays text: {text}");
}

#[test]
fn grayscale_long() {
    if !chrome_ready() {
        return;
    }
    let (c, _) = color_of(RED_BLOCK, &["--grayscale"]);
    assert!(is_gray(c) && c.0 < 200, "{c:?}");
}

/// Chromium leaves the page background transparent. After `-g`, the page
/// outside the red block must stay white, not gray.
#[test]
fn grayscale_keeps_white_background() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", RED_BLOCK);
    for args in [&[][..], &["-g"][..]] {
        let pdf = convert(dir.path(), args, &input);
        let c = pixel(&pdf, 50.0, 80.0);
        assert!(c.0 > 250 && is_gray(c), "{args:?}: {c:?}");
    }
}

#[test]
fn grayscale_image() {
    if !chrome_ready() {
        return;
    }
    let (color, _) = color_of(RED_IMAGE, &[]);
    assert!(!is_gray(color), "{color:?}");
    let (gray, _) = color_of(RED_IMAGE, &["-g"]);
    assert!(is_gray(gray) && gray.0 < 200, "{gray:?}");
}

#[test]
fn grayscale_two_inputs_and_footer() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = write_html(dir.path(), "a.html", RED_BLOCK);
    let b = write_html(dir.path(), "b.html", RED_IMAGE);
    let out = dir.path().join("out.pdf");
    let o = run(&[
        "-g",
        "--footer-right",
        "[page]/[topage]",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(page_texts(&out).len(), 2);
    assert!(is_gray(pixel(&out, 50.0, 20.0)));
    // Page 2: render it alone.
    let page2 = dir.path().join("p2.pdf");
    let s = std::process::Command::new("pdfseparate")
        .args(["-f", "2", "-l", "2"])
        .arg(&out)
        .arg(&page2)
        .status()
        .expect("pdfseparate (poppler-utils) is required");
    assert!(s.success());
    assert!(is_gray(pixel(&page2, 50.0, 20.0)));
    assert!(pdf_text(&out).contains("2/2"));
}
