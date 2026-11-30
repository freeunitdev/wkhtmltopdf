//! Helpers for the tests that run the `wkhtmltopdf` binary with the chrome
//! backend and read the PDF.
//!
//! The tests need Chromium. If Chromium is missing, they are skipped. If
//! `WKHTMLTOPDF_REQUIRE_CHROME=1` is set, they fail instead.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use lopdf::{Document, Object};

/// Path of the binary under test.
pub fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_wkhtmltopdf")
}

/// Directory with the HTML fixtures of this crate.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn find_in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
}

/// Return true if Chromium is available. If it is not available and
/// `WKHTMLTOPDF_REQUIRE_CHROME=1` is set, panic.
pub fn chrome_ready() -> bool {
    let found = match std::env::var("CHROME_PATH") {
        Ok(p) => Path::new(&p).is_file(),
        Err(_) => [
            "chromium",
            "chromium-browser",
            "google-chrome-stable",
            "google-chrome",
        ]
        .iter()
        .any(|n| find_in_path(n)),
    };
    if !found {
        if std::env::var("WKHTMLTOPDF_REQUIRE_CHROME").as_deref() == Ok("1") {
            panic!("Chromium not found and WKHTMLTOPDF_REQUIRE_CHROME=1 is set");
        }
        eprintln!("skip: Chromium not found");
    }
    found
}

/// Run `wkhtmltopdf --backend chrome <args>`.
pub fn run(args: &[&str]) -> Output {
    Command::new(bin())
        .env(MARK, mark_value())
        .arg("--backend")
        .arg("chrome")
        .args(args)
        .output()
        .expect("run wkhtmltopdf")
}

/// Run the binary, assert exit code 0, and return the PDF path.
pub fn convert(dir: &Path, args: &[&str], input: &Path) -> PathBuf {
    let out = dir.join("out.pdf");
    let mut all: Vec<&str> = args.to_vec();
    all.push(input.to_str().unwrap());
    all.push(out.to_str().unwrap());
    let o = run(&all);
    assert!(
        o.status.success(),
        "wkhtmltopdf {all:?} failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    out
}

/// Write `html` to `dir/name` and return the path.
pub fn write_html(dir: &Path, name: &str, html: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, html).unwrap();
    p
}

