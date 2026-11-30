//! Header and footer templates for `Page.printToPDF`.
//!
//! Chromium draws a header and a footer from an HTML template. The template
//! does not run JavaScript and does not load files. Chromium fills elements
//! with the classes `pageNumber`, `totalPages`, `title`, `url` and `date`.
//!
//! wkhtmltopdf 0.12 has two kinds of bands:
//!
//! - text bands (`--footer-right '[page]/[topage]'`): the variables become
//!   Chromium elements, the other text is escaped;
//! - HTML bands (`--header-html file.html`): the file is read, scripts and
//!   event attributes are removed, wkhtmltopdf classes get the Chromium
//!   classes, and local images become `data:` URLs.
//!
//! The band is placed inside the page margin, next to the body, as in
//! wkhtmltopdf 0.12. `spacing` is the gap between the band and the body.

use std::path::{Path, PathBuf};

use base64::Engine as _;

/// Which edge of the page the band is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Header,
    Footer,
}

/// Settings of one band (the `--header-*` or `--footer-*` switches).
#[derive(Debug, Clone, Default)]
pub struct Band<'a> {
    pub left: Option<&'a str>,
    pub center: Option<&'a str>,
    pub right: Option<&'a str>,
    /// Path or `file://` URL of an HTML band.
    pub html: Option<&'a str>,
    pub font_name: &'a str,
    pub font_size: i32,
    pub line: bool,
    /// Gap between the band and the body, in millimetres.
    pub spacing_mm: f32,
}

/// Page margins in millimetres.
#[derive(Debug, Clone, Copy, Default)]
pub struct Margins {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

/// An empty template. Chromium prints its own default band (title and
/// date) when only one template is given, so the other one gets this.
pub const EMPTY_TEMPLATE: &str = "<span></span>";

/// Build the Chromium template for `band`.
///
/// Returns `Ok(None)` when the band has no text, no HTML file and no line.
/// `encoding` is the `--encoding` value; it is used to read the HTML file.
pub fn template(
    band: &Band,
    edge: Edge,
    margins: Margins,
    encoding: Option<&str>,
) -> Result<Option<String>, String> {
    let has_text = band.left.is_some() || band.center.is_some() || band.right.is_some();
    let inner = if let Some(src) = band.html {
        // wkhtmltopdf 0.12 renders an HTML band as a web page, with the
        // scale of the body. The marker gets this scale in [`fit`].
        format!(
            "<div {ZOOM_ATTR}=\"\" style=\"zoom:1\">{}</div>",
            html_band(src, encoding)?
        )
    } else if has_text || band.line {
        text_band(band)
    } else {
        return Ok(None);
    };
    Ok(Some(wrap(&inner, band, edge, margins)))
}

/// Attribute of the box with the band content, the line and the spacing.
/// Its height is the margin that the band needs.
pub const GAP_ATTR: &str = "data-wk-gap";

/// Attribute of the box that gets the scale of an HTML band.
const ZOOM_ATTR: &str = "data-wk-zoom";

/// Set the scale of an HTML band and the height of the margin box.
///
/// `template` is a result of [`template`]. The band content follows the
/// markers, so only the first match of each marker is changed.
pub fn fit(template: &str, zoom: f64, height_mm: f64) -> String {
    let mut t = template.to_string();
    let zoom_marker = format!("{ZOOM_ATTR}=\"\" style=\"zoom:1\"");
    if let Some(at) = t.find(&zoom_marker) {
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        t.replace_range(
            at..at + zoom_marker.len(),
            &format!("{ZOOM_ATTR}=\"\" style=\"zoom:{zoom}\""),
        );
    }
    // `height:` of the margin box is the first one in the template.
    if let Some(start) = t.find(";height:") {
        let from = start + ";height:".len();
        if let Some(len) = t[from..].find("mm;") {
            t.replace_range(from..from + len, &format!("{height_mm}"));
        }
    }
    t
}

/// Put the band content in the margin box of the page.
fn wrap(inner: &str, band: &Band, edge: Edge, m: Margins) -> String {
    let (height, anchor, justify, border, gap) = match edge {
        Edge::Header => (m.top, "top", "flex-end", "border-bottom", "padding-bottom"),
        Edge::Footer => (
            m.bottom,
            "bottom",
            "flex-start",
            "border-top",
            "padding-top",
        ),
    };
    let line = if band.line {
        format!("{border}:1px solid black;")
    } else {
        String::new()
    };
    let font: String = band
        .font_name
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '<' | '>' | ';' | '\\' | '&'))
        .collect();
    let size = if band.font_size > 0 {
        band.font_size
    } else {
        12
    };
    format!(
        "<div style=\"position:fixed;{anchor}:0;left:0;right:0;\
         box-sizing:border-box;height:{height}mm;margin:0;\
         padding:0 {r}mm 0 {l}mm;display:flex;flex-direction:column;\
         justify-content:{justify};font-family:'{font}';font-size:{size}pt;\
         -webkit-print-color-adjust:exact;print-color-adjust:exact\">\
         <div {GAP_ATTR}=\"\" style=\"{line}{gap}:{spacing}mm\">{inner}</div></div>",
        l = m.left,
        r = m.right,
        spacing = band.spacing_mm.max(0.0),
    )
}

