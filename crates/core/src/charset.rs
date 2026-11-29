//! `--encoding` for the chrome backend.
//!
//! Chromium reads a `file://` page without `<meta charset>` as
//! `windows-1252`. wkhtmltopdf 0.12 used `--encoding` for such pages. The
//! chrome backend writes a temporary copy of the page with
//! `<meta charset="...">` and `<base href="...">`. The `<base>` element
//! keeps relative links to images and styles valid.

use std::io;
use std::path::{Path, PathBuf};

/// Bytes at the start of the document that are searched for a charset.
const SNIFF_LEN: usize = 4096;

/// Return true if the document has a byte order mark or a charset
/// declaration (`<meta charset>` or `http-equiv` with `charset=`).
pub fn declares_charset(html: &[u8]) -> bool {
    if html.starts_with(&[0xEF, 0xBB, 0xBF])
        || html.starts_with(&[0xFF, 0xFE])
        || html.starts_with(&[0xFE, 0xFF])
    {
        return true;
    }
    let head = &html[..html.len().min(SNIFF_LEN)];
    let lower: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    let mut pos = 0;
    while let Some(i) = find(&lower[pos..], b"<meta") {
        let start = pos + i;
        let end = find(&lower[start..], b">").map_or(lower.len(), |e| start + e);
        if find(&lower[start..end], b"charset").is_some() {
            return true;
        }
        pos = end;
    }
    false
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Return true if `name` is a safe encoding label (letters, digits, `-`,
/// `_`, `.`, `:`).
pub fn valid_label(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// Percent-encode a path for a `file://` URL.
pub fn file_url(path: &Path) -> String {
    let mut out = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Insert `<meta charset>` and `<base href>` into the document. The tags go
/// after `<!DOCTYPE ...>`, so the document mode does not change.
pub fn add_charset(html: &[u8], encoding: &str, base_dir: &Path) -> Vec<u8> {
    let mut base = file_url(base_dir);
    if !base.ends_with('/') {
        base.push('/');
    }
    let tags = format!("<meta charset=\"{encoding}\"><base href=\"{base}\">");
    let lower: Vec<u8> = html[..html.len().min(SNIFF_LEN)]
        .iter()
        .map(u8::to_ascii_lowercase)
        .collect();
    let at = match find(&lower, b"<!doctype") {
        Some(d) => find(&lower[d..], b">").map_or(0, |e| d + e + 1),
        None => 0,
    };
    let mut out = Vec::with_capacity(html.len() + tags.len());
    out.extend_from_slice(&html[..at]);
    out.extend_from_slice(tags.as_bytes());
    out.extend_from_slice(&html[at..]);
    out
}

/// If the file at `path` has no charset, write a copy with `encoding` into
/// `dir` and return the path of the copy. Return `None` if the file
/// declares a charset itself.
pub fn copy_with_charset(path: &Path, encoding: &str, dir: &Path) -> io::Result<Option<PathBuf>> {
    if !valid_label(encoding) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid encoding name '{encoding}'"),
        ));
    }
    let html = std::fs::read(path)?;
    if declares_charset(&html) {
        return Ok(None);
    }
    let abs = path.canonicalize()?;
    let base_dir = abs.parent().unwrap_or(Path::new("/"));
    let name = abs.file_name().map_or("page.html".into(), |n| n.to_owned());
    let copy = dir.join(name);
    std::fs::write(&copy, add_charset(&html, encoding, base_dir))?;
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_charset_is_found() {
        assert!(declares_charset(b"<html><head><meta charset=utf-8>"));
        assert!(declares_charset(b"<HTML><META CHARSET=\"UTF-8\">"));
        assert!(declares_charset(
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1251\">"
        ));
        assert!(declares_charset(b"\xEF\xBB\xBF<p>x</p>"));
    }

    #[test]
    fn missing_charset_is_found() {
        assert!(!declares_charset(b"<html><head><title>t</title></head>"));
        assert!(!declares_charset(
            b"<meta name=viewport content=width=device-width>"
        ));
        assert!(!declares_charset("<p>кодировка charset</p>".as_bytes()));
    }

    #[test]
    fn tags_go_after_doctype() {
        let out = add_charset(b"<!DOCTYPE html><html>", "UTF-8", Path::new("/data/in"));
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "<!DOCTYPE html><meta charset=\"UTF-8\"><base href=\"file:///data/in/\"><html>"
        );
    }

    #[test]
    fn tags_go_first_without_doctype() {
        let out = add_charset(b"<p>x</p>", "windows-1251", Path::new("/a b"));
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "<meta charset=\"windows-1251\"><base href=\"file:///a%20b/\"><p>x</p>"
        );
    }

    #[test]
    fn bytes_of_the_body_do_not_change() {
        let body = b"<p>\xD1\xFA\xE5\xF8\xFC</p>"; // "Съешь" in windows-1251
        let out = add_charset(body, "windows-1251", Path::new("/t"));
        assert!(out.ends_with(body));
    }

    #[test]
    fn bad_label_is_rejected() {
        assert!(valid_label("UTF-8"));
        assert!(valid_label("windows-1251"));
        assert!(!valid_label("utf-8\"><script>"));
        assert!(!valid_label(""));
    }

    #[test]
    fn copy_is_written_only_without_charset() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("in.html");
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();

        std::fs::write(&src, "<p>текст</p>").unwrap();
        let copy = copy_with_charset(&src, "UTF-8", &out).unwrap().unwrap();
        let text = std::fs::read_to_string(copy).unwrap();
        assert!(text.starts_with("<meta charset=\"UTF-8\"><base href=\"file://"));
        assert!(text.ends_with("<p>текст</p>"));

        std::fs::write(&src, "<meta charset=utf-8><p>текст</p>").unwrap();
        assert!(copy_with_charset(&src, "UTF-8", &out).unwrap().is_none());
    }
}
