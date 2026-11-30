//! PDF output for wkhtmltopdf.
//!
//! This crate implements the `Converter` trait from `wkhtmltopdf-core` to
//! produce PDF documents from HTML sources, mirroring the role of
//! `PdfConverter` in the legacy C++ version
//! ([freeunitdev/wkhtmltopdf-legacy](https://github.com/freeunitdev/wkhtmltopdf-legacy)).
//!
//! HTML content is fetched from each [`PdfObject`]'s `page` field (either a
//! local file path or an HTTP/HTTPS URL) and rendered to PDF pages using
//! [`printpdf`].  The pages are assembled into a single multi-page document
//! with the size, orientation, margins, compression, and metadata specified
//! in the [`PdfGlobal`] settings.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use lopdf::Bookmark as LopdfBookmark;
use printpdf::{
    conformance::PdfConformance, deserialize::PdfWarnMsg, serialize::PdfSaveOptions,
    GeneratePdfOptions, PdfDocument,
};
use thiserror::Error;
use wkhtmltopdf_core::{ConvertError, Converter};
use wkhtmltopdf_settings::{
    ColorMode, HeaderFooter, LoadPage, Orientation, PageSize, PdfAConformance, PdfGlobal,
    PdfObject, ProxyType, TableOfContent, Unit, UnitReal,
};

// ---------------------------------------------------------------------------
// Public error type
// ---------------------------------------------------------------------------

/// Errors specific to PDF conversion.
#[derive(Debug, Error)]
pub enum PdfError {
    #[error("conversion failed: {0}")]
    Conversion(#[from] ConvertError),
}

// ---------------------------------------------------------------------------
// PdfConverter
// ---------------------------------------------------------------------------

/// Converts one or more HTML pages to a PDF document.
pub struct PdfConverter {
    global: PdfGlobal,
    objects: Vec<PdfObject>,
    backend: wkhtmltopdf_settings::RenderBackend,
}

impl PdfConverter {
    /// Create a new `PdfConverter` with the given global settings.
    pub fn new(global: PdfGlobal) -> Self {
        Self {
            global,
            objects: Vec::new(),
            backend: wkhtmltopdf_settings::RenderBackend::default(),
        }
    }

    /// Create a new `PdfConverter` that uses Chrome headless for rendering.
    pub fn with_backend(global: PdfGlobal, backend: wkhtmltopdf_settings::RenderBackend) -> Self {
        Self {
            global,
            objects: Vec::new(),
            backend,
        }
    }

    /// Add a page object (HTML source) to the conversion.
    pub fn add_object(&mut self, object: PdfObject) {
        self.objects.push(object);
    }

    /// Return the global settings.
    pub fn global(&self) -> &PdfGlobal {
        &self.global
    }
}

// ---------------------------------------------------------------------------
// Chrome headless backend
// ---------------------------------------------------------------------------

impl PdfConverter {
    /// Build the `Page.printToPDF` settings for one page object.
    fn chrome_options(&self, object: &PdfObject) -> wkhtmltopdf_core::ChromePdfOptions {
        // Portrait size: Chromium rotates the page itself when `landscape`
        // is set. `page_dimensions_mm` swaps the sides, so it is not used
        // here (a second rotation would give a portrait page).
        let (page_w_mm, page_h_mm) = named_page_size_mm(&self.global);
        let mm_to_in = |mm: f32| mm as f64 / 25.4;
        let margin = |m: &UnitReal| mm_to_in(unit_real_to_mm(m));

        wkhtmltopdf_core::ChromePdfOptions {
            page_width_inches: mm_to_in(page_w_mm),
            page_height_inches: mm_to_in(page_h_mm),
            margin_top_inches: margin(&self.global.margin.top),
            margin_bottom_inches: margin(&self.global.margin.bottom),
            margin_left_inches: margin(&self.global.margin.left),
            margin_right_inches: margin(&self.global.margin.right),
            print_background: object.web.background,
            landscape: matches!(self.global.orientation, Orientation::Landscape),
            js_delay: object.load.js_delay,
            print_media_type: object.load.print_media_type,
            window_status: object.load.window_status.clone(),
            enable_javascript: object.web.enable_javascript,
            user_style_sheet: object
                .web
                .user_style_sheet
                .as_deref()
                .and_then(|src| user_style_sheet(src, &object.load)),
            run_scripts: object.load.run_script.clone(),
            default_encoding: object.web.default_encoding.clone(),
            zoom: object.load.zoom,
            smart_shrinking: object.web.enable_intelligent_shrinking,
            ..wkhtmltopdf_core::ChromePdfOptions::default()
        }
    }

    /// Build the Chromium header and footer templates for one page object.
    fn chrome_bands(
        &self,
        object: &PdfObject,
    ) -> Result<(Option<String>, Option<String>), ConvertError> {
        use wkhtmltopdf_core::header_footer::{template, Band, Edge, Margins};

        let m = &self.global.margin;
        let margins = Margins {
            top: unit_real_to_mm(&m.top),
            bottom: unit_real_to_mm(&m.bottom),
            left: unit_real_to_mm(&m.left),
            right: unit_real_to_mm(&m.right),
        };
        fn band(hf: &HeaderFooter) -> Band<'_> {
            Band {
                left: hf.left.as_deref(),
                center: hf.center.as_deref(),
                right: hf.right.as_deref(),
                html: hf.html_url.as_deref(),
                font_name: &hf.font_name,
                font_size: hf.font_size,
                line: hf.line,
                spacing_mm: hf.spacing,
            }
        }
        let encoding = object.web.default_encoding.as_deref();
        // Chromium has no default encoding for remote pages, so a bad label
        // is checked here even when no file uses it.
        if let Some(enc) = encoding.filter(|e| !wkhtmltopdf_core::charset::valid_label(e)) {
            return Err(ConvertError::Render(format!(
                "invalid encoding name '{enc}'"
            )));
        }
        let header = template(&band(&object.header), Edge::Header, margins, encoding);
        let footer = template(&band(&object.footer), Edge::Footer, margins, encoding);
        Ok((
            header.map_err(ConvertError::Render)?,
            footer.map_err(ConvertError::Render)?,
        ))
    }

    /// Render all page objects using Chrome's `--print-to-pdf` and merge them.
    fn convert_chrome(&self) -> Result<Vec<u8>, ConvertError> {
        use wkhtmltopdf_core::{
            chrome_print_numbered, chrome_print_to_pdf, uses_page_vars, HtmlInput, PageNumbering,
        };

        let mut jobs: Vec<(HtmlInput, wkhtmltopdf_core::ChromePdfOptions)> = Vec::new();

        for object in &self.objects {
            // Skip TOC objects for Chrome backend (Chrome renders real HTML).
            if object.is_table_of_content {
                continue;
            }

            let page_src = match &object.page {
                Some(p) => p.clone(),
                None => continue,
            };

            let input = chrome_input(page_src)?;

            let (header_template, footer_template) = self.chrome_bands(object)?;
            let opts = wkhtmltopdf_core::ChromePdfOptions {
                header_template,
                footer_template,
                ..self.chrome_options(object)
            };
            jobs.push((input, opts));
        }

        if jobs.is_empty() {
            return Err(ConvertError::Render(
                "no pages to convert: add at least one PdfObject with a page URL".into(),
            ));
        }

        let render = |e: wkhtmltopdf_core::RenderError| ConvertError::Render(e.to_string());
        let mut pdf_parts: Vec<Vec<u8>> = Vec::new();
        for (input, opts) in &jobs {
            pdf_parts.push(chrome_print_to_pdf(input, opts).map_err(render)?);
        }

        // Chromium counts the pages of each input from 1. With several
        // inputs, `[page]` and `[topage]` must count the whole document, so
        // the inputs with these variables are printed again with fixed
        // page numbers.
        if jobs.len() > 1 {
            let uses = |o: &wkhtmltopdf_core::ChromePdfOptions| {
                [&o.header_template, &o.footer_template]
                    .into_iter()
                    .flatten()
                    .any(|t| uses_page_vars(t))
            };
            if jobs.iter().any(|(_, o)| uses(o)) {
                let counts = pdf_parts
                    .iter()
                    .map(|p| lopdf::Document::load_mem(p).map(|d| d.get_pages().len() as u32))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| ConvertError::Render(format!("count pages: {e}")))?;
                let total: u32 = counts.iter().sum();
                let mut first = 1;
                for (i, (input, opts)) in jobs.iter().enumerate() {
                    if uses(opts) {
                        let opts = wkhtmltopdf_core::ChromePdfOptions {
                            numbering: Some(PageNumbering {
                                first,
                                total,
                                pages: counts[i],
                            }),
                            ..opts.clone()
                        };
                        let pages = chrome_print_numbered(input, &opts).map_err(render)?;
                        pdf_parts[i] = merge_pdfs(&pages)
                            .map_err(|e| ConvertError::Render(format!("merge Chrome PDFs: {e}")))?;
                    }
                    first += counts[i];
                }
            }
        }

        // If there's only one part, return it directly.
        if pdf_parts.len() == 1 {
            return Ok(pdf_parts.remove(0));
        }

        merge_pdfs(&pdf_parts).map_err(|e| ConvertError::Render(format!("merge Chrome PDFs: {e}")))
    }
}

/// Name of the graphics state that [`grayscale_pdf`] adds to each page.
const GRAY_STATE: &[u8] = b"WkhtmltopdfGray";

/// Make each page of `pdf` gray (`--grayscale`).
///
/// A gray rectangle with the `Color` blend mode covers each page. The
/// result has the luminosity of the page and no hue, so text, vector
/// graphics and images become gray. Text stays text. A CSS filter on the
/// page is not used: Chromium prints a filtered page as one image.
fn grayscale_pdf(pdf: &[u8]) -> Result<Vec<u8>, lopdf::Error> {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::load_mem(pdf)?;
    let state = doc.add_object(dictionary! {
        "Type" => "ExtGState",
        "BM" => "Color",
        "ca" => 1,
        "CA" => 1,
    });
    for page_id in doc.get_pages().into_values().collect::<Vec<_>>() {
        let media_box = page_box(&doc, page_id)?;
        let (x0, y0, x1, y1) = (media_box[0], media_box[1], media_box[2], media_box[3]);
        let (w, h) = (x1 - x0, y1 - y0);
        // Chromium leaves the page background transparent. In the isolated
        // group, the Color blend over a transparent backdrop gives the gray
        // of the cover, so the page gets a white background first.
        let fill = format!("q 1 g {x0} {y0} {w} {h} re f Q q\n");
        let open = doc.add_object(Stream::new(dictionary! {}, fill.into_bytes()));
        let cover = format!(
            "Q q /{} gs 0.5 g {x0} {y0} {w} {h} re f Q\n",
            String::from_utf8_lossy(GRAY_STATE)
        );
        let close = doc.add_object(Stream::new(dictionary! {}, cover.into_bytes()));

        // The resources of the page, with the graphics state.
        let mut resources = match doc.get_page_resources(page_id)? {
            (Some(d), _) => d.clone(),
            (None, ids) => match ids.first() {
                Some(id) => doc.get_dictionary(*id)?.clone(),
                None => lopdf::Dictionary::new(),
            },
        };
        let mut states = match resources.get(b"ExtGState") {
            Ok(Object::Reference(id)) => doc.get_dictionary(*id)?.clone(),
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => lopdf::Dictionary::new(),
        };
        states.set(GRAY_STATE, Object::Reference(state));
        resources.set("ExtGState", Object::Dictionary(states));

        let page = doc.get_dictionary_mut(page_id)?;
        let mut contents = vec![Object::Reference(open)];
        match page.get(b"Contents") {
            Ok(Object::Array(a)) => contents.extend(a.iter().cloned()),
            Ok(c) => contents.push(c.clone()),
            Err(_) => {}
        }
        contents.push(Object::Reference(close));
        page.set("Contents", Object::Array(contents));
        page.set("Resources", Object::Dictionary(resources));
        if !page.has(b"Group") {
            page.set(
                "Group",
                dictionary! { "Type" => "Group", "S" => "Transparency", "CS" => "DeviceRGB" },
            );
        }
    }
    let mut buf = Vec::new();
    doc.save_to(&mut buf)?;
    Ok(buf)
}