// ---------------------------------------------------------------------------
// Text bands
// ---------------------------------------------------------------------------

/// Three cells: left, center and right.
fn text_band(band: &Band) -> String {
    let cell = |text: Option<&str>, align: &str| {
        format!(
            "<span style=\"flex:1;text-align:{align};white-space:pre\">{}</span>",
            text.map(text_vars).unwrap_or_default()
        )
    };
    format!(
        "<div style=\"display:flex;width:100%\">{}{}{}</div>",
        cell(band.left, "left"),
        cell(band.center, "center"),
        cell(band.right, "right"),
    )
}

/// Variables that Chromium cannot fill. They become empty text.
const UNSUPPORTED_VARS: &[&str] = &["section", "subsection", "sitepage", "sitepages"];

/// Escape `text` and replace the wkhtmltopdf variables with Chromium
/// elements.
pub fn text_vars(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&escape(&rest[..open]));
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            rest = &rest[open..];
            break;
        };
        let name = &after[..close];
        match variable(name) {
            Some(html) => out.push_str(&html),
            None if UNSUPPORTED_VARS.contains(&name) => {
                eprintln!("Warning: [{name}] is not supported by the chrome backend");
            }
            None => out.push_str(&escape(&rest[open..open + close + 2])),
        }
        rest = &after[close + 1..];
    }
    out.push_str(&escape(rest));
    out
}

