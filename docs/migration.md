# Migration Guide — v0.12.x (C++) → v0.14.0 (Rust)

This document describes the upgrade from the original C++/Qt-based
wkhtmltopdf (≤ 0.12.6) to the Rust-based release 0.14.0.

The legacy C++ version is in a separate repository:
[freeunitdev/wkhtmltopdf-legacy](https://github.com/freeunitdev/wkhtmltopdf-legacy).

---

## Table of Contents

1. [Current status](#current-status)
2. [System requirements](#system-requirements)
3. [CLI users](#cli-users)
4. [libwkhtmltox C API users](#libwkhtmltox-c-api-users)
5. [Changed and removed features](#changed-and-removed-features)
6. [Rendering differences](#rendering-differences)
7. [Rust library users](#rust-library-users)

---

## Current status

> **WARNING:** Do not replace 0.12.x in production yet. All engines accept
> all 0.12 options, but each engine applies only a part of them.
> An engine ignores the other options and does not show a warning.

### Engines

The `--backend` option selects the rendering engine.

| Engine | What it uses | Default for |
|---|---|---|
| `webkit` | WebKitGTK (`webkit2gtk-4.1` or `4.0`) on Linux, `WKWebView` on macOS | The `wkhtmltopdf` and `wkhtmltoimage` binaries |
| `chrome` | An external Chromium or Google Chrome process | Nothing. Use `--backend chrome`. |
| `printpdf` | Pure Rust layout, without a browser. The CSS support is limited. | The Rust library and `libwkhtmltox` |

The build script enables the `webkit` engine only when `pkg-config` finds
WebKitGTK on the build host. If the binary was built without WebKitGTK, the
default engine stops with the error "WebKit backend is not available". In this case,
use `--backend chrome` or `--backend printpdf`.

The release workflow (`.github/workflows/release.yml`) does not install
WebKitGTK. Thus the Linux release binaries can be without the `webkit` engine.

### Options

The `chrome` engine drives Chromium through the Chrome DevTools Protocol
(`Page.printToPDF`). The tests in `crates/cli/tests/cli_keys.rs` and
`crates/cli/tests/cyrillic.rs` cover the options below.

The `webkit` engine sends the paper size, the margins, and the JavaScript
delay to WebKitGTK. No automatic test covers these options yet.

| Option | `webkit` engine in 0.14.0 | `chrome` engine in 0.14.0 |
|---|---|---|
| URL and local file input | ✅ applied | ✅ applied |
| `--javascript-delay`, `--window-status` | ⚠️ applied, no test | ✅ applied |
| `-s`, `--page-size`, `--page-width`, `--page-height` | ⚠️ applied, no test | ✅ applied, the default is A4. CSS `@page { size }` wins |
| `-O`, `--orientation` | ⚠️ applied, no test | ✅ applied |
| `-T`, `-B`, `-L`, `-R` (margins) | ⚠️ applied, no test | ✅ applied |
| `--zoom`, `--disable-smart-shrinking` | ❌ ignored | ✅ applied, scale from 0.1 to 2 |
| `--header-*`, `--footer-*`, `--header-html`, `--footer-html` | ❌ ignored | ✅ applied. `[section]` is empty. `--header-html` accepts only local files |
| `--encoding` | ❌ ignored | ✅ applied to a file without `<meta charset>` |
| `--no-background` | ❌ ignored, backgrounds are always printed | ✅ applied |
| `--print-media-type` | ❌ ignored | ✅ applied. Without it, the page uses the `screen` media type |
| `-g`, `--grayscale` | ⚠️ applied, no test | ✅ applied. Each page gets a gray layer, text stays text |
| `--user-style-sheet` | ❌ ignored | ✅ applied with the cascade of a user style sheet |
| `--run-script` | ❌ ignored | ✅ applied after the load. Not applied with `-n` |
| `toc`, `--outline` | ❌ ignored | ❌ ignored |
| `--cookie`, `--custom-header`, `--username`, `--password`, `--post` | ❌ ignored | ❌ ignored |
| `-n`, `--disable-javascript` | ❌ ignored | ✅ applied |
| `--copies`, `--page-offset`, `--title` | ❌ ignored | ❌ ignored |

Rows change to ✅ when the option works and has a test.

Only the `printpdf` engine makes the table of contents, the PDF outline,
and PDF/A. Its HTML and CSS support is much smaller than in a browser.

---

## System requirements

| | v0.12.x (C++) | v0.14.0 (Rust) |
|---|---|---|
| **Runtime deps** | Qt 4.8 / bundled QtWebKit, OpenSSL | `webkit`: WebKitGTK. `chrome`: Chromium or Google Chrome. `printpdf`: none. |
| **Display server** | Required (X11) on Linux, unless built with patched Qt | `webkit`: required on Linux (GTK). Use `xvfb-run` on a server. `chrome` and `printpdf`: not required. |
| **Build deps** | Qt 4.8 source tree, C++ toolchain | Rust ≥ 1.100, Cargo. `webkit`: `pkg-config` and `libwebkit2gtk-4.1-dev` |

### Installing WebKitGTK (`webkit` engine)

**Debian / Ubuntu:**
```bash
# Build host
sudo apt-get install -y pkg-config libwebkit2gtk-4.1-dev
# Runtime host
sudo apt-get install -y libwebkit2gtk-4.1-0
```

On macOS, `WebKit.framework` is part of the system.

### Installing Chromium (`chrome` engine)

**Debian / Ubuntu:**
```bash
sudo apt-get install -y chromium
# or, on Ubuntu
sudo apt-get install -y chromium-browser
```

**macOS (Homebrew):**
```bash
brew install --cask chromium
# or install Google Chrome from https://www.google.com/chrome/
```

**Windows:** Install [Google Chrome](https://www.google.com/chrome/) or
[Chromium](https://www.chromium.org/getting-involved/download-chromium/).
Put the executable on your `PATH`.

If the browser is not on `PATH`, set `CHROME_PATH` to the executable.

---

## CLI users

The command line parser accepts all options of the original `wkhtmltopdf` and
`wkhtmltoimage` binaries with the same names.  The engines do not apply all
of them yet.  See [Current status](#current-status).

```bash
# Default engine (webkit). It ignores the header:
wkhtmltopdf --margin-top 20mm --header-left "[title]" page.html output.pdf
# chrome engine. It applies the margin and the header:
wkhtmltopdf --backend chrome --margin-top 20mm --header-left "[title]" page.html output.pdf
wkhtmltoimage --backend chrome https://example.com screenshot.png
```

### New options

| Option | Description |
|---|---|
| `--backend webkit\|chrome\|printpdf` | Rendering engine (default: `webkit`) |
| `--toc-depth N` | Maximum heading depth in the table of contents (default: 3) |
| `--dpi N` | Rendering DPI for image capture (`wkhtmltoimage`) |

---

## libwkhtmltox C API users

The `libwkhtmltox` shared library from this release exports the **same
C ABI** as v0.12.x.  All public symbols are kept:

* `wkhtmltopdf_init` / `wkhtmltopdf_deinit`
* `wkhtmltopdf_create_global_settings` / `wkhtmltopdf_destroy_global_settings`
* `wkhtmltopdf_set_global_setting` / `wkhtmltopdf_get_global_setting`
* `wkhtmltopdf_create_object_settings` / `wkhtmltopdf_destroy_object_settings`
* `wkhtmltopdf_set_object_setting` / `wkhtmltopdf_get_object_setting`
* `wkhtmltopdf_create_converter` / `wkhtmltopdf_destroy_converter`
* `wkhtmltopdf_add_object`
* `wkhtmltopdf_convert`
* `wkhtmltopdf_get_output`
* `wkhtmltopdf_set_warning_callback` / `wkhtmltopdf_set_error_callback`
* `wkhtmltopdf_set_phase_changed_callback` / `wkhtmltopdf_set_progress_changed_callback`
* `wkhtmltopdf_current_phase` / `wkhtmltopdf_phase_count` / `wkhtmltopdf_phase_description`
* `wkhtmltopdf_progress_string` / `wkhtmltopdf_http_error_code`
* `wkhtmltopdf_version`
* All corresponding `wkhtmltoimage_*` variants

### What changed in the shared library

* `wkhtmltopdf_version()` returns `"0.14.0"` instead of `"0.12.6"`.
* The library is built from Rust and does not link Qt.  It always uses the
  `printpdf` engine.  It does not need a browser at runtime.
* The `use_graphics` parameter of `wkhtmltopdf_init` / `wkhtmltoimage_init`
  is accepted but ignored.  The Rust backend is always headless.
* The settings have the same limits as the CLI options.  See
  [Current status](#current-status).

### Binary compatibility

Applications that `dlopen` or dynamically link `libwkhtmltox.so`
(Linux), `libwkhtmltox.dylib` (macOS), or `wkhtmltox.dll` (Windows) can
**replace the library in place** without a recompile.

---

## Changed and removed features

### Changed behaviour

| Feature | Change |
|---|---|
| **Rendering engine** | Qt WebKit → WebKitGTK (`webkit`), headless Chromium (`chrome`), or pure Rust (`printpdf`).  Visual output can differ for some pages. |
| **Options** | All options are accepted, but most of them are not applied.  See [Current status](#current-status). |
| **`--window-status`** | Applied by the `chrome` engine.  Ignored by the `webkit` engine. |
| **DPI** | The default DPI is 96.  Use `--dpi` to change it for image capture. |
| **Font rendering** | The system fonts are used.  Qt's bundled fonts are not included. |
| **Smart shrinking** | The `chrome` engine shrinks pages as 0.12 does.  It also shrinks too-wide content with `--disable-smart-shrinking`.  The `webkit` engine does not shrink pages. |

### Removed features

| Feature | Status |
|---|---|
| PostScript output | Removed in v0.12.1; not supported. |
| `--use-xserver` | Not necessary — rendering is always headless. |
| Qt-specific CSS extensions | Removed with the Qt rendering engine. |

---

## Rendering differences

The 0.12 engine was a patched Qt WebKit.  The notes below are about the
`chrome` engine.  The `webkit` engine uses a modern WebKit, so most notes also
apply to it.  The `printpdf` engine supports only simple HTML and CSS.

Some pages render differently:

* **Modern CSS**: Chromium supports modern CSS features (Grid, custom
  properties, `@container`) that Qt WebKit does not support.
* **Font stack**: install the fonts that your pages use on the host system.
  The Qt build had bundled fonts.
* **`print` media queries**: the `chrome` engine uses the `screen` media
  type, as wkhtmltopdf 0.12 does.  Use `--print-media-type` to apply
  `@media print` rules.
* **`page-break-inside: avoid`**: Chromium applies it.  The Qt WebKit patch
  for this feature is not necessary.
* **Repeated `<thead>`**: Chromium repeats the table header on each page.

If you find a rendering regression, open an issue with a minimal HTML
reproducer.

---

## Rust library users

v0.14.0 has these crates for Rust applications:

| Crate | Description |
|---|---|
| `wkhtmltopdf-settings` | Typed settings structs (`PdfGlobal`, `PdfObject`, `ImageGlobal`, …) |
| `wkhtmltopdf-core` | `Renderer` trait, the `webkit`, `chrome`, and `printpdf` engines |
| `wkhtmltopdf-pdf` | `PdfConverter` — PDF pipeline |
| `wkhtmltopdf-image` | `ImageConverter` — image capture pipeline |

Example:

```rust
use wkhtmltopdf_core::Converter;
use wkhtmltopdf_pdf::PdfConverter;
use wkhtmltopdf_settings::{PdfGlobal, PdfObject};

let global = PdfGlobal {
    document_title: Some("My Document".into()),
    ..Default::default()
};
let mut object = PdfObject::default();
object.page = Some("https://example.com".into());

let mut converter = PdfConverter::new(global);
converter.add_object(object);
let pdf_bytes = converter.convert()?;
std::fs::write("output.pdf", pdf_bytes)?;
```

`PdfConverter::new()` uses the `printpdf` engine.  To select a different engine,
use `PdfConverter::with_backend(global, RenderBackend::Chrome)`.
`ImageConverter` has the same two constructors.
