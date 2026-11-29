# Performance Benchmark Results

This document describes the benchmarking methodology used to measure rendering
throughput and memory usage of the Rust `wkhtmltopdf` implementation, and
presents representative results against the legacy C++ baseline.

---

## Methodology

### Benchmark harness

Benchmarks live in `crates/tests/tests/bench.rs` and are run as standard Cargo
integration tests.  The harness is deliberately kept simple – it uses
`std::time::Instant` for wall-clock timing and reads `/proc/self/status` for
resident-set-size (RSS) on Linux – so the numbers are immediately reproducible
without additional tooling.

```text
cargo test -p wkhtmltopdf-tests -- --ignored --nocapture bench_all_fixtures
```

Individual fixture benchmarks can also be run separately, e.g.:

```text
cargo test -p wkhtmltopdf-tests -- --ignored --nocapture bench_fixture_simple
```

The number of render iterations per fixture defaults to **5** and can be
overridden with the `BENCH_ITERATIONS` environment variable.
The `BENCH_BACKEND` environment variable selects the Rust engine:
`printpdf` (default), `webkit`, or `chrome`.

### Fixtures

All 15 HTML fixtures bundled under `crates/tests/fixtures/` are exercised:

| Fixture         | Description                                  |
|-----------------|----------------------------------------------|
| `simple`        | Plain text, single page                      |
| `styled`        | CSS-styled content                           |
| `headings`      | Hierarchical headings (h1–h4)                |
| `tables`        | HTML tables with borders and spans           |
| `images`        | Embedded images                              |
| `flexbox`       | CSS Flexbox layout                           |
| `grid`          | CSS Grid layout                              |
| `print_media`   | `@media print` stylesheet                   |
| `page_breaks`   | Explicit `page-break-before` declarations    |
| `header_footer` | Repeated page header and footer bands        |
| `multi_page`    | Long document spanning several pages         |
| `toc`           | Auto-generated Table of Contents             |
| `javascript`    | Inline `<script>` tags                       |
| `unicode_rtl`   | Unicode text with right-to-left directionality |
| `edge_cases`    | Malformed / empty HTML edge cases            |

### Metrics

| Metric               | How measured                                            |
|----------------------|---------------------------------------------------------|
| **Avg ms / page**    | `total_wall_time / iterations`                          |
| **Pages / second**   | `iterations / total_wall_time`                          |
| **Peak RSS (kB)**    | `VmRSS` from `/proc/self/status` after all iterations   |

### C++ baseline

When the legacy `wkhtmltopdf` binary is present on `$PATH` (or specified via
`WKHTMLTOPDF_BINARY`), the harness runs each fixture through it as well and
reports the speedup ratio `C++_avg / Rust_avg`.

---

## Hot-path optimizations

Two string-scanning hot paths in `crates/pdf/src/lib.rs` were optimized as
part of this benchmarking exercise.

### `extract_headings`

**Before:** The inner loop over heading levels 1–`max_depth` called
`format!("<h{}", level)` and `format!("</h{}>", level)` on every outer
iteration, allocating new `String`s on every pass.

**After:** The six opening-tag prefixes (`"<h1"` … `"<h6"`) and six closing
tags (`"</h1>"` … `"</h6>"`) are stored in `const` arrays
(`HEADING_OPEN_TAGS`, `HEADING_CLOSE_TAGS`) and looked up by index.  No heap
allocation occurs in the inner loop.

### `inject_heading_anchors`

**Before:**
- `format!("h{}", level)` was allocated for each `<` character found in the HTML.
- `format!(" id=\"{}\"", anchor)` was allocated once per injected `id`.

**After:**
- Tag names are looked up from `const HEADING_TAG_NAMES` by index.
- The `id` attribute is built with three `push_str` calls instead of one
  `format!`, avoiding a temporary `String` allocation per injected heading.

---

## `chrome` engine: large PDF documents

### Method

* The test document is an HTML table with Cyrillic text: 200, 5000, and
  20 000 rows.
* Each document was converted three times.  The table shows the median.
* The tests ran in Docker containers on the same host (November 2026):
  * legacy: wkhtmltopdf 0.12.5 with patched Qt 4.8.7 WebKit, Debian 10;
  * Rust: this code base, version 0.13, `chrome` engine, Chromium
    156.0.8078.114, Debian 13.  The `chrome` engine code is the same in 0.14.0.

### Results

| Document | 0.12.5 (Qt WebKit) | Rust `chrome` engine | Rust `chrome` engine + `--disable-pdf-tagging` |
|---|---|---|---|
| 200 rows | 0.28 s, 45 KB | 0.51 s, 310 KB | not measured |
| 5000 rows | 2.05 s, 0.68 MB, 87 pages | 4.41 s, 7.5 MB, 131 pages | 2.32 s, 0.69 MB, 131 pages |
| 20 000 rows | 14.5 s, 2.6 MB, 348 pages | 25.4 s, 30.5 MB, 513 pages | **10.7 s**, 2.7 MB, 513 pages |

A second test used a simpler table with 20 000 rows:

| Chromium flags | Time | Size | `/StructElem` objects |
|---|---|---|---|
| default | 18.5 s | 20.9 MB | 140 002 |
| `--disable-pdf-tagging` | 6.4 s | 0.6 MB | 0 |

The first run of each engine is slower by approximately 1 s.
This is the start time of the browser.

### Analysis

* By default, Chromium makes a tagged PDF (accessibility tags).  The file
  for 5000 rows has 45 000 uncompressed `/StructElem` objects.  Thus the file
  is 11 times larger, and the conversion takes 2 times longer.
* With `--disable-pdf-tagging`, the file size is the same as in 0.12.5.
  For 20 000 rows, the `chrome` engine is 26 % faster than 0.12.5 and
  2.4 times faster than without the flag.