fn variable(name: &str) -> Option<String> {
    let class = match name {
        "page" => "pageNumber",
        "topage" | "toPage" => "totalPages",
        "title" | "doctitle" => "title",
        "webpage" => "url",
        "date" | "isodate" | "time" => "date",
        "frompage" => return Some("1".into()),
        _ => return None,
    };
    Some(format!("<span class=\"{class}\"></span>"))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ---------------------------------------------------------------------------
// HTML bands
// ---------------------------------------------------------------------------

/// Path of a local band file. `http(s)://` and other schemes are rejected:
/// a remote band is a server-side request forgery risk.
pub fn local_path(src: &str) -> Result<PathBuf, String> {
    if let Some(rest) = src.strip_prefix("file://") {
        // A URL can carry `?query` and `#fragment`. They are not part of
        // the file name. A plain path keeps `?` and `#`.
        let end = rest.find(['?', '#']).unwrap_or(rest.len());
        return Ok(PathBuf::from(percent_decode(&rest[..end])));
    }
    let scheme = src.split_once(':').map(|(s, _)| s).unwrap_or("");
    let is_scheme = scheme.len() > 1
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if is_scheme {
        return Err(format!("header-html: only local files ({src})"));
    }
    Ok(PathBuf::from(src))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Read the band file and turn it into template content.
fn html_band(src: &str, encoding: Option<&str>) -> Result<String, String> {
    let path = local_path(src)?;
    let bytes =
        std::fs::read(&path).map_err(|e| format!("header-html: {}: {e}", path.display()))?;
    let text = decode(&bytes, encoding)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    Ok(clean_html(&text, dir))
}

/// Decode the file with the `--encoding` label. Without the label, the file
/// is read as UTF-8. An unknown label is an error.
fn decode(bytes: &[u8], encoding: Option<&str>) -> Result<String, String> {
    let enc = match encoding {
        None => encoding_rs::UTF_8,
        Some(l) if crate::charset::valid_label(l) => {
            encoding_rs::Encoding::for_label(l.as_bytes()).expect("known label")
        }
        Some(l) => return Err(format!("invalid encoding name '{l}'")),
    };
    // A byte order mark wins over the label.
    let (text, _, _) = enc.decode(bytes);
    Ok(text.into_owned())
}

/// Remove scripts and event attributes, map the classes, inline local
/// images. Return the `<style>` elements and the content of `<body>`.
pub fn clean_html(html: &str, base_dir: &Path) -> String {
    let html = remove_elements(html, "script");
    let mut styles = String::new();
    let mut rest = html.as_str();
    while let Some((start, end)) = element_span(rest, "style") {
        styles.push_str(&rest[start..end]);
        rest = &rest[end..];
    }
    let html = remove_elements(&html, "style");
    let body = body_content(&html);
    let body = rewrite_tags(body, |name, attrs| {
        attrs.retain(|(k, _)| !k.to_ascii_lowercase().starts_with("on"));
        for (k, v) in attrs.iter_mut() {
            match k.to_ascii_lowercase().as_str() {
                "class" => {
                    if let Some(v) = v {
                        *v = map_classes(v);
                    }
                }
                "src" if name == "img" => {
                    if let Some(v) = v {
                        if let Some(data) = inline_image(v, base_dir) {
                            *v = data;
                        }
                    }
                }
                _ => {}
            }
        }
    });
    // `subst()` wrote the first page number into `frompage` elements.
    // Scripts are removed, so the number is written here.
    let body = replace_content(&body, |_, attrs| {
        let class = attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("class"))?
            .1
            .as_deref()?;
        class
            .split_whitespace()
            .any(|c| c == "frompage")
            .then(|| "1".to_string())
    });
    format!("{styles}{body}")
}

/// Add the Chromium class next to each wkhtmltopdf class.
fn map_classes(value: &str) -> String {
    let mut out: Vec<&str> = value.split_whitespace().collect();
    let mut extra = Vec::new();
    for c in &out {
        let mapped = match *c {
            "page" => "pageNumber",
            "topage" => "totalPages",
            "webpage" => "url",
            "doctitle" => "title",
            "isodate" | "time" => "date",
            _ => continue,
        };
        if !out.contains(&mapped) && !extra.contains(&mapped) {
            extra.push(mapped);
        }
    }
    out.extend(extra);
    out.join(" ")
}

/// Return a `data:` URL for a local image, or `None` if `src` is remote,
/// already inline, or the file cannot be read.
fn inline_image(src: &str, base_dir: &Path) -> Option<String> {
    let lower = src.trim().to_ascii_lowercase();
    if lower.starts_with("data:") || lower.starts_with("http://") || lower.starts_with("https://") {
        return None;
    }
    let path = match local_path(src.trim()) {
        Ok(p) if p.is_absolute() => p,
        Ok(p) => base_dir.join(p),
        Err(_) => return None,
    };
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        _ => "application/octet-stream",
    };
    match std::fs::read(&path) {
        Ok(bytes) => Some(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )),
        Err(e) => {
            eprintln!("Warning: header-html image {}: {e}", path.display());
            None
        }
    }
}

/// Content between `<body ...>` and `</body>`. Without `<body>`, the
/// document without `<head>`.
fn body_content(html: &str) -> &str {
    let lower = html.to_ascii_lowercase();
    if let Some(open) = find_tag(&lower, "body", 0) {
        let start = lower[open..].find('>').map_or(html.len(), |e| open + e + 1);
        let end = lower[start..]
            .find("</body")
            .map_or(html.len(), |e| start + e);
        return &html[start..end];
    }
    if let Some(end) = lower.find("</head>") {
        return &html[end + "</head>".len()..];
    }
    html
}

