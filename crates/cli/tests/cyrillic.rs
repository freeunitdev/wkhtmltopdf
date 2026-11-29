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

/// Encode Russian text to windows-1251.
fn cp1251(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c {
            'а'..='я' => 0xE0 + (c as u32 - 'а' as u32) as u8,
            'А'..='Я' => 0xC0 + (c as u32 - 'А' as u32) as u8,
            'ё' => 0xB8,
            'Ё' => 0xA8,
            c if c.is_ascii() => c as u8,
            c => panic!("no windows-1251 code for {c}"),
        })
        .collect()
}

fn page(body: &str, style: &str) -> String {
    format!("<html><head><meta charset=\"utf-8\"><style>{style}</style></head><body>{body}</body></html>")
}

#[test]
fn ru_text_encoding_key() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(
        dir.path(),
        "in.html",
        &format!("<html><body><p>{PANGRAM}</p></body></html>"),
    );
    let text = pdf_text(&convert(dir.path(), &["--encoding", "UTF-8"], &input));
    assert!(text.contains(PANGRAM), "{text}");
    assert!(!text.contains('Ð') && !text.contains('Ñ'), "{text}");
}

#[test]
fn ru_text_cp1251() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.html");
    let mut html = b"<html><body><p>".to_vec();
    html.extend(cp1251(PANGRAM));
    html.extend(b"</p></body></html>");
    std::fs::write(&input, html).unwrap();
    let text = pdf_text(&convert(
        dir.path(),
        &["--encoding", "windows-1251"],
        &input,
    ));
    assert!(text.contains(PANGRAM), "{text}");
}

#[test]
fn ru_relative_paths_kept() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("qr.png"), RED_PNG).unwrap();
    let html = format!(
        "<html><body><p>{PANGRAM}</p><img src=\"qr.png\" width=\"80\" height=\"80\"></body></html>"
    );
    let input = write_html(dir.path(), "in.html", &html);
    let pdf = convert(dir.path(), &["--encoding", "UTF-8"], &input);
    assert!(pdf_text(&pdf).contains(PANGRAM));
    assert_eq!(image_count(&pdf), 1, "the relative image is not in the PDF");
}

#[test]
fn ru_letters_yo_and_signs() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let signs = "ё Ё № « » — …";
    let input = write_html(dir.path(), "in.html", &page(&format!("<p>{signs}</p>"), ""));
    let text = pdf_text(&convert(dir.path(), &[], &input));
    for s in signs.split(' ') {
        assert!(text.contains(s), "{s} not found in {text}");
    }
}

fn font_names(style: &str, body: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", &page(body, style));
    let pdf = convert(dir.path(), &[], &input);
    fonts(&pdf).into_iter().map(|(n, _)| n).collect()
}

#[test]
fn ru_arial_maps_to_dejavu_condensed() {
    if !chrome_ready() {
        return;
    }
    let names = font_names("body{font-family:Arial}", &format!("<p>{PANGRAM}</p>"));
    assert!(
        names.iter().any(|n| n.contains("DejaVuSansCondensed")),
        "{names:?}"
    );
}

#[test]
fn ru_myserif_maps_to_dejavu_serif() {
    if !chrome_ready() {
        return;
    }
    let names = font_names("body{font-family:Myserif}", &format!("<p>{PANGRAM}</p>"));
    assert!(
        names.iter().any(|n| n.contains("DejaVuSerifCondensed")),
        "{names:?}"
    );
}

#[test]
fn ru_bold_italic() {
    if !chrome_ready() {
        return;
    }
    let body = format!("<p><b>{PANGRAM}</b></p><p><i>{PANGRAM}</i></p>");
    let names = font_names("body{font-family:Arial}", &body);
    assert!(
        names.iter().any(|n| n.contains("Condensed-Bold")),
        "{names:?}"
    );
    assert!(
        names
            .iter()
            .any(|n| n.contains("Condensed-Oblique") || n.contains("Condensed-Italic")),
        "{names:?}"
    );
}