/// The `MediaBox` of a page, also when the page inherits it.
fn page_box(doc: &lopdf::Document, page_id: lopdf::ObjectId) -> Result<[f32; 4], lopdf::Error> {
    let mut node = doc.get_dictionary(page_id)?;
    loop {
        if let Ok(b) = node.get(b"MediaBox") {
            let b = match b {
                lopdf::Object::Reference(id) => doc.get_object(*id)?,
                other => other,
            };
            let v: Vec<f32> = b
                .as_array()?
                .iter()
                .map(|o| o.as_float().or_else(|_| o.as_i64().map(|i| i as f32)))
                .collect::<Result<_, _>>()?;
            if let [x0, y0, x1, y1] = v[..] {
                return Ok([x0, y0, x1, y1]);
            }
            return Err(lopdf::Error::DictKey("MediaBox".into()));
        }
        let parent = node.get(b"Parent")?.as_reference()?;
        node = doc.get_dictionary(parent)?;
    }
}

/// Join several PDF files into one, in order.
///
/// The objects of each next file get new numbers after the objects of the
/// first file. Its pages move into the page tree of the first file. The
/// catalog and the page tree of the next files are then unreferenced and
/// removed.
///
/// Chromium writes the targets of `#anchor` links to the `/Dests` dictionary
/// of the catalog. The names of all files go into one dictionary. A name that
/// is already taken gets a new name, and the links of its file follow.
fn merge_pdfs(parts: &[Vec<u8>]) -> Result<Vec<u8>, lopdf::Error> {
    use lopdf::{Dictionary, Document, Object};

    /// Attributes that a page can inherit from its page tree node.
    const INHERITED: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

    let mut base = Document::load_mem(&parts[0])?;
    let root_pages = base.catalog()?.get(b"Pages")?.as_reference()?;
    let mut dests = catalog_dests(&base).unwrap_or_default();

    for part in &parts[1..] {
        let mut other = Document::load_mem(part)?;
        other.renumber_objects_with(base.max_id + 1);
        if let Some(theirs) = catalog_dests(&other) {
            let mut renames: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            for (name, target) in theirs.iter() {
                let mut new = name.clone();
                let mut n = 0;
                while dests.has(&new) {
                    n += 1;
                    new = [name.as_slice(), format!("~{n}").as_bytes()].concat();
                }
                if new != *name {
                    renames.push((name.clone(), new.clone()));
                }
                dests.set(new, target.clone());
            }
            if !renames.is_empty() {
                for obj in other.objects.values_mut() {
                    if let Object::Dictionary(d) = obj {
                        rename_dests(d, &renames);
                    }
                }
            }
        }
        let page_ids: Vec<lopdf::ObjectId> = other.get_pages().into_values().collect();

        // Copy inherited attributes to the page before it gets a new parent.
        let mut pages: Vec<(lopdf::ObjectId, Dictionary)> = Vec::new();
        for id in page_ids {
            let mut page = other.get_dictionary(id)?.clone();
            let mut parent = page.get(b"Parent").and_then(Object::as_reference).ok();
            while let Some(pid) = parent {
                let node = other.get_dictionary(pid)?;
                for key in INHERITED {
                    if !page.has(key) {
                        if let Ok(v) = node.get(key) {
                            page.set(key, v.clone());
                        }
                    }
                }
                parent = node.get(b"Parent").and_then(Object::as_reference).ok();
            }
            page.set("Parent", Object::Reference(root_pages));
            pages.push((id, page));
        }

        base.max_id = other.max_id;
        base.objects.extend(other.objects);
        let tree = base.get_dictionary_mut(root_pages)?;
        let mut kids = tree.get(b"Kids")?.as_array()?.clone();
        let count = tree.get(b"Count")?.as_i64()? + pages.len() as i64;
        kids.extend(pages.iter().map(|(id, _)| Object::Reference(*id)));
        tree.set("Kids", kids);
        tree.set("Count", count);
        for (id, page) in pages {
            base.objects.insert(id, Object::Dictionary(page));
        }
    }

    if !dests.is_empty() {
        let id = base.add_object(Object::Dictionary(dests));
        base.catalog_mut()?.set("Dests", Object::Reference(id));
    }
    base.prune_objects();
    let mut buf = Vec::new();
    base.save_to(&mut buf)?;
    Ok(buf)
}

/// The `/Dests` dictionary of the catalog (named link targets).
fn catalog_dests(doc: &lopdf::Document) -> Option<lopdf::Dictionary> {
    use lopdf::Object;
    match doc.catalog().ok()?.get(b"Dests").ok()? {
        Object::Dictionary(d) => Some(d.clone()),
        Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
        _ => None,
    }
}

/// Rename the destination names in a link or a GoTo action.
fn rename_dests(d: &mut lopdf::Dictionary, renames: &[(Vec<u8>, Vec<u8>)]) {
    use lopdf::Object;
    let is_goto = d.get(b"S").ok().and_then(|s| s.as_name().ok()) == Some(b"GoTo".as_slice());
    for key in [b"Dest".as_slice(), b"D".as_slice()] {
        if key == b"D" && !is_goto {
            continue;
        }
        if let Ok(Object::Name(old)) = d.get(key) {
            if let Some((_, new)) = renames.iter().find(|(o, _)| o == old) {
                d.set(key, Object::Name(new.clone()));
            }
        }
    }
    if let Ok(Object::Dictionary(action)) = d.get_mut(b"A") {
        rename_dests(action, renames);
    }
}

// ---------------------------------------------------------------------------
// WebKit native backend
// ---------------------------------------------------------------------------

impl PdfConverter {
    /// Render all page objects using the native WebKit engine.
    fn convert_webkit(&self) -> Result<Vec<u8>, ConvertError> {
        use wkhtmltopdf_core::{webkit_print_to_pdf, HtmlInput, WebkitPdfOptions};

        let (page_w_mm, page_h_mm) = page_dimensions_mm(&self.global);
        let margin_top_mm = unit_real_to_mm(&self.global.margin.top);
        let margin_bottom_mm = unit_real_to_mm(&self.global.margin.bottom);
        let margin_left_mm = unit_real_to_mm(&self.global.margin.left);
        let margin_right_mm = unit_real_to_mm(&self.global.margin.right);

        let opts = WebkitPdfOptions {
            page_width_mm: page_w_mm as f64,
            page_height_mm: page_h_mm as f64,
            margin_top_mm: margin_top_mm as f64,
            margin_bottom_mm: margin_bottom_mm as f64,
            margin_left_mm: margin_left_mm as f64,
            margin_right_mm: margin_right_mm as f64,
            print_backgrounds: true,
            js_delay_ms: self.objects.first().map(|o| o.load.js_delay).unwrap_or(200),
        };

        let mut pdf_parts: Vec<Vec<u8>> = Vec::new();

        for object in &self.objects {
            if object.is_table_of_content {
                continue;
            }

            let page_src = match &object.page {
                Some(p) => p.clone(),
                None => continue,
            };

            let input = if page_src.starts_with("http://") || page_src.starts_with("https://") {
                HtmlInput::Url(page_src)
            } else {
                HtmlInput::File(page_src.into())
            };

            let pdf_bytes = webkit_print_to_pdf(&input, &opts)
                .map_err(|e| ConvertError::Render(e.to_string()))?;

            pdf_parts.push(pdf_bytes);
        }

        if pdf_parts.is_empty() {
            return Err(ConvertError::Render(
                "no pages to convert: add at least one PdfObject with a page URL".into(),
            ));
        }

        if pdf_parts.len() == 1 {
            return Ok(pdf_parts.into_iter().next().unwrap());
        }

        // Merge multiple PDFs using lopdf.
        let mut base_doc = lopdf::Document::load_mem(&pdf_parts[0])
            .map_err(|e| ConvertError::Render(format!("failed to parse WebKit PDF output: {e}")))?;

        for part in &pdf_parts[1..] {
            let other = lopdf::Document::load_mem(part).map_err(|e| {
                ConvertError::Render(format!("failed to parse WebKit PDF output: {e}"))
            })?;
            let other_pages: Vec<lopdf::ObjectId> = other.page_iter().collect();
            for &page_id in &other_pages {
                if let Ok(page_obj) = other.get_object(page_id) {
                    base_doc.add_object(page_obj.clone());
                }
            }
        }

        let mut buf: Vec<u8> = Vec::new();
        base_doc
            .save_to(&mut std::io::Cursor::new(&mut buf))
            .map_err(|e| ConvertError::Render(format!("failed to save merged WebKit PDF: {e}")))?;

        Ok(buf)
    }
}

// ---------------------------------------------------------------------------
// Converter implementation
// ---------------------------------------------------------------------------

impl Converter for PdfConverter {
    /// Render all added page objects to a PDF and return the raw PDF bytes.
    ///
    /// Each [`PdfObject`] whose `page` field is `Some` is fetched (from a
    /// local file or an HTTP/HTTPS URL) and rendered to one or more PDF
    /// pages.  Objects with `is_table_of_content = true` have their HTML
    /// auto-generated from the headings found in the other page objects.
    /// The resulting pages are assembled into a single document with the
    /// settings from [`PdfGlobal`].
    fn convert(&self) -> Result<Vec<u8>, ConvertError> {
        let pdf = self.convert_backend()?;
        if self.global.color_mode == ColorMode::Grayscale {
            return grayscale_pdf(&pdf)
                .map_err(|e| ConvertError::Render(format!("grayscale PDF: {e}")));
        }
        Ok(pdf)
    }
}