/// Text of the PDF from `pdftotext -layout` (poppler-utils).
pub fn pdf_text(pdf: &Path) -> String {
    let o = Command::new("pdftotext")
        .arg("-layout")
        .arg(pdf)
        .arg("-")
        .output()
        .expect("pdftotext (poppler-utils) is required");
    assert!(o.status.success(), "pdftotext failed");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Text of each page, separated by form feeds in `pdftotext` output.
pub fn page_texts(pdf: &Path) -> Vec<String> {
    let text = pdf_text(pdf);
    let mut pages: Vec<String> = text.split('\x0c').map(str::to_string).collect();
    if pages.last().is_some_and(|p| p.trim().is_empty()) {
        pages.pop();
    }
    pages
}

/// `pdftotext -bbox` words: (text, xMin, yMin, xMax, yMax) for page 1.
pub fn first_page_words(pdf: &Path) -> Vec<(String, f64, f64, f64, f64)> {
    let o = Command::new("pdftotext")
        .args(["-bbox", "-f", "1", "-l", "1"])
        .arg(pdf)
        .arg("-")
        .output()
        .expect("pdftotext (poppler-utils) is required");
    let html = String::from_utf8_lossy(&o.stdout);
    let attr = |tag: &str, name: &str| -> f64 {
        let key = format!("{name}=\"");
        let start = tag.find(&key).unwrap() + key.len();
        let end = tag[start..].find('"').unwrap();
        tag[start..start + end].parse().unwrap()
    };
    html.split("<word ")
        .skip(1)
        .map(|chunk| {
            let tag_end = chunk.find('>').unwrap();
            let tag = &chunk[..tag_end];
            let text_end = chunk.find("</word>").unwrap();
            (
                chunk[tag_end + 1..text_end].to_string(),
                attr(tag, "xMin"),
                attr(tag, "yMin"),
                attr(tag, "xMax"),
                attr(tag, "yMax"),
            )
        })
        .collect()
}

pub fn load(pdf: &Path) -> Document {
    Document::load(pdf).expect("parse PDF with lopdf")
}

fn num(o: &Object) -> f64 {
    match o {
        Object::Integer(i) => *i as f64,
        Object::Real(r) => *r as f64,
        _ => panic!("not a number: {o:?}"),
    }
}

/// Width and height in points of each page (from `/MediaBox`).
pub fn page_sizes(pdf: &Path) -> Vec<(f64, f64)> {
    let doc = load(pdf);
    doc.get_pages()
        .values()
        .map(|id| {
            let page = doc.get_dictionary(*id).unwrap();
            let mb = page.get(b"MediaBox").unwrap().as_array().unwrap();
            (num(&mb[2]) - num(&mb[0]), num(&mb[3]) - num(&mb[1]))
        })
        .collect()
}

pub fn assert_size(pdf: &Path, w: f64, h: f64) {
    for (pw, ph) in page_sizes(pdf) {
        assert!(
            (pw - w).abs() <= 1.0 && (ph - h).abs() <= 1.0,
            "page is {pw} x {ph}, expected {w} x {h}"
        );
    }
}

/// Number of objects with `/Type /<name>` in the file.
pub fn count_type(pdf: &Path, name: &[u8]) -> usize {
    let doc = load(pdf);
    doc.objects
        .values()
        .filter(|o| {
            o.as_dict()
                .ok()
                .and_then(|d| d.get(b"Type").ok())
                .and_then(|t| t.as_name().ok())
                == Some(name)
        })
        .count()
}

/// Names of the fonts (`/BaseFont`) and whether each one is embedded.
pub fn fonts(pdf: &Path) -> Vec<(String, bool)> {
    let doc = load(pdf);
    let mut out = Vec::new();
    for o in doc.objects.values() {
        let Ok(d) = o.as_dict() else { continue };
        if d.get(b"Type").ok().and_then(|t| t.as_name().ok()) != Some(b"FontDescriptor") {
            continue;
        }
        let name = d
            .get(b"FontName")
            .ok()
            .and_then(|n| n.as_name().ok())
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .unwrap_or_default();
        let embedded = d.has(b"FontFile2") || d.has(b"FontFile") || d.has(b"FontFile3");
        out.push((name, embedded));
    }
    out
}

/// Environment variable that marks the processes of this test run.
/// Chromium inherits it from `wkhtmltopdf`.
pub const MARK: &str = "WKHTMLTOPDF_TEST_RUN";

pub fn mark_value() -> String {
    std::process::id().to_string()
}

/// Number of Chromium processes of this test run that are still alive
/// (from /proc). A process counts if its name starts with `chrom`, it is
/// not a zombie, and it has the run mark or shares a process group with a
/// marked process (the environment of a sandboxed child can be
/// unreadable). Chromium of other programs on the host does not count.
pub fn chromium_processes() -> usize {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mark = format!("{MARK}={}", mark_value());
    // (pgid, marked) of each live Chromium process.
    let procs: Vec<(String, bool)> = dir
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .chars()
                .all(|c| c.is_ascii_digit())
        })
        .filter_map(|e| {
            let comm = std::fs::read_to_string(e.path().join("comm")).ok()?;
            if !comm.trim().starts_with("chrom") {
                return None;
            }
            // After the name in /proc/<pid>/stat: state, ppid, pgrp.
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let mut f = stat.rsplit_once(')')?.1.split_whitespace();
            if f.next()? == "Z" {
                return None;
            }
            let pgid = f.nth(1)?.to_string();
            let env = std::fs::read(e.path().join("environ")).unwrap_or_default();
            let marked = env.split(|&b| b == 0).any(|v| v == mark.as_bytes());
            Some((pgid, marked))
        })
        .collect();
    procs
        .iter()
        .filter(|(pgid, marked)| *marked || procs.iter().any(|(g, m)| *m && g == pgid))
        .count()
}

