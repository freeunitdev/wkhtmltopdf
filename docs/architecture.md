# Architecture

This document describes the Rust code of wkhtmltopdf 0.14.
The legacy C++ code is in a separate repository:
[freeunitdev/wkhtmltopdf-legacy](https://github.com/freeunitdev/wkhtmltopdf-legacy).

---

## Crates

The Cargo workspace has eight crates in the `crates/` directory.
Each arrow in the diagram points from a crate to a crate that it uses.

```mermaid
flowchart TB
    cli["cli<br/>wkhtmltopdf, wkhtmltoimage"]
    ffi["ffi (wkhtmltox)<br/>libwkhtmltox C ABI"]
    pdf["pdf<br/>PdfConverter"]
    image["image<br/>ImageConverter"]
    core["core<br/>Renderer, Converter, backends"]
    settings["settings<br/>PdfGlobal, PdfObject, ImageGlobal"]

    cli --> pdf
    cli --> image
    ffi --> pdf
    ffi --> image
    pdf --> core
    image --> core
    pdf --> settings
    image --> settings
    core --> settings
```

| Crate | Package name | Function |
|---|---|---|
| `settings` | `wkhtmltopdf-settings` | Settings structs and enums for all PDF and image options. All types are `serde`-serializable. |
| `core` | `wkhtmltopdf-core` | The `Converter` and `Renderer` traits, the three backends, and the error types. |
| `pdf` | `wkhtmltopdf-pdf` | `PdfConverter`: renders page objects and merges them into one PDF. |
| `image` | `wkhtmltopdf-image` | `ImageConverter`: takes a screenshot, then crops, resizes, and encodes it. |
| `cli` | `wkhtmltopdf-cli` | The `wkhtmltopdf` and `wkhtmltoimage` binaries (Clap 4). |
| `ffi` | `wkhtmltox` | A `cdylib` with the C ABI of the original `libwkhtmltox`. |
| `diff` | `wkhtmltopdf-diff` | Image diff and PDF structure diff for regression tests. |
| `tests` | `wkhtmltopdf-tests` | Integration tests and visual regression tests. |

The diagram does not show `diff` and `tests`.
Only the test code uses these two crates.

---

## Backends

A backend is the engine that turns HTML into PDF pages or into a PNG image.
The `RenderBackend` enum in `settings` selects the backend.

| Backend | Engine | Default for |
|---|---|---|
| `webkit` | Native WebKit: WebKitGTK (`webkit2gtk-4.1` or `4.0`) on Linux, `WKWebView` on macOS | The CLI (`--backend webkit`) |
| `chrome` | An external Chromium or Google Chrome process in headless mode | Nothing. Use `--backend chrome`. |
| `printpdf` | Pure Rust: `printpdf` for PDF, `HeadlessRenderer` for images | The library API and `libwkhtmltox` (`RenderBackend::default()`) |

### `webkit`

The `core/build.rs` script looks for WebKitGTK with `pkg-config`.
If it finds the library, it compiles `webkit_render_linux.c` and sets the `has_webkit` cfg flag.
On macOS, it compiles `webkit_render_macos.m` with `WebKit.framework`.
If the library is not available, the backend functions return `RenderError::BackendUnavailable`.

### `chrome`

The `chrome.rs` module starts the browser as a child process.
For images, it uses `--headless=new --screenshot`.
The `CHROME_PATH` variable gives the path to the browser.
If `CHROME_PATH` is not set, the module looks for `chromium`, `chromium-browser`, `google-chrome-stable`, and `google-chrome` on `PATH`.

For PDF, the browser starts with `--remote-debugging-pipe`.
The `cdp.rs` module sends Chrome DevTools Protocol commands on file descriptor 3 and reads the replies on file descriptor 4.
The page settings go to `Page.printToPDF`.
The `header_footer.rs` module makes the Chromium header and footer templates.
The `charset.rs` module applies `--encoding` to a file without `<meta charset>`.
See the status table in [migration.md](migration.md#current-status).

### `printpdf`

For PDF, the `pdf` crate gets the HTML with `ureq`, or it reads a local file.
Then `printpdf` lays out the HTML in Rust, without a browser.
The CSS support of this backend is limited.

For images, this backend uses `HeadlessRenderer`.
`HeadlessRenderer` works only when you build `core` with the `qt-webkit` feature.
This feature needs Qt with the WebEngine module.
Without this feature, `HeadlessRenderer` returns `RenderError::BackendUnavailable`.

---

## PDF conversion

```mermaid
flowchart TB
    in["Input: CLI arguments or libwkhtmltox settings"]
    set["PdfGlobal + list of PdfObject"]
    conv["PdfConverter::convert()"]
    sel{"RenderBackend"}
    wk["webkit_print_to_pdf()<br/>one PDF for each page object"]
    ch["chrome_print_to_pdf()<br/>one PDF for each page object"]
    pp["fetch_html() + printpdf<br/>TOC, headers and footers, outline"]
    merge["lopdf: merge the PDF parts"]
    out["PDF bytes"]

    in --> set
    set --> conv
    conv --> sel
    sel -->|webkit| wk
    sel -->|chrome| ch
    sel -->|printpdf| pp
    wk --> merge
    ch --> merge
    merge --> out
    pp --> out
```

1. The CLI or the FFI layer fills `PdfGlobal` and one `PdfObject` for each input page.
2. `PdfConverter::convert()` reads the backend from `RenderBackend`.
3. The `webkit` and `chrome` backends make one PDF for each page object.
   Then `lopdf` merges these parts into one document.
4. The `printpdf` backend makes the document in one pass.
   Only this backend makes the table of contents, the PDF outline, and PDF/A.

---

## Image conversion

```mermaid
flowchart TB
    in["Input: CLI arguments or libwkhtmltox settings"]
    set["ImageGlobal"]
    conv["ImageConverter::convert()"]
    sel{"RenderBackend"}
    wk["WebkitRenderer"]
    ch["ChromeRenderer"]
    hr["HeadlessRenderer<br/>(qt-webkit feature)"]
    png["PNG bytes"]
    proc["image crate: crop, resize"]
    enc["Encode: PNG, JPEG, BMP, or SVG"]
    out["Image bytes"]

    in --> set
    set --> conv
    conv --> sel
    sel -->|webkit| wk
    sel -->|chrome| ch
    sel -->|printpdf| hr
    wk --> png
    ch --> png
    hr --> png
    png --> proc
    proc --> enc
    enc --> out
```

All three renderers implement the `Renderer` trait and return a PNG screenshot.
Then the `image` crate crops and resizes the screenshot.
At the end, `ImageConverter` encodes the result in the output format.

---

## C API (`libwkhtmltox`)

The `ffi` crate exports the same C functions as `libwkhtmltox` 0.12.x.
Examples are `wkhtmltopdf_init`, `wkhtmltopdf_convert`, and `wkhtmltopdf_get_output`.
The settings functions write the values into `PdfGlobal`, `PdfObject`, and `ImageGlobal`.
Then `wkhtmltopdf_convert` calls `PdfConverter::convert()`.
`wkhtmltoimage_convert` calls `ImageConverter::convert()`.
The FFI layer uses `PdfConverter::new()` and `ImageConverter::new()`, so it always uses the `printpdf` backend.

The list of all exported functions is in [migration.md](migration.md#libwkhtmltox-c-api-users).