impl PdfConverter {
    /// The PDF of the selected backend, in color.
    fn convert_backend(&self) -> Result<Vec<u8>, ConvertError> {
        // -----------------------------------------------------------------------
        // Browser-based backends: delegate PDF generation to an external engine.
        // -----------------------------------------------------------------------
        if self.backend == wkhtmltopdf_settings::RenderBackend::Chrome {
            return self.convert_chrome();
        }
        if self.backend == wkhtmltopdf_settings::RenderBackend::Webkit {
            return self.convert_webkit();
        }

        // -----------------------------------------------------------------------
        // printpdf backend: pure-Rust HTML→PDF rendering
        // -----------------------------------------------------------------------

        // Determine page dimensions in mm, accounting for orientation.
        let (page_w, page_h) = page_dimensions_mm(&self.global);

        // Build rendering options.
        let opts = GeneratePdfOptions {
            page_width: Some(page_w),
            page_height: Some(page_h),
            margin_top: Some(unit_real_to_mm(&self.global.margin.top)),
            margin_right: Some(unit_real_to_mm(&self.global.margin.right)),
            margin_bottom: Some(unit_real_to_mm(&self.global.margin.bottom)),
            margin_left: Some(unit_real_to_mm(&self.global.margin.left)),
            ..Default::default()
        };

        // Shared template context for all page objects.
        let date = current_date_string();
        let title = self.global.document_title.clone().unwrap_or_default();

        // -----------------------------------------------------------------------
        // TOC support: pre-fetch HTML and collect headings from non-TOC objects.
        // -----------------------------------------------------------------------
        let has_toc = self.objects.iter().any(|o| o.is_table_of_content);

        // Find TOC settings from the first TOC object (used for back-link injection).
        let toc_settings = self
            .objects
            .iter()
            .find(|o| o.is_table_of_content)
            .map(|o| &o.toc);
        let toc_depth = toc_settings.map(|t| t.depth).unwrap_or(3);
        let needs_back_links = toc_settings.map(|t| t.back_links).unwrap_or(false);

        // Pre-fetch HTML for all page objects (non-TOC only); TOC objects get None.
        let mut fetched: Vec<Option<String>> = Vec::new();
        for object in &self.objects {
            if object.is_table_of_content {
                fetched.push(None);
            } else if let Some(ref src) = object.page {
                fetched.push(Some(fetch_html(src, &object.load)?));
            } else {
                fetched.push(None);
            }
        }

        // Collect headings from all non-TOC pages.
        let all_headings: Vec<HeadingEntry> = if has_toc {
            fetched
                .iter()
                .filter_map(|h| h.as_ref())
                .flat_map(|html| extract_headings(html, toc_depth))
                .collect()
        } else {
            Vec::new()
        };

        // Render each page object.  While doing so, track (0-based first page,
        // headings) for objects that participate in the PDF outline.
        let mut combined: Option<PdfDocument> = None;
        let mut outline_entries: Vec<(usize, Vec<HeadingEntry>)> = Vec::new();

        for (object, pre_html) in self.objects.iter().zip(fetched.iter()) {
            let html = if object.is_table_of_content {
                // Generate the TOC HTML from the collected headings.
                generate_toc_html(&all_headings, &object.toc)
            } else {
                match pre_html {
                    Some(h) => {
                        if has_toc && needs_back_links {
                            inject_heading_anchors(h, &all_headings, toc_depth)
                        } else {
                            h.clone()
                        }
                    }
                    None => continue,
                }
            };

            let page_src = object.page.as_deref().unwrap_or("<toc>");

            // Inject header/footer bands if any settings are active.
            let header_band =
                build_band_html(&object.header, true, &date, &title, page_src, &object.load)?;
            let footer_band =
                build_band_html(&object.footer, false, &date, &title, page_src, &object.load)?;
            let html = if !header_band.is_empty() || !footer_band.is_empty() {
                inject_header_footer(
                    &html,
                    &header_band,
                    &footer_band,
                    object.header.spacing,
                    object.footer.spacing,
                )
            } else {
                html
            };

            // Record the first page index of this object (0-based) for outline use.
            let page_offset = combined.as_ref().map(|c| c.page_count()).unwrap_or(0);

            // Collect headings for the PDF outline from non-TOC objects that opt in.
            if self.global.outline && object.include_in_outline && !object.is_table_of_content {
                if let Some(html_src) = pre_html {
                    let headings = extract_headings(html_src, self.global.outline_depth);
                    if !headings.is_empty() {
                        outline_entries.push((page_offset, headings));
                    }
                }
            }

            let mut warnings = Vec::new();
            let doc = PdfDocument::from_html(
                &html,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &opts,
                &mut warnings,
            )
            .map_err(ConvertError::Render)?;

            match combined.take() {
                None => combined = Some(doc),
                Some(mut existing) => {
                    existing.append_document(doc);
                    combined = Some(existing);
                }
            }
        }

        let mut doc = combined.ok_or_else(|| {
            ConvertError::Render(
                "no pages to convert: add at least one PdfObject with a page URL".into(),
            )
        })?;

        // Apply document metadata.
        doc.metadata.info.document_title = self.global.document_title.clone().unwrap_or_default();
        doc.metadata.info.author = self.global.author.clone().unwrap_or_default();
        doc.metadata.info.subject = self.global.subject.clone().unwrap_or_default();

        // Apply PDF/A conformance.
        doc.metadata.info.conformance =
            pdf_a_conformance_to_printpdf(self.global.pdf_a_conformance);

        // Serialize to bytes with optional stream compression.
        let save_opts = PdfSaveOptions {
            optimize: self.global.use_compression,
            subset_fonts: true,
            secure: false,
            image_optimization: None,
        };
        let mut save_warnings: Vec<PdfWarnMsg> = Vec::new();
        let pdf_bytes = doc.save(&save_opts, &mut save_warnings);

        // -----------------------------------------------------------------------
        // Outline / bookmarks: embed hierarchical PDF bookmarks when enabled.
        // -----------------------------------------------------------------------
        if self.global.outline && !outline_entries.is_empty() {
            // Re-parse the PDF with lopdf so we can embed a proper outline tree.
            let mut lopdf_doc = lopdf::Document::load_mem(&pdf_bytes).map_err(|e| {
                ConvertError::Render(format!("failed to re-parse PDF for outline: {e}"))
            })?;

            add_outline_to_lopdf(&mut lopdf_doc, &outline_entries);

            // Write XML dump if requested.
            if let Some(ref outline_path) = self.global.dump_outline {
                validate_local_path(outline_path)?;
                let xml = build_outline_xml(&outline_entries);
                std::fs::write(outline_path, xml).map_err(ConvertError::Io)?;
            }

            // Re-serialize (lopdf preserves existing streams; no extra compression needed).
            let mut buf: Vec<u8> = Vec::new();
            lopdf_doc
                .save_to(&mut std::io::Cursor::new(&mut buf))
                .map_err(|e| {
                    ConvertError::Render(format!("failed to save PDF with outline: {e}"))
                })?;
            return Ok(buf);
        }

        // No outline: also write dump XML if requested (empty outline).
        if let Some(ref outline_path) = self.global.dump_outline {
            validate_local_path(outline_path)?;
            let xml = build_outline_xml(&[]);
            std::fs::write(outline_path, xml).map_err(ConvertError::Io)?;
        }

        Ok(pdf_bytes)
    }
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

/// Validate that a local file path does not contain path traversal components.
///
/// Returns an error if the path contains any `..` (parent-directory) component,
/// which could be used to escape the intended working directory.
fn validate_local_path(path: &str) -> Result<(), ConvertError> {
    use std::path::{Component, Path};
    for component in Path::new(path).components() {
        if matches!(component, Component::ParentDir) {
            return Err(ConvertError::Render(format!(
                "path traversal detected in file path: {path}"
            )));
        }
    }
    Ok(())
}

/// Fetch HTML content from a local file path or an HTTP/HTTPS URL,
/// applying the per-page network settings (proxy, auth, cookies, headers,
/// SSL verification).
fn fetch_html(source: &str, load: &LoadPage) -> Result<String, ConvertError> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let agent = build_http_agent(load)?;
        let mut request = agent.get(source);

        // Custom HTTP headers.
        for (name, value) in &load.custom_headers {
            request = request.header(name.as_str(), value.as_str());
        }

        // HTTP Basic authentication.
        if let (Some(user), Some(pass)) = (&load.username, &load.password) {
            use base64::Engine as _;
            let credentials =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
            request = request.header("Authorization", &format!("Basic {credentials}"));
        }

        // Cookies.
        if !load.cookies.is_empty() {
            let cookie_header = load
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            request = request.header("Cookie", &cookie_header);
        }

        let mut response = request
            .call()
            .map_err(|e| ConvertError::Render(format!("HTTP request failed: {e}")))?;
        response
            .body_mut()
            .read_to_string()
            .map_err(|e| ConvertError::Render(format!("failed to read HTTP response: {e}")))
    } else {
        validate_local_path(source)?;
        std::fs::read_to_string(source).map_err(ConvertError::Io)
    }
}

/// The text of the user style sheet: an `http(s)://` URL, a `file://`
/// URL or a local path. wkhtmltopdf 0.12 ignores a style sheet that does
/// not load. Here the conversion also goes on, with a warning.
fn user_style_sheet(src: &str, load: &LoadPage) -> Option<String> {
    let text = if src.starts_with("http://") || src.starts_with("https://") {
        fetch_html(src, load)
    } else {
        wkhtmltopdf_core::header_footer::local_path(src)
            .map_err(ConvertError::Render)
            .and_then(|p| std::fs::read_to_string(p).map_err(ConvertError::Io))
    };
    match text {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("Warning: --user-style-sheet {src}: {e}");
            None
        }
    }
}

/// Build a [`ureq::Agent`] configured with proxy and TLS settings from `load`.
fn build_http_agent(load: &LoadPage) -> Result<ureq::Agent, ConvertError> {
    // ureq's `disable_verification` disables the full TLS handshake check
    // (both certificate chain and hostname matching) as a single flag.  We
    // therefore disable verification when *either* ssl_verify_peer or
    // ssl_verify_host is turned off, since partial verification is not
    // supported by the underlying TLS backend.
    let disable_tls_verify = !load.ssl_verify_peer || !load.ssl_verify_host;
    let tls_config = ureq::tls::TlsConfig::builder()
        .disable_verification(disable_tls_verify)
        .build();

    // Without a limit, a server that does not answer blocks the conversion.
    let mut builder = ureq::Agent::config_builder()
        .tls_config(tls_config)
        .timeout_global(Some(wkhtmltopdf_core::chrome::default_timeout()));

    if let Some(proxy_url) = proxy_to_url(&load.proxy) {
        let proxy = ureq::Proxy::new(&proxy_url)
            .map_err(|e| ConvertError::Render(format!("invalid proxy URL '{proxy_url}': {e}")))?;
        builder = builder.proxy(Some(proxy));
    }

    Ok(builder.build().new_agent())
}

/// Convert a [`Proxy`] configuration to a proxy URL string for ureq.
///
/// Returns `None` when the proxy type is `None` or no host is configured.
fn proxy_to_url(proxy: &wkhtmltopdf_settings::Proxy) -> Option<String> {
    let host = proxy.host.as_deref()?;
    let scheme = match proxy.proxy_type {
        ProxyType::None => return None,
        ProxyType::Http => "http",
        ProxyType::Socks5 => "socks5",
    };
    let port_str = proxy.port.map(|p| format!(":{p}")).unwrap_or_default();
    Some(match (&proxy.username, &proxy.password) {
        (Some(user), Some(pass)) => format!("{scheme}://{user}:{pass}@{host}{port_str}"),
        (Some(user), None) => format!("{scheme}://{user}@{host}{port_str}"),
        _ => format!("{scheme}://{host}{port_str}"),
    })
}

/// Return the page width and height in millimetres, swapping the axes when
/// the orientation is `Landscape`.
fn page_dimensions_mm(global: &PdfGlobal) -> (f32, f32) {
    let (w, h) = named_page_size_mm(global);
    match global.orientation {
        Orientation::Portrait => (w, h),
        Orientation::Landscape => (h, w),
    }
}