/// Return the convert result without the exit code check.
pub fn convert_raw(dir: &Path, args: &[&str], input: &Path) -> (Output, PathBuf) {
    let out = dir.join("out.pdf");
    let mut all: Vec<&str> = args.to_vec();
    all.push(input.to_str().unwrap());
    all.push(out.to_str().unwrap());
    (run(&all), out)
}

/// Page 1 rendered at 20 dpi: width, height and RGB bytes.
fn render(pdf: &Path) -> (usize, usize, Vec<u8>) {
    let o = Command::new("pdftoppm")
        .args(["-r", "20", "-f", "1", "-l", "1"])
        .arg(pdf)
        .output()
        .expect("pdftoppm (poppler-utils) is required");
    let data = o.stdout;
    // Binary PPM: "P6\n<w> <h>\n255\n" + RGB bytes.
    let mut fields = Vec::new();
    let mut pos = 0;
    while fields.len() < 4 {
        while data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        fields.push(String::from_utf8_lossy(&data[start..pos]).into_owned());
    }
    pos += 1;
    let w: usize = fields[1].parse().unwrap();
    let h: usize = fields[2].parse().unwrap();
    (w, h, data[pos..].to_vec())
}

/// RGB of the pixel at (`x`, `y`) percent of page 1, rendered at 20 dpi.
pub fn pixel(pdf: &Path, x: f64, y: f64) -> (u8, u8, u8) {
    let (w, h, rgb) = render(pdf);
    let px = ((w as f64 * x / 100.0) as usize).min(w - 1);
    let py = ((h as f64 * y / 100.0) as usize).min(h - 1);
    let i = (py * w + px) * 3;
    (rgb[i], rgb[i + 1], rgb[i + 2])
}

/// Pixels of the row at `y` percent of page 1, rendered at 20 dpi.
pub fn pixel_row(pdf: &Path, y: f64) -> Vec<(u8, u8, u8)> {
    let (w, h, rgb) = render(pdf);
    let py = ((h as f64 * y / 100.0) as usize).min(h - 1);
    rgb[py * w * 3..(py + 1) * w * 3]
        .chunks(3)
        .map(|c| (c[0], c[1], c[2]))
        .collect()
}

/// Number of image XObjects in the file.
pub fn image_count(pdf: &Path) -> usize {
    let doc = load(pdf);
    doc.objects
        .values()
        .filter(|o| {
            let d = match o {
                Object::Stream(s) => &s.dict,
                _ => return false,
            };
            d.get(b"Subtype").ok().and_then(|t| t.as_name().ok()) == Some(b"Image")
        })
        .count()
}

/// A 1×1 red PNG.
pub const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Number of images on each page (`pdfimages -list`).
pub fn images_per_page(pdf: &Path) -> Vec<usize> {
    let o = Command::new("pdfimages")
        .arg("-list")
        .arg(pdf)
        .output()
        .expect("pdfimages (poppler-utils) is required");
    let pages = page_sizes(pdf).len();
    let mut counts = vec![0; pages];
    // Two header lines, then one line per image: "page num type ...".
    for line in String::from_utf8_lossy(&o.stdout).lines().skip(2) {
        if let Some(p) = line
            .split_whitespace()
            .next()
            .and_then(|p| p.parse::<usize>().ok())
        {
            if (1..=pages).contains(&p) {
                counts[p - 1] += 1;
            }
        }
    }
    counts
}

/// HTML with `pages` A4 pages of text. Each page starts with "PAGE n".
pub fn pages_html(pages: usize, title: &str) -> String {
    let mut body = String::new();
    for i in 1..=pages {
        let brk = if i < pages {
            "page-break-after:always"
        } else {
            ""
        };
        body.push_str(&format!("<p style=\"{brk}\">PAGE {i}</p>"));
    }
    format!(
        "<html><head><meta charset=\"utf-8\"><title>{title}</title></head><body>{body}</body></html>"
    )
}