/// Position of `<name` followed by whitespace, `>` or `/`, from `from`.
fn find_tag(lower: &str, name: &str, from: usize) -> Option<usize> {
    let pat = format!("<{name}");
    let mut pos = from;
    while let Some(i) = lower[pos..].find(&pat) {
        let at = pos + i;
        let next = lower[at + pat.len()..].chars().next();
        if matches!(next, None | Some('>' | '/')) || next.is_some_and(char::is_whitespace) {
            return Some(at);
        }
        pos = at + pat.len();
    }
    None
}

/// Byte span of the first `<name ...>...</name>` element.
fn element_span(html: &str, name: &str) -> Option<(usize, usize)> {
    let lower = html.to_ascii_lowercase();
    let start = find_tag(&lower, name, 0)?;
    let close = format!("</{name}");
    let end = match lower[start..].find(&close) {
        Some(c) => {
            let c = start + c;
            lower[c..].find('>').map_or(html.len(), |e| c + e + 1)
        }
        None => html.len(),
    };
    Some((start, end))
}

/// Remove every `<name>...</name>` element.
fn remove_elements(html: &str, name: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some((start, end)) = element_span(rest, name) {
        out.push_str(&rest[..start]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

pub(crate) type Attrs = Vec<(String, Option<String>)>;

/// One piece of an HTML string.
pub(crate) enum Piece<'a> {
    /// Text between tags.
    Text(&'a str),
    /// A start tag: lowercase name, attributes, self-closing flag.
    Start(String, Attrs, bool),
    /// An end tag (lowercase name) with its source text.
    End(String, &'a str),
    /// A comment, a declaration or a stray `<`, as in the source.
    Other(&'a str),
}

/// Split `html` into text, start tags, end tags and other markup.
pub(crate) fn pieces(html: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = html;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let lt = rest.find('<').unwrap_or(rest.len());
        let (piece, len) = if lt > 0 {
            (Piece::Text(&rest[..lt]), lt)
        } else if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(rest.len(), |e| e + 3);
            (Piece::Other(&rest[..end]), end)
        } else if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            let (name, attrs, self_closing, len) = parse_tag(rest);
            (Piece::Start(name, attrs, self_closing), len)
        } else {
            let end = rest.find('>').map_or(rest.len(), |e| e + 1);
            let raw = &rest[..end];
            match raw.strip_prefix("</") {
                Some(n) => {
                    let name = n.trim_end_matches('>').trim().to_ascii_lowercase();
                    (Piece::End(name, raw), end)
                }
                None => (Piece::Other(raw), end),
            }
        };
        rest = &rest[len..];
        Some(piece)
    })
}

/// Write a start tag.
pub(crate) fn write_tag(out: &mut String, name: &str, attrs: &Attrs, self_closing: bool) {
    out.push('<');
    out.push_str(name);
    for (k, v) in attrs {
        out.push(' ');
        out.push_str(k);
        if let Some(v) = v {
            out.push_str("=\"");
            out.push_str(&v.replace('"', "&quot;"));
            out.push('"');
        }
    }
    out.push_str(if self_closing { "/>" } else { ">" });
}

/// Elements without content and end tag.
const VOID_ELEMENTS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Call `f` for each start tag with its name and attributes. If `f`
/// returns text, the content of the element becomes this text. `f` can
/// change the attributes of such an element. Nested markup in the old
/// content is removed with it, so the tags stay paired.
pub(crate) fn replace_content(
    html: &str,
    mut f: impl FnMut(&str, &mut Attrs) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(html.len());
    // Name of the element whose content is skipped and the depth of
    // nested elements with the same name.
    let mut skip: Option<(String, usize)> = None;
    for piece in pieces(html) {
        if let Some((name, depth)) = &mut skip {
            match &piece {
                Piece::Start(n, _, false) if n == name => *depth += 1,
                Piece::End(n, raw) if n == name => {
                    *depth -= 1;
                    if *depth == 0 {
                        out.push_str(raw);
                        skip = None;
                    }
                }
                _ => {}
            }
            continue;
        }
        match piece {
            Piece::Text(t) | Piece::End(_, t) | Piece::Other(t) => out.push_str(t),
            Piece::Start(name, mut attrs, self_closing) => {
                let text = f(&name, &mut attrs);
                write_tag(&mut out, &name, &attrs, self_closing);
                if let Some(text) = text {
                    if !self_closing && !VOID_ELEMENTS.contains(&name.as_str()) {
                        out.push_str(&escape(&text));
                        skip = Some((name, 1));
                    }
                }
            }
        }
    }
    out
}

/// Call `f` for each start tag and write the tag again with the changed
/// attributes. Text, end tags, comments and declarations stay as they are.
fn rewrite_tags(html: &str, mut f: impl FnMut(&str, &mut Attrs)) -> String {
    let mut out = String::with_capacity(html.len());
    for piece in pieces(html) {
        match piece {
            Piece::Text(t) | Piece::End(_, t) | Piece::Other(t) => out.push_str(t),
            Piece::Start(name, mut attrs, self_closing) => {
                f(&name, &mut attrs);
                write_tag(&mut out, &name, &attrs, self_closing);
            }
        }
    }
    out
}

/// Parse a start tag at the start of `s`. Return the lowercase name, the
/// attributes, the self-closing flag and the length of the tag.
fn parse_tag(s: &str) -> (String, Attrs, bool, usize) {
    let b = s.as_bytes();
    let mut i = 1;
    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
        i += 1;
    }
    let name = s[1..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut self_closing = false;
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i] == b'>' {
            i += 1;
            break;
        }
        if b[i] == b'/' {
            self_closing = true;
            i += 1;
            continue;
        }
        let k_start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let key = s[k_start..i].to_string();
        self_closing = false;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let v_start = i + 1;
                i = v_start;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                let v = s[v_start..i].to_string();
                i = (i + 1).min(b.len());
                Some(v)
            } else {
                let v_start = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                Some(s[v_start..i].to_string())
            }
        } else {
            None
        };
        if !key.is_empty() {
            attrs.push((key, value));
        }
    }
    (name, attrs, self_closing, i)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn band<'a>() -> Band<'a> {
        Band {
            font_name: "Arial",
            font_size: 12,
            ..Band::default()
        }
    }

    const M: Margins = Margins {
        top: 20.0,
        bottom: 15.0,
        left: 10.0,
        right: 5.0,
    };

    #[test]
    fn page_variables() {
        assert_eq!(
            text_vars("[page]/[topage] [toPage]"),
            "<span class=\"pageNumber\"></span>/<span class=\"totalPages\"></span> \
             <span class=\"totalPages\"></span>"
        );
        assert_eq!(text_vars("[title]"), "<span class=\"title\"></span>");
        assert_eq!(text_vars("[webpage]"), "<span class=\"url\"></span>");
        assert_eq!(
            text_vars("[isodate] [time]")
                .matches("class=\"date\"")
                .count(),
            2
        );
        assert_eq!(text_vars("from [frompage]"), "from 1");
    }

    #[test]
    fn unsupported_and_unknown_variables() {
        assert_eq!(text_vars("a[section]b"), "ab");
        assert_eq!(text_vars("[unknown] [x"), "[unknown] [x");
    }

    #[test]
    fn text_is_escaped() {
        assert_eq!(text_vars("<b>&</b>"), "&lt;b&gt;&amp;&lt;/b&gt;");
    }

    #[test]
    fn russian_text_kept() {
        assert_eq!(
            text_vars("Стр. [page] из [toPage]"),
            "Стр. <span class=\"pageNumber\"></span> из <span class=\"totalPages\"></span>"
        );
    }

    #[test]
    fn empty_band_has_no_template() {
        assert_eq!(template(&band(), Edge::Header, M, None).unwrap(), None);
    }

    #[test]
    fn text_template_has_font_margins_and_line() {
        let b = Band {
            right: Some("[page]"),
            font_name: "DejaVu Sans",
            font_size: 9,
            line: true,
            spacing_mm: 3.0,
            ..band()
        };
        let t = template(&b, Edge::Footer, M, None).unwrap().unwrap();
        assert!(t.contains("font-family:'DejaVu Sans'"), "{t}");
        assert!(t.contains("font-size:9pt"), "{t}");
        assert!(t.contains("height:15mm"), "{t}");
        assert!(t.contains("padding:0 5mm 0 10mm"), "{t}");
        assert!(t.contains("border-top:1px solid black"), "{t}");
        assert!(t.contains("padding-top:3mm"), "{t}");
        assert!(t.contains("-webkit-print-color-adjust:exact"), "{t}");
        assert!(t.contains("pageNumber"), "{t}");
    }

    #[test]
    fn header_sits_on_the_body() {
        let b = Band {
            left: Some("x"),
            line: true,
            ..band()
        };
        let t = template(&b, Edge::Header, M, None).unwrap().unwrap();
        assert!(t.contains("height:20mm"));
        assert!(t.contains("justify-content:flex-end"));
        assert!(t.contains("border-bottom:1px solid black"));
    }

    #[test]
    fn font_name_cannot_break_the_style() {
        let b = Band {
            left: Some("x"),
            font_name: "A'\"><script>",
            ..band()
        };
        let t = template(&b, Edge::Header, M, None).unwrap().unwrap();
        assert!(t.contains("font-family:'Ascript'"), "{t}");
    }

    #[test]
    fn remote_band_is_rejected() {
        for src in [
            "http://127.0.0.1/",
            "https://example.org/h.html",
            "ftp://x/h",
        ] {
            let b = Band {
                html: Some(src),
                ..band()
            };
            let e = template(&b, Edge::Header, M, None).unwrap_err();
            assert!(e.contains("header-html: only local files"), "{e}");
        }
    }

    #[test]
    fn local_paths() {
        assert_eq!(
            local_path("/tmp/h.html").unwrap(),
            PathBuf::from("/tmp/h.html")
        );
        assert_eq!(local_path("h.html").unwrap(), PathBuf::from("h.html"));
        assert_eq!(
            local_path("file:///tmp/%D0%B0%20b.html").unwrap(),
            PathBuf::from("/tmp/а b.html")
        );
        assert_eq!(
            local_path("file:///tmp/h.html?page=1#top").unwrap(),
            PathBuf::from("/tmp/h.html")
        );
        assert_eq!(
            local_path("file:///tmp/a%23b.html#x").unwrap(),
            PathBuf::from("/tmp/a#b.html")
        );
        assert_eq!(
            local_path("/tmp/a#b?.html").unwrap(),
            PathBuf::from("/tmp/a#b?.html")
        );
    }

    #[test]
    fn scripts_and_events_removed() {
        let html = "<html><head><script>function subst(){}</script></head>\
                    <body onload=\"subst()\"><p ONCLICK='x()' id=\"a\">Стр. <span class=\"page\"></span>\
                    </p><SCRIPT type=\"text/javascript\">alert(1)</SCRIPT></body></html>";
        let out = clean_html(html, Path::new("/"));
        assert!(!out.to_ascii_lowercase().contains("script"), "{out}");
        assert!(!out.to_ascii_lowercase().contains("onclick"), "{out}");
        assert!(!out.contains("onload"), "{out}");
        assert!(out.contains("id=\"a\""), "{out}");
        assert!(out.contains("Стр. "), "{out}");
    }

    #[test]
    fn classes_mapped() {
        let html = "<body><span class=\"page\"></span><span class=\"x topage\"></span>\
                    <span class='webpage'></span><span class=\"title\"></span></body>";
        let out = clean_html(html, Path::new("/"));
        assert!(out.contains("class=\"page pageNumber\""), "{out}");
        assert!(out.contains("class=\"x topage totalPages\""), "{out}");
        assert!(out.contains("class=\"webpage url\""), "{out}");
        assert!(out.contains("class=\"title\""), "{out}");
    }

    #[test]
    fn frompage_gets_first_page_number() {
        let html = "<body>from <span class=\"frompage\">?<b>x</b></span> to \
                    <span class=\"topage\"></span></body>";
        let out = clean_html(html, Path::new("/"));
        assert!(
            out.starts_with("from <span class=\"frompage\">1</span> to "),
            "{out}"
        );
    }

    #[test]
    fn styles_kept_and_body_extracted() {
        let html = "<html><head><title>T</title><style>.a{color:red}</style></head>\
                    <body style=\"margin:0\"><div class=\"a\">A</div></body></html>";
        let out = clean_html(html, Path::new("/"));
        assert_eq!(out, "<style>.a{color:red}</style><div class=\"a\">A</div>");
    }

    #[test]
    fn local_image_inlined() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("logo.png"), [1u8, 2, 3]).unwrap();
        let html =
            "<body><img src=\"logo.png\" width=\"10\"><img src=\"data:image/png;base64,AA==\">\
                    <img src=\"https://example.org/x.png\"></body>";
        let out = clean_html(html, dir.path());
        assert!(out.contains("src=\"data:image/png;base64,AQID\""), "{out}");
        assert!(out.contains("src=\"data:image/png;base64,AA==\""), "{out}");
        assert!(out.contains("src=\"https://example.org/x.png\""), "{out}");
        assert!(out.contains("width=\"10\""), "{out}");
    }

    #[test]
    fn html_band_from_file_with_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.html");
        // "Стр" in windows-1251.
        std::fs::write(&path, b"<body><p>\xD1\xF2\xF0</p></body>").unwrap();
        let p = path.to_str().unwrap();
        let b = Band {
            html: Some(p),
            ..band()
        };
        let t = template(&b, Edge::Header, M, Some("windows-1251"))
            .unwrap()
            .unwrap();
        assert!(t.contains("<p>Стр</p>"), "{t}");
        let missing = Band {
            html: Some("/no/such/file.html"),
            ..band()
        };
        assert!(template(&missing, Edge::Header, M, None).is_err());
        let err = template(&b, Edge::Header, M, Some("no-such-charset")).unwrap_err();
        assert!(
            err.contains("invalid encoding name 'no-such-charset'"),
            "{err}"
        );
    }

    #[test]
    fn fit_sets_zoom_and_height_of_html_band() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.html");
        std::fs::write(&path, "<body><p style=\"height:1mm;\">x</p></body>").unwrap();
        let b = Band {
            html: Some(path.to_str().unwrap()),
            spacing_mm: 5.0,
            ..band()
        };
        let t = template(&b, Edge::Header, M, None).unwrap().unwrap();
        assert!(t.contains(GAP_ATTR), "{t}");
        assert!(t.contains("data-wk-zoom=\"\" style=\"zoom:1\""), "{t}");
        let f = fit(&t, 0.8, 25.1);
        assert!(f.contains("data-wk-zoom=\"\" style=\"zoom:0.8\""), "{f}");
        assert!(f.contains(";height:25.1mm;"), "{f}");
        assert!(!f.contains("height:20mm"), "{f}");
        // The band content keeps its own height.
        assert!(f.contains("<p style=\"height:1mm;\">x</p>"), "{f}");
        // A bad zoom does not break the style.
        assert!(fit(&t, f64::NAN, 20.0).contains("style=\"zoom:1\""));
        assert!(fit(&t, 0.0, 20.0).contains("style=\"zoom:1\""));
    }

    #[test]
    fn fit_on_text_band_changes_only_height() {
        let b = Band {
            left: Some("x"),
            ..band()
        };
        let t = template(&b, Edge::Footer, M, None).unwrap().unwrap();
        assert!(!t.contains("data-wk-zoom"), "{t}");
        let f = fit(&t, 0.8, 30.0);
        assert!(!f.contains("zoom"), "{f}");
        assert!(f.contains(";height:30mm;"), "{f}");
        assert_eq!(f.replace(";height:30mm;", ";height:15mm;"), t);
    }
}