/// Return the (width, height) in mm for the named page size, or the custom
/// dimensions when `PageSize::Custom` is selected.
fn named_page_size_mm(global: &PdfGlobal) -> (f32, f32) {
    // If the caller has supplied explicit custom dimensions, honour them.
    if let (Some(w), Some(h)) = (&global.size.width, &global.size.height) {
        return (unit_real_to_mm(w), unit_real_to_mm(h));
    }

    // Standard ISO/ANSI paper sizes (portrait, width × height in mm).
    match global.size.page_size {
        PageSize::A0 => (841.0, 1189.0),
        PageSize::A1 => (594.0, 841.0),
        PageSize::A2 => (420.0, 594.0),
        PageSize::A3 => (297.0, 420.0),
        PageSize::A4 => (210.0, 297.0),
        PageSize::A5 => (148.0, 210.0),
        PageSize::A6 => (105.0, 148.0),
        PageSize::A7 => (74.0, 105.0),
        PageSize::A8 => (52.0, 74.0),
        PageSize::A9 => (37.0, 52.0),
        PageSize::B0 => (1000.0, 1414.0),
        PageSize::B1 => (707.0, 1000.0),
        PageSize::B2 => (500.0, 707.0),
        PageSize::B3 => (353.0, 500.0),
        PageSize::B4 => (250.0, 353.0),
        PageSize::B5 => (176.0, 250.0),
        PageSize::B6 => (125.0, 176.0),
        PageSize::B7 => (88.0, 125.0),
        PageSize::B8 => (62.0, 88.0),
        PageSize::B9 => (44.0, 62.0),
        PageSize::B10 => (31.0, 44.0),
        PageSize::Letter => (215.9, 279.4),
        PageSize::Legal => (215.9, 355.6),
        PageSize::Executive => (184.2, 266.7),
        PageSize::Tabloid | PageSize::Ledger => (279.4, 431.8),
        // Custom without explicit dimensions defaults to A4.
        PageSize::Custom => (210.0, 297.0),
    }
}

/// Convert a [`UnitReal`] length to millimetres.
fn unit_real_to_mm(ur: &UnitReal) -> f32 {
    let v = ur.value as f32;
    match ur.unit {
        Unit::Millimeter => v,
        Unit::Centimeter => v * 10.0,
        Unit::Inch => v * 25.4,
        Unit::Point => v * (25.4 / 72.0),
        Unit::Pica => v * (25.4 / 6.0),
        // Pixels are device-dependent; use 96 dpi as a reasonable default.
        Unit::Pixel => v * (25.4 / 96.0),
    }
}

/// Map our [`PdfAConformance`] enum to printpdf's [`PdfConformance`].
fn pdf_a_conformance_to_printpdf(conformance: PdfAConformance) -> PdfConformance {
    match conformance {
        PdfAConformance::None => {
            PdfConformance::Custom(printpdf::conformance::CustomPdfConformance::default())
        }
        PdfAConformance::A1b => PdfConformance::A1B_2005_PDF_1_4,
        PdfAConformance::A2b => PdfConformance::A2B_2011_PDF_1_7,
        PdfAConformance::A3b => PdfConformance::A3_2012_PDF_1_7,
    }
}

// ---------------------------------------------------------------------------
// Header / footer rendering helpers
// ---------------------------------------------------------------------------

/// Return the current date formatted as `YYYY-MM-DD` (UTC) using only `std`.
fn current_date_string() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Gregorian calendar conversion from Unix timestamp (UTC).
    let mut days = secs / 86400;
    let mut year = 1970u32;
    loop {
        let days_in_year: u64 = if is_leap_year(year) { 366 } else { 365 };
        if days < days_in_year {
            break;
        }
        days -= days_in_year;
        year += 1;
    }
    let month_days: [u64; 12] = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u32;
    for &md in &month_days {
        if days < md {
            break;
        }
        days -= md;
        month += 1;
    }
    let day = days + 1;
    format!("{year:04}-{month:02}-{day:02}")
}

/// The chrome backend input for a page: an `http(s)://` URL, a `file://`
/// URL or a local path. Another scheme (`ftp://`) is an error. Without
/// this check it becomes a missing local file.
fn chrome_input(page_src: String) -> Result<wkhtmltopdf_core::HtmlInput, ConvertError> {
    use wkhtmltopdf_core::header_footer::local_path;
    use wkhtmltopdf_core::HtmlInput;

    if page_src.starts_with("http://") || page_src.starts_with("https://") {
        return Ok(HtmlInput::Url(page_src));
    }
    if page_src.starts_with("file://") {
        return Ok(HtmlInput::File(
            local_path(&page_src).map_err(ConvertError::Render)?,
        ));
    }
    if let Some((scheme, _)) = page_src.split_once("://") {
        let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            return Err(ConvertError::Render(format!(
                "unsupported URL scheme '{scheme}' in '{page_src}': \
                 use http://, https://, file:// or a local path"
            )));
        }
    }
    Ok(HtmlInput::File(page_src.into()))
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// Substitute template variables in a header/footer text string.
///
/// The following variables are recognised:
///
/// | Variable   | Replacement                                          |
/// |------------|------------------------------------------------------|
/// | `[page]`   | A CSS-counter `<span>` (rendered as current page #). |
/// | `[toPage]` | A CSS-counter `<span>` (rendered as total pages).    |
/// | `[date]`   | Current date in `YYYY-MM-DD` format.                 |
/// | `[title]`  | The document title from [`PdfGlobal`].               |
/// | `[url]`    | The URL/path of the page being rendered.             |
pub fn substitute_vars(text: &str, date: &str, title: &str, url: &str) -> String {
    text.replace("[page]", "<span class='_wk_page'></span>")
        .replace("[toPage]", "<span class='_wk_topage'></span>")
        .replace("[date]", date)
        .replace("[title]", title)
        .replace("[url]", url)
}

/// Build the HTML fragment for a header or footer band.
///
/// Returns an empty string when the band has no visible content (no text,
/// no HTML URL, and no separator line).
pub fn build_band_html(
    hf: &HeaderFooter,
    is_header: bool,
    date: &str,
    title: &str,
    url: &str,
    load: &LoadPage,
) -> Result<String, ConvertError> {
    let has_text = hf.left.is_some() || hf.center.is_some() || hf.right.is_some();
    let has_html = hf.html_url.is_some();

    if !has_text && !has_html && !hf.line {
        return Ok(String::new());
    }

    let position = if is_header { "top:0" } else { "bottom:0" };
    let border = if hf.line {
        if is_header {
            "border-bottom:1px solid black;"
        } else {
            "border-top:1px solid black;"
        }
    } else {
        ""
    };

    let band_html = if let Some(ref html_url) = hf.html_url {
        // Fetch the HTML-based header/footer, apply variable substitution.
        let raw = fetch_html(html_url, load)?;
        substitute_vars(&raw, date, title, url)
    } else {
        let left = substitute_vars(hf.left.as_deref().unwrap_or(""), date, title, url);
        let center = substitute_vars(hf.center.as_deref().unwrap_or(""), date, title, url);
        let right = substitute_vars(hf.right.as_deref().unwrap_or(""), date, title, url);
        format!(
            "<div style=\"display:flex;justify-content:space-between;width:100%;\">\
             <span style=\"text-align:left;\">{left}</span>\
             <span style=\"flex:1;text-align:center;\">{center}</span>\
             <span style=\"text-align:right;\">{right}</span>\
             </div>"
        )
    };

    Ok(format!(
        "<div class=\"_wk_band\" style=\"position:fixed;left:0;right:0;{position};\
         {border}font-family:{font};font-size:{size}pt;\
         padding:1mm 5mm;box-sizing:border-box;\">{inner}</div>",
        font = hf.font_name,
        size = hf.font_size,
        inner = band_html,
    ))
}

/// Inject header and footer bands into an HTML document.
///
/// The bands are rendered as `position:fixed` elements so they appear on
/// every printed page.  Body margins are extended by `header_spacing` and
/// `footer_spacing` millimetres respectively to prevent content from being
/// obscured by the bands.
pub fn inject_header_footer(
    html: &str,
    header_band: &str,
    footer_band: &str,
    header_spacing: f32,
    footer_spacing: f32,
) -> String {
    if header_band.is_empty() && footer_band.is_empty() {
        return html.to_string();
    }

    // Estimate a reasonable band height so the body margin clears the band.
    // 8 mm comfortably fits a single text line at the default 12 pt font size
    // (~4.2 mm cap-height + padding).  The caller can widen it via `*_spacing`.
    const BAND_HEIGHT_MM: f32 = 8.0;
    let top_margin = if header_band.is_empty() {
        0.0
    } else {
        BAND_HEIGHT_MM + header_spacing
    };
    let bottom_margin = if footer_band.is_empty() {
        0.0
    } else {
        BAND_HEIGHT_MM + footer_spacing
    };

    let extra = format!(
        "<style>\
         ._wk_page::before{{content:counter(page);}}\
         ._wk_topage::before{{content:counter(pages);}}\
         @page{{counter-increment:page;}}\
         body{{margin-top:{top_margin}mm!important;margin-bottom:{bottom_margin}mm!important;}}\
         </style>\
         {header_band}{footer_band}"
    );

    // Inject immediately after the opening <body …> tag when present.
    if let Some(body_start) = html.find("<body") {
        if let Some(tag_end) = html[body_start..].find('>') {
            let insert_at = body_start + tag_end + 1;
            let mut result = html.to_string();
            result.insert_str(insert_at, &extra);
            return result;
        }
    }

    // Fallback: prepend before </body> if present.
    if let Some(pos) = html.find("</body>") {
        let mut result = html.to_string();
        result.insert_str(pos, &extra);
        return result;
    }

    // Last resort: wrap the whole content.
    format!("<html><head></head><body>{extra}{html}</body></html>")
}

// ---------------------------------------------------------------------------
// TOC generation helpers
// ---------------------------------------------------------------------------

/// A single heading entry extracted from an HTML document.
#[derive(Debug, Clone)]
pub struct HeadingEntry {
    /// Heading level (1 = `<h1>`, 2 = `<h2>`, …, 6 = `<h6>`).
    pub level: u32,
    /// Plain-text content of the heading.
    pub text: String,
    /// Anchor id used for linking (either from an existing `id=""` attribute
    /// or auto-generated from the heading text).
    pub anchor: String,
}

/// Precomputed lowercase opening-tag prefixes for h1…h6 (index 0 = h1).
const HEADING_OPEN_TAGS: [&str; 6] = ["<h1", "<h2", "<h3", "<h4", "<h5", "<h6"];

/// Precomputed lowercase closing tags for h1…h6 (index 0 = h1).
const HEADING_CLOSE_TAGS: [&str; 6] = ["</h1>", "</h2>", "</h3>", "</h4>", "</h5>", "</h6>"];