* The PDF has 1.5 times more pages than in 0.12.5.  Qt WebKit shrinks wide
  content (smart shrinking).  Chromium does not shrink it.
* The PDF without tags has no accessibility structure.  Screen readers get
  less information from it.

### How to use `--disable-pdf-tagging`

The `chrome` engine does not add this flag yet.  To add it, make a wrapper
script and set `CHROME_PATH` to this script:

```bash
cat > /usr/local/lib/chromium-headless.sh <<'EOF'
#!/bin/sh
exec /usr/bin/chromium --disable-pdf-tagging "$@"
EOF
chmod 755 /usr/local/lib/chromium-headless.sh
export CHROME_PATH=/usr/local/lib/chromium-headless.sh

wkhtmltopdf --backend chrome page.html output.pdf
```

The Chrome DevTools Protocol plan replaces this flag with the
`generateTaggedPDF: false` parameter of `Page.printToPDF`.

---

## Fixture benchmark: all engines

### Method

* Harness: `bench_all_fixtures` in `crates/tests/tests/bench.rs`, release build.
* `BENCH_BACKEND` selects the Rust engine.  5 iterations per fixture.
* The four runs were done one after another, never at the same time.
  Each run used `--test-threads=1`.
* Container: Debian 13, Rust 1.100.0, WebKitGTK 2.54.3, Chromium
  156.0.8078.114, Xvfb.  Host: 16 CPU threads, November 2026.
* C++ baseline: the legacy wkhtmltopdf 0.13.0 with patched Qt 4.8.7 WebKit,
  built for Debian 13 from
  [freeunitdev/wkhtmltopdf-legacy](https://github.com/freeunitdev/wkhtmltopdf-legacy).
  It was set with `WKHTMLTOPDF_BINARY`.

A "page" in the table is one conversion of one fixture.  Each fixture is
small: one or a few PDF pages.  Thus the numbers show mostly the start time
of the engine.

### Results (ms for one conversion)

| Fixture | `printpdf` | `webkit` | `chrome` | `chrome` + `--disable-pdf-tagging` | C++ 0.13 (Qt WebKit) |
|---|---|---|---|---|---|
| `simple` | 27.0 | 486.6 | 506.9 | 398.4 | 230 |
| `styled` | 20.8 | 391.6 | 396.7 | 403.7 | 231 |
| `headings` | 22.5 | 412.5 | 403.3 | 398.0 | 230 |
| `tables` | 25.7 | 392.7 | 406.7 | 400.5 | 236 |
| `images` | 22.7 | 395.6 | 409.7 | 398.3 | 236 |
| `flexbox` | 23.1 | 393.3 | 399.4 | 400.7 | 235 |
| `grid` | 23.9 | 390.2 | 402.4 | 407.5 | 234 |
| `print_media` | 22.8 | 395.4 | 413.2 | 407.5 | 232 |
| `page_breaks` | 26.5 | 411.3 | 413.2 | 407.4 | 238 |
| `header_footer` | 27.3 | 410.4 | 408.8 | 409.6 | 238 |
| `multi_page` | 33.3 | 399.9 | 415.1 | 409.6 | 242 |
| `toc` | 30.2 | 415.2 | 416.5 | 417.2 | 237 |
| `javascript` | 22.0 | 416.0 | 405.1 | 406.2 | 240 |
| `unicode_rtl` | 34.6 | 436.3 | 423.6 | 412.5 | 253 |
| `edge_cases` | 28.4 | 468.1 | 410.4 | 406.5 | 244 |
| **Overall, conversions per second** | **38.38** | **2.41** | **2.41** | **2.47** | **4.22** |

### Analysis

* `printpdf` is approximately 10 times faster than the C++ version.  It does
  not start a browser.  But it supports only simple HTML and CSS.
* `webkit` and `chrome` take approximately 400 ms for one small document.
  The C++ version takes approximately 235 ms.
* Two parts give the 400 ms: the 200 ms JavaScript delay (the default
  `--javascript-delay`, the same as in 0.12) and the start of the browser.
  `chrome` starts a new Chromium process for each document.
* `--disable-pdf-tagging` does not change the time for these small
  documents.  It is important only for large documents, see the section
  above.
* After the `webkit` run, the test process stopped with
  `Aborted (core dumped)`.  All results were already printed, and the test
  passed.  The cause is not known yet.
* The legacy C++ binary wrote `libpng error: IDAT: incorrect data check` five
  times for the `images` fixture.

### Memory

The harness reads the RSS of the test process only.  It does not include the
Chromium child process.  The summary table does not show RSS.

---

## How to reproduce

```bash
# Release build for accurate throughput numbers
cargo build --release -p wkhtmltopdf-tests

# Run the full suite (5 iterations per fixture)
BENCH_ITERATIONS=5 cargo test --release -p wkhtmltopdf-tests \
    -- --ignored --nocapture bench_all_fixtures

# Run a single fixture with 20 iterations
BENCH_ITERATIONS=20 cargo test --release -p wkhtmltopdf-tests \
    -- --ignored --nocapture bench_fixture_multi_page

# Compare against the C++ baseline (requires the binary on $PATH)
WKHTMLTOPDF_BINARY=/usr/local/bin/wkhtmltopdf \
BENCH_ITERATIONS=5 cargo test --release -p wkhtmltopdf-tests \
    -- --ignored --nocapture bench_all_fixtures

# Select the Rust engine: printpdf (default), webkit, or chrome.
# webkit on Linux needs a display and one test thread.
BENCH_BACKEND=webkit xvfb-run -a cargo test --release -p wkhtmltopdf-tests \
    -- --ignored --nocapture --test-threads=1 bench_all_fixtures
```