#[test]
fn ru_font_face_project() {
    if !chrome_ready() {
        return;
    }
    let font = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf";
    if !std::path::Path::new(font).is_file() {
        eprintln!("skip: {font} not found");
        return;
    }
    let style = format!("@font-face{{font-family:ProjectFace;src:url(file://{font})}} body{{font-family:ProjectFace}}");
    let names = font_names(&style, &format!("<p>{PANGRAM}</p>"));
    assert!(
        names.iter().any(|n| n.contains("DejaVuSansMono")),
        "{names:?}"
    );
}

#[test]
fn ru_no_fonts_warning() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // An empty fontconfig configuration: fc-list finds no fonts.
    let conf = dir.path().join("fonts.conf");
    std::fs::write(&conf, "<?xml version=\"1.0\"?><fontconfig></fontconfig>").unwrap();
    let input = write_html(
        dir.path(),
        "in.html",
        &page(&format!("<p>{PANGRAM}</p>"), ""),
    );
    let out = dir.path().join("out.pdf");
    let o = std::process::Command::new(bin())
        .args(["--backend", "chrome"])
        .arg(&input)
        .arg(&out)
        .env("FONTCONFIG_FILE", &conf)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{stderr}");
    assert!(stderr.contains("no fonts with Cyrillic"), "{stderr}");
}

#[test]
fn ru_footer_text() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let input = write_html(dir.path(), "in.html", &pages_html(2, "Документ"));
    let args = ["--footer-center", "Страница [page] из [toPage]"];
    let texts = page_texts(&convert(dir.path(), &args, &input));
    assert!(texts[0].contains("Страница 1 из 2"), "{}", texts[0]);
    assert!(texts[1].contains("Страница 2 из 2"), "{}", texts[1]);
}

#[test]
fn ru_header_html_no_meta() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let header = dir.path().join("header.html");
    std::fs::write(
        &header,
        "<html><body><div>Протокол № 5 — ёлка <span class=\"page\"></span></div></body></html>",
    )
    .unwrap();
    let input = write_html(dir.path(), "in.html", &pages_html(1, "T"));
    let args = ["-T", "25mm", "--header-html", header.to_str().unwrap()];
    let text = pdf_text(&convert(dir.path(), &args, &input));
    assert!(text.contains("Протокол № 5 — ёлка 1"), "{text}");
}

#[test]
fn ru_header_html_cp1251() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let header = dir.path().join("header.html");
    let mut html = b"<html><body><div>".to_vec();
    html.extend(cp1251(PANGRAM));
    html.extend(b"</div></body></html>");
    std::fs::write(&header, html).unwrap();
    let input = dir.path().join("in.html");
    let mut body = b"<html><body><p>".to_vec();
    body.extend(cp1251("тело"));
    body.extend(b"</p></body></html>");
    std::fs::write(&input, body).unwrap();
    let args = [
        "-T",
        "25mm",
        "--encoding",
        "windows-1251",
        "--header-html",
        header.to_str().unwrap(),
    ];
    let text = pdf_text(&convert(dir.path(), &args, &input));
    assert!(text.contains(PANGRAM) && text.contains("тело"), "{text}");
}

#[test]
fn ru_big_table_speed() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut html = String::from("<html><head><meta charset=\"utf-8\"></head><body><table>");
    for i in 1..=20_000 {
        html.push_str(&format!(
            "<tr><td>{i}</td><td>Строка номер {i}, русский текст</td></tr>"
        ));
    }
    html.push_str("</table></body></html>");
    let input = write_html(dir.path(), "in.html", &html);
    let start = std::time::Instant::now();
    let pdf = convert(dir.path(), &[], &input);
    let took = start.elapsed();
    // Plan section 8.3: not slower than wkhtmltopdf 0.13 on the same table.
    // A slow CI machine can raise the limit with WKHTMLTOPDF_PERF_LIMIT.
    let limit = std::env::var("WKHTMLTOPDF_PERF_LIMIT")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(6.4);
    assert!(
        took.as_secs_f64() <= limit,
        "took {took:?}, limit {limit} s"
    );
    let texts = page_texts(&pdf);
    assert!(texts.last().unwrap().contains("Строка номер 20000"));
    assert_eq!(count_type(&pdf, b"StructElem"), 0);
}