/// Extract heading elements from `html` up to `max_depth` levels (1–6).
///
/// Headings are returned in document order.  If a heading tag already has
/// an `id` attribute, that value is used as the anchor; otherwise a
/// URL-safe slug is derived from the heading text and made unique within
/// the returned list.
pub fn extract_headings(html: &str, max_depth: u32) -> Vec<HeadingEntry> {
    let mut entries: Vec<HeadingEntry> = Vec::new();
    let lower = html.to_ascii_lowercase();
    let max_depth = (max_depth.min(6)) as usize;
    let mut pos = 0;

    while pos < lower.len() {
        // Find the earliest heading tag (h1…h{max_depth}) starting at `pos`.
        let mut best: Option<(usize, usize)> = None;
        for (idx, tag) in HEADING_OPEN_TAGS.iter().enumerate().take(max_depth) {
            if let Some(rel) = lower[pos..].find(tag) {
                let abs = pos + rel;
                // The character immediately after the tag name must be a
                // delimiter (space, '>', newline) to avoid matching e.g. <h10>.
                let after = lower.as_bytes().get(abs + tag.len()).copied();
                if matches!(
                    after,
                    Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | None
                ) && best.is_none_or(|(bp, _)| abs < bp)
                {
                    best = Some((abs, idx));
                }
            }
        }

        let (tag_start, idx) = match best {
            Some(b) => b,
            None => break,
        };
        let level = (idx + 1) as u32;

        // Find the end of the opening tag.
        let gt_rel = match lower[tag_start..].find('>') {
            Some(o) => o,
            None => break,
        };
        let tag_end = tag_start + gt_rel;
        let opening_tag = &html[tag_start..=tag_end];

        // Find the closing tag and extract inner HTML.
        let close_tag = HEADING_CLOSE_TAGS[idx];
        let content_start = tag_end + 1;
        if let Some(close_rel) = lower[content_start..].find(close_tag) {
            let content_end = content_start + close_rel;
            let inner = &html[content_start..content_end];
            let text = strip_html_tags(inner).trim().to_string();

            if !text.is_empty() {
                let anchor = extract_id_attr(opening_tag)
                    .unwrap_or_else(|| make_unique_anchor(&slugify_text(&text), &entries));
                entries.push(HeadingEntry {
                    level,
                    text,
                    anchor,
                });
            }

            pos = content_end + close_tag.len();
        } else {
            pos = tag_start + 1;
        }
    }

    entries
}

/// Precomputed lowercase tag names for h1…h6 (index 0 = h1), used when
/// scanning for heading open-tags without the leading '<'.
const HEADING_TAG_NAMES: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];

/// Inject `id` attributes into heading tags (up to `max_depth`) that do not
/// already have one, using the anchors from `headings` (in document order).
///
/// This ensures that TOC forward-links (`href="#anchor"`) resolve correctly
/// when the TOC and the content are rendered together.
pub fn inject_heading_anchors(html: &str, headings: &[HeadingEntry], max_depth: u32) -> String {
    if headings.is_empty() {
        return html.to_string();
    }

    let lower = html.to_ascii_lowercase();
    let max_depth = (max_depth.min(6)) as usize;
    let mut result = String::with_capacity(html.len() + headings.len() * 24);
    let mut src_pos = 0;
    let mut entry_idx = 0;

    while src_pos < lower.len() && entry_idx < headings.len() {
        // Find the next '<'.
        let rel_lt = match lower[src_pos..].find('<') {
            Some(o) => o,
            None => break,
        };
        let abs_lt = src_pos + rel_lt;

        // Determine whether this '<' opens a heading tag h1…h{max_depth}.
        let mut found_level: Option<u32> = None;
        for (idx, tag_name) in HEADING_TAG_NAMES.iter().enumerate().take(max_depth) {
            let tag_end = abs_lt + 1 + tag_name.len();
            if tag_end <= lower.len() && &lower[abs_lt + 1..tag_end] == *tag_name {
                let after = lower.as_bytes().get(tag_end).copied();
                if matches!(
                    after,
                    Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | None
                ) {
                    found_level = Some((idx + 1) as u32);
                    break;
                }
            }
        }

        if let Some(_level) = found_level {
            // Find end of the opening tag.
            let rel_gt = match lower[abs_lt..].find('>') {
                Some(o) => o,
                None => break,
            };
            let abs_gt = abs_lt + rel_gt;
            let opening_tag = &html[abs_lt..=abs_gt];

            // Flush content before this tag.
            result.push_str(&html[src_pos..abs_lt]);

            // Inject `id` only when the tag has none yet.
            if extract_id_attr(opening_tag).is_none() {
                // Push everything up to (not including) the closing '>'.
                result.push_str(&html[abs_lt..abs_gt]);
                result.push_str(" id=\"");
                result.push_str(&headings[entry_idx].anchor);
                result.push_str("\">");
            } else {
                result.push_str(opening_tag);
            }

            src_pos = abs_gt + 1;
            entry_idx += 1;
        } else {
            // Not a heading tag – copy the '<' and advance.
            result.push_str(&html[src_pos..=abs_lt]);
            src_pos = abs_lt + 1;
        }
    }

    // Flush any remaining content.
    result.push_str(&html[src_pos..]);
    result
}

/// Generate a self-contained HTML page that renders as a Table of Contents.
///
/// Each entry in `headings` becomes one row with the heading text, an
/// optional dotted fill line, and an indented layout based on the heading
/// level.  When `toc.forward_links` is `true` each entry is wrapped in an
/// `<a href="#anchor">` link.
pub fn generate_toc_html(headings: &[HeadingEntry], toc: &TableOfContent) -> String {
    let indent_per_level: f32 = toc
        .indentation
        .trim_end_matches("em")
        .parse()
        .unwrap_or(1.0);

    let mut rows = String::new();
    for entry in headings {
        let indent = (entry.level.saturating_sub(1) as f32) * indent_per_level;
        // font_scale is applied once per level below h1.
        let scale = toc.font_scale.powi(entry.level.saturating_sub(1) as i32);

        let text_html = escape_html(&entry.text);
        let content = if toc.forward_links {
            format!(
                "<a href=\"#{anchor}\">{text}</a>",
                anchor = escape_html_attr(&entry.anchor),
                text = text_html,
            )
        } else {
            text_html
        };

        let dot_style = if toc.use_dotted_lines {
            ""
        } else {
            "visibility:hidden;"
        };
        rows.push_str(&format!(
            "<div class=\"_wk_toc_row\" style=\"margin-left:{indent:.2}em;font-size:{scale:.3}em;\">\
             <span class=\"_wk_toc_text\">{content}</span>\
             <span class=\"_wk_toc_dots\" style=\"{dot_style}\"></span>\
             </div>\n",
        ));
    }

    format!(
        "<!DOCTYPE html>\
         <html><head><meta charset=\"UTF-8\"><style>\
         body{{font-family:serif;margin:2em;}}\
         h1._wk_toc_title{{text-align:center;font-size:1.4em;margin-bottom:1em;}}\
         ._wk_toc_row{{display:flex;align-items:baseline;margin-bottom:0.3em;}}\
         ._wk_toc_text{{white-space:nowrap;}}\
         ._wk_toc_dots{{flex:1;border-bottom:1px dotted #000;margin:0 0.3em 0.15em;}}\
         a{{color:inherit;text-decoration:none;}}\
         </style></head><body>\
         <h1 class=\"_wk_toc_title\" id=\"_wk_toc\">{title}</h1>\
         {rows}\
         </body></html>",
        title = escape_html(&toc.caption_text),
        rows = rows,
    )
}

/// Return the default XSLT stylesheet used to render the TOC XML document.
///
/// This is the same default stylesheet that the original wkhtmltopdf uses.
/// It can be printed to stdout via the `--dump-default-toc-xsl` CLI flag so
/// that users can customise it and pass it back with `--xsl-style-sheet`.
pub fn default_toc_xsl() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8"?>
<xsl:stylesheet version="2.0"
  xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
  xmlns:outline="http://wkhtmltopdf.org/outline"
  xmlns="http://www.w3.org/1999/xhtml">
  <xsl:output doctype-public="-//W3C//DTD XHTML 1.0 Strict//EN"
    doctype-system="http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"
    indent="yes" />
  <xsl:template match="outline:outline">
    <html>
      <head>
        <title>Table of Contents</title>
        <meta http-equiv="Content-Type" content="text/html; charset=utf-8" />
        <style>
          h1 { text-align: center; font-size: 1.4em; }
          div { margin-top: 1em; }
          div div { margin-left: 1em; font-size: 0.8em; margin-top: 0; }
          span.dotfill {
            display: inline-block;
            border-bottom: 1px dotted black;
            flex: 1;
            margin: 0 0.3em 0.15em;
          }
          a { color: black; text-decoration: none; }
          div.toc-entry { display: flex; align-items: baseline; }
          div.toc-entry a { white-space: nowrap; }
          div.toc-entry span.page { white-space: nowrap; }
        </style>
      </head>
      <body>
        <h1><xsl:value-of select="@title"/></h1>
        <xsl:apply-templates select="outline:item/outline:item"/>
      </body>
    </html>
  </xsl:template>
  <xsl:template match="outline:item">
    <xsl:if test="@title!=''">
      <div class="toc-entry">
        <a>
          <xsl:if test="@link">
            <xsl:attribute name="href"><xsl:value-of select="@link"/></xsl:attribute>
          </xsl:if>
          <xsl:value-of select="@title"/>
        </a>
        <span class="dotfill"></span>
        <span class="page"><xsl:value-of select="@page"/></span>
      </div>
    </xsl:if>
    <div>
      <xsl:apply-templates select="outline:item"/>
    </div>
  </xsl:template>
</xsl:stylesheet>
"#
}

// ---------------------------------------------------------------------------
// TOC generation internal helpers
// ---------------------------------------------------------------------------

/// Strip HTML tags from a string, returning plain text.
fn strip_html_tags(html: &str) -> String {
    let mut result = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => result.push(ch),
            _ => {}
        }
    }
    result
}

/// Extract the value of the `id` attribute from an HTML opening-tag string.
fn extract_id_attr(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let id_pos = lower.find("id=")?;
    let rest = &tag[id_pos + 3..];
    let value = if let Some(inner) = rest.strip_prefix('"') {
        let end = inner.find('"').unwrap_or(inner.len());
        &inner[..end]
    } else if let Some(inner) = rest.strip_prefix('\'') {
        let end = inner.find('\'').unwrap_or(inner.len());
        &inner[..end]
    } else {
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(rest.len());
        &rest[..end]
    };
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Convert heading text to a URL-safe slug (lowercase, hyphens).
fn slugify_text(text: &str) -> String {
    let raw: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    // Collapse consecutive hyphens and strip leading/trailing ones.
    let slug = raw
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "heading".to_string()
    } else {
        slug
    }
}

/// Return a slug that is unique among the anchors already in `existing`.
fn make_unique_anchor(base: &str, existing: &[HeadingEntry]) -> String {
    if !existing.iter().any(|e| e.anchor == base) {
        return base.to_string();
    }
    let mut i = 2usize;
    loop {
        let candidate = format!("{}-{}", base, i);
        if !existing.iter().any(|e| e.anchor == candidate) {
            return candidate;
        }
        i += 1;
    }
}

/// HTML-escape special characters for text content.
fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// HTML-escape for use inside attribute values.
fn escape_html_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// PDF outline / bookmark helpers
// ---------------------------------------------------------------------------

/// Embed a hierarchical PDF outline (bookmarks) into `lopdf_doc`.
///
/// `outline_entries` is a list of `(first_page_0indexed, headings)` pairs, one
/// entry per rendered page-object that participates in the outline.  Each
/// heading in the list is mapped to a lopdf `Bookmark` with the correct
/// parent so that the hierarchy mirrors the HTML heading levels (H1 → H2 →
/// H3, etc.).  After all bookmarks have been added, `Document::build_outline`
/// is called to build the PDF outline dictionary.
pub fn add_outline_to_lopdf(
    lopdf_doc: &mut lopdf::Document,
    outline_entries: &[(usize, Vec<HeadingEntry>)],
) {
    // Build a BTreeMap of 1-based page number → lopdf ObjectId.
    let pages: std::collections::BTreeMap<u32, lopdf::ObjectId> = lopdf_doc.get_pages();

    // A stack of `(heading_level, lopdf_bookmark_id)` used to determine the
    // parent of each new bookmark.
    let mut level_stack: Vec<(u32, u32)> = Vec::new();

    for (page_offset, headings) in outline_entries {
        for heading in headings {
            // Convert 0-based page_offset to 1-based lopdf page number.
            let page_num = (*page_offset as u32) + 1;
            let page_obj_id = match pages.get(&page_num) {
                Some(&id) => id,
                None => continue,
            };

            // Pop any stack entries at the same or deeper level so we find the
            // correct parent.
            while level_stack.last().is_some_and(|(l, _)| *l >= heading.level) {
                level_stack.pop();
            }

            let parent_id = level_stack.last().map(|(_, id)| *id);

            let bookmark = LopdfBookmark::new(
                heading.text.clone(),
                [0.0, 0.0, 0.0], // black
                0,               // normal (non-bold, non-italic)
                page_obj_id,
            );
            let bm_id = lopdf_doc.add_bookmark(bookmark, parent_id);
            level_stack.push((heading.level, bm_id));
        }
    }

    lopdf_doc.build_outline();
}

/// Build an XML string describing the PDF outline, compatible with the format
/// expected by the wkhtmltopdf XSL stylesheet (`default_toc_xsl()`).
///
/// The XML uses the `outline` namespace and produces nested
/// `<outline:item>` elements that mirror the heading hierarchy.
pub fn build_outline_xml(outline_entries: &[(usize, Vec<HeadingEntry>)]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <outline xmlns:outline=\"http://wkhtmltopdf.org/outline\">\n",
    );

    // Collect all entries into a flat list of (level, title, page, anchor).
    let flat: Vec<(u32, &str, usize, &str)> = outline_entries
        .iter()
        .flat_map(|(page_offset, headings)| {
            headings
                .iter()
                .map(move |h| (h.level, h.text.as_str(), page_offset + 1, h.anchor.as_str()))
        })
        .collect();

    // Write nested XML by tracking an indent stack.
    let mut open_levels: Vec<u32> = Vec::new();

    for (level, title, page, anchor) in &flat {
        // Close any open levels deeper than the current heading level.
        while open_levels.last().is_some_and(|l| *l >= *level) {
            let indent = "  ".repeat(open_levels.len());
            xml.push_str(&format!("{}</outline:item>\n", indent));
            open_levels.pop();
        }

        let indent = "  ".repeat(open_levels.len() + 1);
        xml.push_str(&format!(
            "{}<outline:item title=\"{}\" page=\"{}\" link=\"#{}\">",
            indent,
            escape_xml_attr(title),
            page,
            escape_xml_attr(anchor),
        ));

        open_levels.push(*level);

        // Peek at the next item: if it's a child, leave this tag open.
        // Otherwise close it immediately (we'll close via the stack above on
        // the next iteration).
        xml.push('\n');
    }

    // Close any remaining open levels.
    while !open_levels.is_empty() {
        open_levels.pop();
        let indent = "  ".repeat(open_levels.len() + 1);
        xml.push_str(&format!("{}</outline:item>\n", indent));
    }

    xml.push_str("</outline>\n");
    xml
}

/// XML-attribute-safe escaping (subset needed for outline XML output).
fn escape_xml_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PDF with `n` pages; page `i` shows the text `P<i>` and inherits
    /// its MediaBox from the page tree.
    fn small_pdf(prefix: &str, n: usize) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let mut kids = Vec::new();
        for i in 1..=n {
            let text = format!("BT /F1 24 Tf 50 700 Td ({prefix}{i}) Tj ET");
            let content = doc.add_object(Stream::new(dictionary! {}, text.into_bytes()));
            let page = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content,
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            });
            kids.push(Object::Reference(page));
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => n as i64,
                "MediaBox" => vec![0.into(), 0.into(), 300.into(), 400.into()],
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        let mut buf = Vec::new();
        doc.save_to(&mut buf).unwrap();
        buf
    }

    #[test]
    fn merge_pdfs_keeps_all_pages_in_order() {
        let merged = merge_pdfs(&[small_pdf("A", 2), small_pdf("B", 3)]).unwrap();
        let doc = lopdf::Document::load_mem(&merged).unwrap();
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 5);
        let texts: Vec<String> = pages
            .keys()
            .map(|n| doc.extract_text(&[*n]).unwrap().trim().to_string())
            .collect();
        assert_eq!(texts, ["A1", "A2", "B1", "B2", "B3"]);
        // The pages of the second file keep the inherited MediaBox.
        for id in pages.values() {
            let mb = doc
                .get_dictionary(*id)
                .unwrap()
                .get(b"MediaBox")
                .ok()
                .cloned();
            let mb = mb.or_else(|| {
                let parent = doc.get_dictionary(*id).unwrap().get(b"Parent").unwrap();
                let parent = doc.get_dictionary(parent.as_reference().unwrap()).unwrap();
                parent.get(b"MediaBox").ok().cloned()
            });
            assert_eq!(mb.unwrap().as_array().unwrap()[3].as_i64().unwrap(), 400);
        }
        // Only one catalog and one page tree are left.
        let count = |t: &[u8]| {
            doc.objects
                .values()
                .filter(|o| {
                    o.as_dict()
                        .ok()
                        .and_then(|d| d.get(b"Type").ok())
                        .and_then(|t| t.as_name().ok())
                        == Some(t)
                })
                .count()
        };
        assert_eq!(count(b"Catalog"), 1);
        assert_eq!(count(b"Pages"), 1);
    }

    fn chrome_opts(global: PdfGlobal) -> wkhtmltopdf_core::ChromePdfOptions {
        let conv = PdfConverter::new(global);
        conv.chrome_options(&PdfObject::default())
    }

    #[test]
    fn chrome_options_a4_portrait() {
        let o = chrome_opts(PdfGlobal::default());
        assert!((o.page_width_inches - 8.27).abs() < 0.01);
        assert!((o.page_height_inches - 11.69).abs() < 0.01);
        assert!(!o.landscape);
    }

    #[test]
    fn chrome_options_landscape_keeps_portrait_size() {
        let mut g = PdfGlobal::default();
        g.size.page_size = PageSize::A3;
        g.orientation = Orientation::Landscape;
        let o = chrome_opts(g);
        // Portrait size plus the flag: Chromium rotates only once.
        assert!((o.page_width_inches - 297.0 / 25.4).abs() < 0.01);
        assert!((o.page_height_inches - 420.0 / 25.4).abs() < 0.01);
        assert!(o.landscape);
    }

    #[test]
    fn chrome_options_custom_size_and_margins() {
        let mut g = PdfGlobal::default();
        g.size.width = Some(UnitReal {
            value: 100.0,
            unit: Unit::Millimeter,
        });
        g.size.height = Some(UnitReal {
            value: 15.0,
            unit: Unit::Centimeter,
        });
        g.margin.top = UnitReal {
            value: 40.0,
            unit: Unit::Millimeter,
        };
        g.margin.left = UnitReal {
            value: 1.0,
            unit: Unit::Inch,
        };
        let o = chrome_opts(g);
        assert!((o.page_width_inches - 100.0 / 25.4).abs() < 0.001);
        assert!((o.page_height_inches - 150.0 / 25.4).abs() < 0.001);
        assert!((o.margin_top_inches - 40.0 / 25.4).abs() < 0.001);
        assert!((o.margin_left_inches - 1.0).abs() < 0.001);
    }

    #[test]
    fn chrome_options_follow_page_object() {
        let conv = PdfConverter::new(PdfGlobal::default());
        let mut obj = PdfObject::default();
        obj.web.background = false;
        obj.web.default_encoding = Some("windows-1251".into());
        obj.load.print_media_type = true;
        obj.load.js_delay = 700;
        obj.load.window_status = Some("ready".into());
        let o = conv.chrome_options(&obj);
        assert!(!o.print_background);
        assert!(o.print_media_type);
        assert_eq!(o.js_delay, 700);
        assert_eq!(o.window_status.as_deref(), Some("ready"));
        assert_eq!(o.default_encoding.as_deref(), Some("windows-1251"));
        assert!(!o.generate_tagged_pdf);
    }

    #[test]
    fn chrome_input_schemes() {
        use wkhtmltopdf_core::HtmlInput;
        assert!(matches!(
            chrome_input("https://example.org/a".into()),
            Ok(HtmlInput::Url(_))
        ));
        match chrome_input("file:///tmp/a%20b.html".into()) {
            Ok(HtmlInput::File(p)) => assert_eq!(p, std::path::Path::new("/tmp/a b.html")),
            other => panic!("{other:?}"),
        }
        // A colon in a file name is not a scheme.
        assert!(matches!(
            chrome_input("report:1.html".into()),
            Ok(HtmlInput::File(_))
        ));
        match chrome_input("ftp://host/a.html".into()) {
            Err(ConvertError::Render(m)) => {
                assert!(m.contains("unsupported URL scheme 'ftp'"), "{m}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn bad_encoding_label_is_an_error() {
        let conv = PdfConverter::new(PdfGlobal::default());
        let mut obj = PdfObject {
            page: Some("https://example.org/".into()),
            ..Default::default()
        };
        obj.web.default_encoding = Some("no-such-charset".into());
        match conv.chrome_bands(&obj) {
            Err(ConvertError::Render(m)) => {
                assert!(m.contains("invalid encoding name 'no-such-charset'"), "{m}")
            }
            other => panic!("{other:?}"),
        }
        obj.web.default_encoding = Some("cp1251".into());
        assert!(conv.chrome_bands(&obj).is_ok());
    }

    #[test]
    fn pdf_converter_new_has_no_objects() {
        let conv = PdfConverter::new(PdfGlobal::default());
        assert!(conv.objects.is_empty());
    }

    #[test]
    fn pdf_converter_add_object_increases_count() {
        let mut conv = PdfConverter::new(PdfGlobal::default());
        conv.add_object(PdfObject::default());
        assert_eq!(conv.objects.len(), 1);
    }

    #[test]
    fn pdf_converter_global_returns_settings() {
        let g = PdfGlobal {
            document_title: Some("Test".into()),
            ..Default::default()
        };
        let conv = PdfConverter::new(g);
        assert_eq!(conv.global().document_title.as_deref(), Some("Test"));
    }

    #[test]
    fn convert_returns_error_with_no_objects() {
        let conv = PdfConverter::new(PdfGlobal::default());
        let result = conv.convert();
        assert!(result.is_err());
    }

    #[test]
    fn convert_returns_error_with_object_missing_page() {
        let mut conv = PdfConverter::new(PdfGlobal::default());
        conv.add_object(PdfObject::default()); // page is None
        let result = conv.convert();
        assert!(result.is_err());
    }

    #[test]
    fn unit_real_to_mm_millimeter() {
        let ur = UnitReal {
            value: 10.0,
            unit: Unit::Millimeter,
        };
        assert!((unit_real_to_mm(&ur) - 10.0).abs() < 0.001);
    }

    #[test]
    fn unit_real_to_mm_centimeter() {
        let ur = UnitReal {
            value: 1.0,
            unit: Unit::Centimeter,
        };
        assert!((unit_real_to_mm(&ur) - 10.0).abs() < 0.001);
    }

    #[test]
    fn unit_real_to_mm_inch() {
        let ur = UnitReal {
            value: 1.0,
            unit: Unit::Inch,
        };
        assert!((unit_real_to_mm(&ur) - 25.4).abs() < 0.001);
    }

    #[test]
    fn page_dimensions_portrait_a4() {
        let g = PdfGlobal::default(); // A4, Portrait
        let (w, h) = page_dimensions_mm(&g);
        assert!((w - 210.0).abs() < 0.1);
        assert!((h - 297.0).abs() < 0.1);
    }

    #[test]
    fn page_dimensions_landscape_a4() {
        let g = PdfGlobal {
            orientation: Orientation::Landscape,
            ..Default::default()
        };
        let (w, h) = page_dimensions_mm(&g);
        // Landscape swaps width and height.
        assert!((w - 297.0).abs() < 0.1);
        assert!((h - 210.0).abs() < 0.1);
    }

    #[test]
    fn page_dimensions_letter() {
        let mut g = PdfGlobal::default();
        g.size.page_size = PageSize::Letter;
        let (w, h) = page_dimensions_mm(&g);
        assert!((w - 215.9).abs() < 0.1);
        assert!((h - 279.4).abs() < 0.1);
    }

    #[test]
    fn page_dimensions_custom_explicit() {
        let mut g = PdfGlobal::default();
        g.size.page_size = PageSize::Custom;
        g.size.width = Some(UnitReal {
            value: 100.0,
            unit: Unit::Millimeter,
        });
        g.size.height = Some(UnitReal {
            value: 200.0,
            unit: Unit::Millimeter,
        });
        let (w, h) = page_dimensions_mm(&g);
        assert!((w - 100.0).abs() < 0.1);
        assert!((h - 200.0).abs() < 0.1);
    }

    #[test]
    fn pdf_a_conformance_none_maps_to_custom() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::None);
        assert!(matches!(c, PdfConformance::Custom(_)));
    }

    #[test]
    fn pdf_a_conformance_a1b_maps_correctly() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::A1b);
        assert!(matches!(c, PdfConformance::A1B_2005_PDF_1_4));
    }

    #[test]
    fn pdf_a_conformance_a2b_maps_correctly() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::A2b);
        assert!(matches!(c, PdfConformance::A2B_2011_PDF_1_7));
    }

    #[test]
    fn pdf_a_conformance_a3b_maps_correctly() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::A3b);
        assert!(matches!(c, PdfConformance::A3_2012_PDF_1_7));
    }

    // -----------------------------------------------------------------------
    // Header / footer helper tests
    // -----------------------------------------------------------------------

    #[test]
    fn substitute_vars_replaces_date_title_url() {
        let result = substitute_vars(
            "Date: [date] Title: [title] URL: [url]",
            "2024-01-15",
            "My Doc",
            "http://example.com",
        );
        assert_eq!(
            result,
            "Date: 2024-01-15 Title: My Doc URL: http://example.com"
        );
    }

    #[test]
    fn substitute_vars_replaces_page_with_css_span() {
        let result = substitute_vars("Page [page] of [toPage]", "", "", "");
        assert!(result.contains("_wk_page"), "should contain _wk_page span");
        assert!(
            result.contains("_wk_topage"),
            "should contain _wk_topage span"
        );
    }

    #[test]
    fn substitute_vars_leaves_unrecognised_vars_intact() {
        let result = substitute_vars("[unknown]", "d", "t", "u");
        assert_eq!(result, "[unknown]");
    }

    #[test]
    fn build_band_html_empty_when_no_content() {
        let hf = HeaderFooter::default(); // no text, no html_url, line=false
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn build_band_html_returns_html_when_left_set() {
        let hf = HeaderFooter {
            left: Some("Left text".into()),
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.contains("Left text"));
        assert!(result.contains("position:fixed"));
        assert!(result.contains("top:0"));
    }

    #[test]
    fn build_band_html_footer_positions_at_bottom() {
        let hf = HeaderFooter {
            right: Some("Footer".into()),
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            false,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.contains("bottom:0"));
    }

    #[test]
    fn build_band_html_line_adds_border() {
        let hf = HeaderFooter {
            center: Some("Title".into()),
            line: true,
            ..Default::default()
        };
        let header = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(header.contains("border-bottom"));
        let footer = build_band_html(
            &hf,
            false,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(footer.contains("border-top"));
    }

    #[test]
    fn build_band_html_applies_font_settings() {
        let hf = HeaderFooter {
            left: Some("x".into()),
            font_name: "Times New Roman".into(),
            font_size: 10,
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.contains("Times New Roman"));
        assert!(result.contains("10pt"));
    }

    #[test]
    fn build_band_html_only_line_produces_output() {
        let hf = HeaderFooter {
            line: true,
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(!result.is_empty());
    }

    #[test]
    fn inject_header_footer_noop_when_both_empty() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "", "", 0.0, 0.0);
        assert_eq!(result, html);
    }

    #[test]
    fn inject_header_footer_inserts_after_body_tag() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "<div id='hdr'>H</div>", "", 0.0, 0.0);
        // Header should appear inside <body>
        let body_pos = result.find("<body>").unwrap();
        let hdr_pos = result.find("id='hdr'").unwrap();
        assert!(hdr_pos > body_pos, "header should be after <body>");
    }

    #[test]
    fn inject_header_footer_includes_counter_css() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "<div>H</div>", "", 0.0, 0.0);
        assert!(result.contains("_wk_page"));
        assert!(result.contains("_wk_topage"));
    }

    #[test]
    fn inject_header_footer_adjusts_body_margin() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "<div>H</div>", "<div>F</div>", 2.0, 3.0);
        assert!(result.contains("margin-top:"), "should set top margin");
        assert!(
            result.contains("margin-bottom:"),
            "should set bottom margin"
        );
    }

    #[test]
    fn inject_header_footer_fallback_without_body_tag() {
        let html = "<p>plain content</p>";
        let result = inject_header_footer(html, "<div>H</div>", "", 0.0, 0.0);
        assert!(result.contains("<p>plain content</p>"));
        assert!(result.contains("<div>H</div>"));
    }

    #[test]
    fn current_date_string_format() {
        let date = current_date_string();
        // Format: YYYY-MM-DD  (10 characters, digits and hyphens)
        assert_eq!(date.len(), 10);
        let parts: Vec<&str> = date.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].len(), 4); // year
        assert_eq!(parts[1].len(), 2); // month
        assert_eq!(parts[2].len(), 2); // day
    }

    // -----------------------------------------------------------------------
    // TOC generation tests
    // -----------------------------------------------------------------------

    #[test]
    fn extract_headings_basic() {
        let html = "<h1>Chapter One</h1><h2>Section 1.1</h2><h1>Chapter Two</h1>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].level, 1);
        assert_eq!(entries[0].text, "Chapter One");
        assert_eq!(entries[1].level, 2);
        assert_eq!(entries[1].text, "Section 1.1");
        assert_eq!(entries[2].level, 1);
        assert_eq!(entries[2].text, "Chapter Two");
    }

    #[test]
    fn extract_headings_uses_existing_id() {
        let html = "<h1 id=\"intro\">Introduction</h1>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].anchor, "intro");
    }

    #[test]
    fn extract_headings_generates_anchor_when_no_id() {
        let html = "<h2>Hello World</h2>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].anchor.is_empty());
        assert_eq!(entries[0].anchor, "hello-world");
    }

    #[test]
    fn extract_headings_depth_limit() {
        let html = "<h1>One</h1><h2>Two</h2><h3>Three</h3><h4>Four</h4>";
        let entries = extract_headings(html, 2);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].level, 1);
        assert_eq!(entries[1].level, 2);
    }

    #[test]
    fn extract_headings_unique_anchors_for_same_text() {
        let html = "<h1>Section</h1><h2>Section</h2><h3>Section</h3>";
        let entries = extract_headings(html, 6);
        assert_eq!(entries.len(), 3);
        let anchors: Vec<&str> = entries.iter().map(|e| e.anchor.as_str()).collect();
        assert_eq!(anchors[0], "section");
        assert_eq!(anchors[1], "section-2");
        assert_eq!(anchors[2], "section-3");
    }

    #[test]
    fn extract_headings_strips_inner_html() {
        let html = "<h1><strong>Bold <em>Title</em></strong></h1>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "Bold Title");
    }

    #[test]
    fn extract_headings_empty_html() {
        let entries = extract_headings("", 3);
        assert!(entries.is_empty());
    }

    #[test]
    fn extract_headings_no_headings() {
        let html = "<p>Just a paragraph</p><div>Some content</div>";
        let entries = extract_headings(html, 3);
        assert!(entries.is_empty());
    }

    #[test]
    fn inject_heading_anchors_adds_id_where_missing() {
        let html = "<h1>Title</h1>";
        let headings = extract_headings(html, 3);
        let injected = inject_heading_anchors(html, &headings, 3);
        assert!(
            injected.contains("id=\"title\""),
            "should contain id='title', got: {injected}"
        );
    }

    #[test]
    fn inject_heading_anchors_preserves_existing_id() {
        let html = "<h1 id=\"my-section\">Title</h1>";
        let headings = extract_headings(html, 3);
        let injected = inject_heading_anchors(html, &headings, 3);
        assert!(injected.contains("id=\"my-section\""));
        // Should not have a duplicate id attribute
        let count = injected.matches("id=").count();
        assert_eq!(count, 1);
    }

    #[test]
    fn inject_heading_anchors_empty_headings_is_noop() {
        let html = "<h1>Title</h1>";
        let result = inject_heading_anchors(html, &[], 3);
        assert_eq!(result, html);
    }

    #[test]
    fn generate_toc_html_contains_title() {
        let toc = wkhtmltopdf_settings::TableOfContent {
            caption_text: "My TOC".into(),
            ..Default::default()
        };
        let html = generate_toc_html(&[], &toc);
        assert!(html.contains("My TOC"));
    }

    #[test]
    fn generate_toc_html_contains_headings() {
        let headings = vec![
            HeadingEntry {
                level: 1,
                text: "Chapter 1".into(),
                anchor: "chapter-1".into(),
            },
            HeadingEntry {
                level: 2,
                text: "Section 1.1".into(),
                anchor: "section-1-1".into(),
            },
        ];
        let toc = wkhtmltopdf_settings::TableOfContent::default();
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("Chapter 1"));
        assert!(html.contains("Section 1.1"));
    }

    #[test]
    fn generate_toc_html_dotted_lines_enabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Title".into(),
            anchor: "title".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            use_dotted_lines: true,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("_wk_toc_dots"), "dotted-line element missing");
        // The dotted-line span should NOT be hidden
        assert!(!html.contains("visibility:hidden"));
    }

    #[test]
    fn generate_toc_html_dotted_lines_disabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Title".into(),
            anchor: "title".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            use_dotted_lines: false,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("visibility:hidden"), "dots should be hidden");
    }

    #[test]
    fn generate_toc_html_forward_links_enabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Intro".into(),
            anchor: "intro".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            forward_links: true,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("href=\"#intro\""));
    }

    #[test]
    fn generate_toc_html_forward_links_disabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Intro".into(),
            anchor: "intro".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            forward_links: false,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(!html.contains("href=\"#intro\""));
        assert!(html.contains("Intro"));
    }

    #[test]
    fn generate_toc_html_indentation_increases_per_level() {
        let headings = vec![
            HeadingEntry {
                level: 1,
                text: "H1".into(),
                anchor: "h1".into(),
            },
            HeadingEntry {
                level: 2,
                text: "H2".into(),
                anchor: "h2".into(),
            },
            HeadingEntry {
                level: 3,
                text: "H3".into(),
                anchor: "h3".into(),
            },
        ];
        let toc = wkhtmltopdf_settings::TableOfContent {
            indentation: "1em".into(),
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        // h1 has 0 indentation, h2 has 1em, h3 has 2em
        assert!(
            html.contains("margin-left:0.00em"),
            "h1 should have 0em indent"
        );
        assert!(
            html.contains("margin-left:1.00em"),
            "h2 should have 1em indent"
        );
        assert!(
            html.contains("margin-left:2.00em"),
            "h3 should have 2em indent"
        );
    }

    #[test]
    fn generate_toc_html_toc_anchor_in_title() {
        let toc = wkhtmltopdf_settings::TableOfContent::default();
        let html = generate_toc_html(&[], &toc);
        assert!(
            html.contains("id=\"_wk_toc\""),
            "TOC title needs back-link anchor"
        );
    }

    #[test]
    fn default_toc_xsl_is_non_empty_xml() {
        let xsl = default_toc_xsl();
        assert!(!xsl.is_empty());
        assert!(xsl.contains("<?xml"), "should start with XML declaration");
        assert!(
            xsl.contains("xsl:stylesheet"),
            "should contain stylesheet element"
        );
        assert!(xsl.contains("outline:item"), "should handle outline items");
    }

    #[test]
    fn table_of_content_default_depth_is_3() {
        let toc = wkhtmltopdf_settings::TableOfContent::default();
        assert_eq!(toc.depth, 3);
    }

    #[test]
    fn slugify_text_basic() {
        assert_eq!(slugify_text("Hello World"), "hello-world");
        assert_eq!(slugify_text("  spaces  "), "spaces");
        assert_eq!(slugify_text("Special & Chars!"), "special-chars");
        assert_eq!(slugify_text(""), "heading");
    }

    #[test]
    fn make_unique_anchor_no_conflict() {
        let existing: Vec<HeadingEntry> = vec![];
        assert_eq!(make_unique_anchor("section", &existing), "section");
    }

    #[test]
    fn make_unique_anchor_with_conflict() {
        let existing = vec![HeadingEntry {
            level: 1,
            text: "S".into(),
            anchor: "section".into(),
        }];
        assert_eq!(make_unique_anchor("section", &existing), "section-2");
    }

    #[test]
    fn escape_html_escapes_special_chars() {
        assert_eq!(
            escape_html("<b>Hello & \"World\"</b>"),
            "&lt;b&gt;Hello &amp; &quot;World&quot;&lt;/b&gt;"
        );
    }

    // -----------------------------------------------------------------------
    // PDF outline / bookmark helper tests
    // -----------------------------------------------------------------------

    #[test]
    fn build_outline_xml_empty() {
        let xml = build_outline_xml(&[]);
        assert!(xml.contains("<?xml"), "should start with XML declaration");
        assert!(xml.contains("<outline"), "should contain outline element");
        assert!(xml.contains("</outline>"), "should close outline element");
        assert!(!xml.contains("outline:item"), "no items for empty input");
    }

    #[test]
    fn build_outline_xml_flat_entries() {
        let entries = vec![(
            0,
            vec![
                HeadingEntry {
                    level: 1,
                    text: "Chapter 1".into(),
                    anchor: "chapter-1".into(),
                },
                HeadingEntry {
                    level: 1,
                    text: "Chapter 2".into(),
                    anchor: "chapter-2".into(),
                },
            ],
        )];
        let xml = build_outline_xml(&entries);
        assert!(xml.contains("title=\"Chapter 1\""));
        assert!(xml.contains("title=\"Chapter 2\""));
        assert!(xml.contains("link=\"#chapter-1\""));
        assert!(xml.contains("page=\"1\""));
    }

    #[test]
    fn build_outline_xml_nested_entries() {
        let entries = vec![(
            0,
            vec![
                HeadingEntry {
                    level: 1,
                    text: "Ch1".into(),
                    anchor: "ch1".into(),
                },
                HeadingEntry {
                    level: 2,
                    text: "Sec1".into(),
                    anchor: "sec1".into(),
                },
                HeadingEntry {
                    level: 1,
                    text: "Ch2".into(),
                    anchor: "ch2".into(),
                },
            ],
        )];
        let xml = build_outline_xml(&entries);
        // All three titles should appear.
        assert!(xml.contains("title=\"Ch1\""));
        assert!(xml.contains("title=\"Sec1\""));
        assert!(xml.contains("title=\"Ch2\""));
        // Sec1 should appear after Ch1 (nested inside).
        let ch1_pos = xml.find("title=\"Ch1\"").unwrap();
        let sec1_pos = xml.find("title=\"Sec1\"").unwrap();
        let ch2_pos = xml.find("title=\"Ch2\"").unwrap();
        assert!(ch1_pos < sec1_pos);
        assert!(sec1_pos < ch2_pos);
    }

    #[test]
    fn build_outline_xml_escapes_special_chars() {
        let entries = vec![(
            0,
            vec![HeadingEntry {
                level: 1,
                text: "Title & <More>".into(),
                anchor: "title-more".into(),
            }],
        )];
        let xml = build_outline_xml(&entries);
        assert!(xml.contains("&amp;"), "ampersand should be escaped");
        assert!(xml.contains("&lt;"), "< should be escaped");
        assert!(xml.contains("&gt;"), "> should be escaped");
    }

    #[test]
    fn build_outline_xml_page_numbers_offset_by_object() {
        // Two objects: first starts at page 0, second at page 5.
        let entries = vec![
            (
                0,
                vec![HeadingEntry {
                    level: 1,
                    text: "A".into(),
                    anchor: "a".into(),
                }],
            ),
            (
                5,
                vec![HeadingEntry {
                    level: 1,
                    text: "B".into(),
                    anchor: "b".into(),
                }],
            ),
        ];
        let xml = build_outline_xml(&entries);
        assert!(xml.contains("page=\"1\""), "first object page should be 1");
        assert!(xml.contains("page=\"6\""), "second object page should be 6");
    }

    #[test]
    fn validate_local_path_accepts_normal_paths() {
        assert!(validate_local_path("/tmp/output.pdf").is_ok());
        assert!(validate_local_path("relative/dir/file.html").is_ok());
        assert!(validate_local_path("file.html").is_ok());
    }

    #[test]
    fn validate_local_path_rejects_parent_dir() {
        assert!(validate_local_path("../sensitive/file.txt").is_err());
        assert!(validate_local_path("/tmp/../outside/file.txt").is_err());
        assert!(validate_local_path("safe/../../escape.html").is_err());
    }

    #[test]
    fn chrome_options_carry_switches() {
        let dir = tempfile::tempdir().unwrap();
        let css = dir.path().join("user.css");
        std::fs::write(&css, "p { color: red; }").unwrap();
        let mut object = PdfObject::default();
        object.web.enable_javascript = false;
        object.web.user_style_sheet = Some(css.to_str().unwrap().to_string());
        object.load.run_script = vec!["a()".into(), "b()".into()];
        let o = PdfConverter::new(PdfGlobal::default()).chrome_options(&object);
        assert!(!o.enable_javascript);
        assert_eq!(o.user_style_sheet.as_deref(), Some("p { color: red; }"));
        assert_eq!(o.run_scripts, vec!["a()", "b()"]);
    }

    #[test]
    fn user_style_sheet_path_url_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let css = dir.path().join("a b.css");
        std::fs::write(&css, "h1 {}").unwrap();
        let load = LoadPage::default();
        let path = css.to_str().unwrap();
        assert_eq!(user_style_sheet(path, &load).as_deref(), Some("h1 {}"));
        let url = format!("file://{}", path.replace(' ', "%20"));
        assert_eq!(user_style_sheet(&url, &load).as_deref(), Some("h1 {}"));
        let missing = dir.path().join("missing.css");
        assert_eq!(user_style_sheet(missing.to_str().unwrap(), &load), None);
    }

    /// A PDF with two pages. The pages inherit `MediaBox` and `Resources`
    /// from the page tree. The resources have an `ExtGState` reference.
    fn two_page_pdf() -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let gs = doc.add_object(dictionary! { "Type" => "ExtGState", "ca" => 0.5 });
        let states = doc.add_object(dictionary! { "G0" => Object::Reference(gs) });
        let resources = doc.add_object(dictionary! { "ExtGState" => Object::Reference(states) });
        let mut kids = Vec::new();
        for _ in 0..2 {
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b"1 0 0 rg 0 0 10 10 re f".to_vec(),
            ));
            kids.push(Object::Reference(doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
            })));
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => 2,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
                "Resources" => Object::Reference(resources),
            }),
        );
        let catalog = doc.add_object(
            dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) },
        );
        doc.trailer.set("Root", Object::Reference(catalog));
        let mut buf = Vec::new();
        doc.save_to(&mut buf).unwrap();
        buf
    }

    #[test]
    fn grayscale_pdf_covers_each_page() {
        use lopdf::{Document, Object};
        let doc = Document::load_mem(&grayscale_pdf(&two_page_pdf()).unwrap()).unwrap();
        let pages: Vec<_> = doc.get_pages().into_values().collect();
        assert_eq!(pages.len(), 2);
        for id in pages {
            let page = doc.get_dictionary(id).unwrap();
            let contents = page.get(b"Contents").unwrap().as_array().unwrap();
            assert_eq!(contents.len(), 3, "open, page, cover");
            let stream = |o: &Object| {
                let id = o.as_reference().unwrap();
                String::from_utf8(
                    doc.get_object(id)
                        .unwrap()
                        .as_stream()
                        .unwrap()
                        .content
                        .clone(),
                )
                .unwrap()
            };
            assert_eq!(
                stream(&contents[0]),
                "q 1 g 0 0 200 100 re f Q q\n",
                "a white background under the page content"
            );
            assert!(
                stream(&contents[1]).contains("rg"),
                "the page content stays"
            );
            assert_eq!(
                stream(&contents[2]),
                "Q q /WkhtmltopdfGray gs 0.5 g 0 0 200 100 re f Q\n"
            );
            let states = page
                .get(b"Resources")
                .unwrap()
                .as_dict()
                .unwrap()
                .get(b"ExtGState")
                .unwrap()
                .as_dict()
                .unwrap();
            assert!(states.has(b"G0"), "the old graphics states stay");
            let gray = doc
                .get_dictionary(states.get(GRAY_STATE).unwrap().as_reference().unwrap())
                .unwrap();
            assert_eq!(gray.get(b"BM").unwrap().as_name().unwrap(), b"Color");
            assert_eq!(
                page.get(b"Group")
                    .unwrap()
                    .as_dict()
                    .unwrap()
                    .get(b"S")
                    .unwrap()
                    .as_name()
                    .unwrap(),
                b"Transparency"
            );
        }
    }

    #[test]
    fn grayscale_mode_runs_after_backend() {
        // The printpdf backend: the result has the gray cover.
        let global = PdfGlobal {
            color_mode: ColorMode::Grayscale,
            ..PdfGlobal::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let html = dir.path().join("in.html");
        std::fs::write(&html, "<html><body><p>Gray</p></body></html>").unwrap();
        let mut conv = PdfConverter::new(global);
        conv.add_object(PdfObject {
            page: Some(html.to_str().unwrap().to_string()),
            ..PdfObject::default()
        });
        let pdf = conv.convert().unwrap();
        let doc = lopdf::Document::load_mem(&pdf).unwrap();
        for id in doc.get_pages().into_values() {
            let res = doc.get_page_resources(id).unwrap();
            let dict = res
                .0
                .cloned()
                .unwrap_or_else(|| doc.get_dictionary(res.1[0]).unwrap().clone());
            let states = dict.get(b"ExtGState").unwrap().as_dict().unwrap();
            assert!(states.has(GRAY_STATE));
        }
    }
}
