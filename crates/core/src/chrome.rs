//! Chrome headless rendering backend.
//!
//! This module provides [`ChromeRenderer`], a [`Renderer`] implementation that
//! uses a locally installed Chrome or Chromium binary in headless mode.
//!
//! It also provides [`chrome_print_to_pdf`], which drives Chromium through
//! the DevTools protocol ([`crate::cdp`]) and calls `Page.printToPDF`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use crate::cdp::{CdpClient, CdpError};
use crate::header_footer::{pieces, replace_content, Attrs, Piece};
use crate::renderer::{HtmlInput, RenderError, RenderedPage, Renderer};

/// Locate the Chrome / Chromium binary.
///
/// Resolution order:
/// 1. `CHROME_PATH` environment variable (explicit user override).
/// 2. Well-known binary names on `$PATH`: `chromium`, `chromium-browser`,
///    `google-chrome-stable`, `google-chrome`.
/// 3. macOS application bundle paths.
fn find_chrome() -> Result<PathBuf, RenderError> {
    // 1. Explicit env-var override.
    if let Ok(p) = std::env::var("CHROME_PATH") {
        let path = PathBuf::from(&p);
        if path.exists() {
            return Ok(path);
        }
        return Err(RenderError::BackendUnavailable(format!(
            "CHROME_PATH is set to '{p}' but that path does not exist"
        )));
    }

    // 2. Well-known names on $PATH.
    let candidates = [
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
    ];
    for name in &candidates {
        if let Ok(output) = Command::new("which").arg(name).output() {
            if output.status.success() {
                let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path_str.is_empty() {
                    return Ok(PathBuf::from(path_str));
                }
            }
        }
    }

    // 3. macOS application bundles.
    #[cfg(target_os = "macos")]
    {
        let mac_paths = [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ];
        for p in &mac_paths {
            let path = PathBuf::from(p);
            if path.exists() {
                return Ok(path);
            }
        }
    }

    Err(RenderError::BackendUnavailable(
        "could not find Chrome or Chromium; install it or set CHROME_PATH".into(),
    ))
}

// ---------------------------------------------------------------------------
// ChromeRenderer – screenshots (PNG) via headless Chrome
// ---------------------------------------------------------------------------

/// A [`Renderer`] implementation that produces PNG screenshots using headless
/// Chrome's `--screenshot` flag.
pub struct ChromeRenderer {
    /// Milliseconds to wait after page load via a virtual-time-budget.
    pub js_delay: u32,
    /// Whether to disable the GPU sandbox (needed in some container envs).
    pub no_sandbox: bool,
    /// Whether the scripts of the page run. `false` for `-n`.
    pub enable_javascript: bool,
    /// Scripts to run after the page loads (`--run-script`), in order.
    /// With `enable_javascript = false`, they do not run, as in 0.12.
    pub run_scripts: Vec<String>,
}

impl ChromeRenderer {
    pub fn new() -> Self {
        Self {
            js_delay: 200,
            no_sandbox: false,
            enable_javascript: true,
            run_scripts: Vec::new(),
        }
    }
}

impl ChromeRenderer {
    /// PNG of the page through the DevTools protocol, as the PDF output
    /// does. The `--screenshot` switch of Chromium cannot run `--run-script`.
    /// With `--blink-settings=scriptEnabled=false`, it writes no file.
    fn screenshot_by_cdp(&self, chrome: &Path, url: &str) -> Result<RenderedPage, RenderError> {
        let opts = ChromePdfOptions {
            no_sandbox: self.no_sandbox,
            ..ChromePdfOptions::default()
        };
        let deadline = Instant::now() + opts.timeout;
        let (mut browser, mut cdp) = launch(chrome, &opts, deadline)?;
        let result = screenshot_with_cdp(&mut cdp, url, self, deadline);
        let bytes = finish(&mut browser, &mut cdp, result)?;
        Ok(RenderedPage {
            bytes,
            mime_type: "image/png".into(),
        })
    }
}

/// Run the CDP commands for a 1280×960 PNG of `url`.
fn screenshot_with_cdp<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    url: &str,
    r: &ChromeRenderer,
    deadline: Instant,
) -> Result<Vec<u8>, CdpError> {
    let session = attach_page(cdp)?;
    let s = Some(session.as_str());
    cdp.call("Page.enable", json!({}), s)?;
    cdp.call(
        "Page.setLifecycleEventsEnabled",
        json!({ "enabled": true }),
        s,
    )?;
    if !r.enable_javascript {
        cdp.call(
            "Emulation.setScriptExecutionDisabled",
            json!({ "value": true }),
            s,
        )?;
    }
    // The window size of the `--screenshot` path.
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": 1280, "height": 960, "deviceScaleFactor": 1, "mobile": false }),
        s,
    )?;
    navigate(cdp, url, s)?;
    if r.enable_javascript {
        for script in &r.run_scripts {
            evaluate(cdp, script, s, "--run-script")?;
        }
    }
    let delay = Duration::from_millis(r.js_delay as u64);
    std::thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
    let shot = cdp.call("Page.captureScreenshot", json!({ "format": "png" }), s)?;
    let data = shot["data"]
        .as_str()
        .ok_or_else(|| CdpError::Protocol("Page.captureScreenshot returned no data".into()))?;
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| CdpError::Protocol(format!("invalid base64 PNG: {e}")))
}

impl Default for ChromeRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer for ChromeRenderer {
    fn render(&self, input: &HtmlInput) -> Result<RenderedPage, RenderError> {
        let chrome = find_chrome()?;
        let url = input.to_url_string();
        if !self.enable_javascript || !self.run_scripts.is_empty() {
            return self.screenshot_by_cdp(&chrome, &url);
        }

        let tmp_dir = tempfile::tempdir()
            .map_err(|e| RenderError::Io(std::io::Error::other(format!("tmpdir: {e}"))))?;
        let screenshot_path = tmp_dir.path().join("screenshot.png");

        let mut cmd = Command::new(&chrome);
        cmd.arg("--headless=new")
            .arg("--disable-gpu")
            .arg(format!("--screenshot={}", screenshot_path.display()))
            .arg("--window-size=1280,960")
            .arg(format!("--virtual-time-budget={}", self.js_delay))
            .arg("--hide-scrollbars");

        if self.no_sandbox {
            cmd.arg("--no-sandbox");
        }
        private_xdg_dirs(&mut cmd, tmp_dir.path());

        cmd.arg(&url);

        let output = cmd.output().map_err(|e| {
            RenderError::BackendUnavailable(format!(
                "failed to run Chrome at '{}': {e}",
                chrome.display()
            ))
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(RenderError::RenderFailed(format!(
                "Chrome exited with {}: {stderr}",
                output.status
            )));
        }

        let bytes = std::fs::read(&screenshot_path).map_err(RenderError::Io)?;

        Ok(RenderedPage {
            bytes,
            mime_type: "image/png".into(),
        })
    }
}

// ---------------------------------------------------------------------------
// PDF output via the DevTools protocol (Page.printToPDF)
// ---------------------------------------------------------------------------

/// Settings for `Page.printToPDF`.
#[derive(Debug, Clone)]
pub struct ChromePdfOptions {
    /// Portrait page width/height in inches. For landscape output, keep the
    /// portrait values and set `landscape`: Chromium rotates the page.
    pub page_width_inches: f64,
    pub page_height_inches: f64,
    /// Margins in inches.
    pub margin_top_inches: f64,
    pub margin_bottom_inches: f64,
    pub margin_left_inches: f64,
    pub margin_right_inches: f64,
    /// Whether to print background graphics.
    pub print_background: bool,
    /// Whether to render in landscape orientation.
    pub landscape: bool,
    /// Wall-clock delay in milliseconds after the load event.
    pub js_delay: u32,
    /// Disable the Chromium sandbox (for container environments).
    pub no_sandbox: bool,
    /// Whether to generate a tagged (accessible) PDF.
    pub generate_tagged_pdf: bool,
    /// Use the `print` CSS media type. If false, the page is printed with
    /// the `screen` media type, as wkhtmltopdf 0.12 does.
    pub print_media_type: bool,
    /// Wait until `window.status` has this value before printing.
    pub window_status: Option<String>,
    /// Let the page run JavaScript (`--disable-javascript` sets false).
    pub enable_javascript: bool,
    /// Text of the user style sheet (`--user-style-sheet`).
    pub user_style_sheet: Option<String>,
    /// Scripts to run after the page loads (`--run-script`), in order.
    pub run_scripts: Vec<String>,
    /// Encoding for local pages without a charset (`--encoding`).
    pub default_encoding: Option<String>,
    /// `--zoom`: content scale factor.
    pub zoom: f64,
    /// Shrink the page as Qt WebKit does (`--enable-smart-shrinking`).
    pub smart_shrinking: bool,
    /// Chromium header template (see [`crate::header_footer`]).
    pub header_template: Option<String>,
    /// Chromium footer template (see [`crate::header_footer`]).
    pub footer_template: Option<String>,
    /// Total time limit for one conversion. When it expires, the
    /// Chromium process group is killed. The default is 60 seconds. The
    /// environment variable `WKHTMLTOPDF_CHROME_TIMEOUT` (seconds) changes it.
    pub timeout: Duration,
    /// Print every page on its own with fixed page numbers (see
    /// [`PageNumbering`]). Used when several inputs share one numbering.
    pub numbering: Option<PageNumbering>,
}

/// Page numbers of one input inside a document built from several inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageNumbering {
    /// Number of the first page of this input in the whole document.
    pub first: u32,
    /// Number of pages in the whole document.
    pub total: u32,
    /// Number of pages of this input.
    pub pages: u32,
}

/// Default time limit: `WKHTMLTOPDF_CHROME_TIMEOUT` seconds, or 60.
/// The same limit applies to each HTTP load of the `pdf` crate.
pub fn default_timeout() -> Duration {
    let secs = std::env::var("WKHTMLTOPDF_CHROME_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(60);
    Duration::from_secs(secs)
}

impl Default for ChromePdfOptions {
    fn default() -> Self {
        // A4 in inches: 8.27 × 11.69
        Self {
            page_width_inches: 8.27,
            page_height_inches: 11.69,
            margin_top_inches: 0.39, // ~10mm
            margin_bottom_inches: 0.39,
            margin_left_inches: 0.39,
            margin_right_inches: 0.39,
            print_background: true,
            landscape: false,
            js_delay: 200,
            no_sandbox: false,
            generate_tagged_pdf: false,
            print_media_type: false,
            window_status: None,
            enable_javascript: true,
            user_style_sheet: None,
            run_scripts: Vec::new(),
            default_encoding: None,
            zoom: 1.0,
            smart_shrinking: true,
            header_template: None,
            footer_template: None,
            timeout: default_timeout(),
            numbering: None,
        }
    }
}

/// Qt WebKit lays out a printed page `1.25` times wider than the paper
/// and shrinks it to the paper width. Wider content shrinks up to `2`
/// times. wkhtmltopdf 0.12 calls this smart shrinking.
pub const MIN_SHRINK: f64 = 1.25;
/// The largest shrink factor of smart shrinking.
pub const MAX_SHRINK: f64 = 2.0;
/// Range of the `scale` parameter of `Page.printToPDF`.
const SCALE_RANGE: (f64, f64) = (0.1, 2.0);

/// Blink repeats `<thead>` and `<tfoot>` on each page only when they have
/// `break-inside: avoid`. Its user agent style sheet sets this rule only
/// for `@media print`. With the `screen` media type of wkhtmltopdf 0.12,
/// the rule is lost, and the table header is printed on page 1 only.
///
/// The backend adds the rule as the first style of the document, in its
/// own cascade layer (see [`first_style_js`]).
pub const REPEAT_TABLE_HEADERS_CSS: &str = "thead, tfoot { break-inside: avoid; }";

/// Blink gives `<table rules>` without `frame` and `border` the border
/// style `hidden`. The hidden table border wins over the outer borders of
/// the cells, so only the lines between the cells are printed. Qt WebKit
/// of wkhtmltopdf 0.12 prints the outer borders of the cells too.
pub const TABLE_RULES_CSS: &str = "table[rules]:not([frame]):not([border]) { border-style: none; }";

/// A script that adds `css` as the first style of the document, inside the
/// cascade layer `layer`.
///
/// A normal rule of the author is not in a layer, so it wins over the
/// layer. An `!important` rule of the layer wins over an `!important`
/// rule of the author. This is the cascade of a user style sheet, as in
/// wkhtmltopdf 0.12. The `style` attribute of an element still wins.
/// An earlier layer has a lower priority: the last inserted style is the
/// first in the document.
pub fn first_style_js(layer: &str, css: &str) -> String {
    let css = format!("@layer {layer} {{\n{css}\n}}");
    format!(
        "(() => {{\
         const s = document.createElement('style');\
         s.textContent = {};\
         const p = document.head || document.documentElement;\
         if (p) {{ p.insertBefore(s, p.firstChild); }}\
         }})()",
        Value::String(css.to_string())
    )
}

/// Width of the printable area in CSS pixels (96 per inch).
pub fn printable_width_px(opts: &ChromePdfOptions) -> f64 {
    (paper_width_px(opts) - (opts.margin_left_inches + opts.margin_right_inches) * 96.0).max(1.0)
}

fn zoom_of(opts: &ChromePdfOptions) -> f64 {
    if opts.zoom.is_finite() && opts.zoom > 0.0 {
        opts.zoom
    } else {
        1.0
    }
}

/// Viewport width for the smart shrinking layout, in CSS pixels.
pub fn layout_width_px(opts: &ChromePdfOptions) -> f64 {
    (printable_width_px(opts) * MIN_SHRINK / zoom_of(opts)).round()
}

/// The `scale` for `Page.printToPDF` and an optional warning.
///
/// `content_width_px` is the document width (`scrollWidth`) in the
/// smart shrinking layout. It is `None` when smart shrinking is off.
pub fn print_scale(
    opts: &ChromePdfOptions,
    content_width_px: Option<f64>,
) -> (f64, Option<String>) {
    let zoom = zoom_of(opts);
    let shrink = match content_width_px {
        Some(w) if opts.smart_shrinking => {
            (zoom * w / printable_width_px(opts)).clamp(MIN_SHRINK, MAX_SHRINK)
        }
        _ => 1.0,
    };
    let scale = zoom / shrink;
    let clamped = scale.clamp(SCALE_RANGE.0, SCALE_RANGE.1);
    let warning = if zoom != opts.zoom {
        Some(format!(
            "Warning: --zoom {} is not a positive number, using 1",
            opts.zoom
        ))
    } else {
        (clamped != scale).then(|| {
            format!(
                "Warning: page scale {scale:.3} (--zoom {zoom}) is out of the range \
                 {}-{}, using {clamped}",
                SCALE_RANGE.0, SCALE_RANGE.1
            )
        })
    };
    (clamped, warning)
}

/// Build the parameters of `Page.printToPDF`.
pub fn print_to_pdf_params(opts: &ChromePdfOptions) -> Value {
    use crate::header_footer::EMPTY_TEMPLATE;
    let bands = opts.header_template.is_some() || opts.footer_template.is_some();
    let mut params = json!({
        "paperWidth": opts.page_width_inches,
        "paperHeight": opts.page_height_inches,
        "landscape": opts.landscape,
        "marginTop": opts.margin_top_inches,
        "marginBottom": opts.margin_bottom_inches,
        "marginLeft": opts.margin_left_inches,
        "marginRight": opts.margin_right_inches,
        "printBackground": opts.print_background,
        "displayHeaderFooter": bands,
        "generateTaggedPDF": opts.generate_tagged_pdf,
        // CSS `@page { size }` wins over the switches, so templates that
        // already use CSS keep their page size.
        "preferCSSPageSize": true,
    });
    if bands {
        // Without a template Chromium prints its own band (title, date),
        // so a missing band gets an empty template.
        params["headerTemplate"] = json!(opts.header_template.as_deref().unwrap_or(EMPTY_TEMPLATE));
        params["footerTemplate"] = json!(opts.footer_template.as_deref().unwrap_or(EMPTY_TEMPLATE));
    }
    params
}

/// A running Chromium. Dropping it kills the whole process group.
struct Browser {
    child: Child,
    log: PathBuf,
    _profile: tempfile::TempDir,
    _work: tempfile::TempDir,
}

impl Browser {
    /// Last lines of the Chromium stderr, for error messages.
    fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = &lines[lines.len().saturating_sub(5)..];
        if tail.is_empty() {
            String::new()
        } else {
            format!("\nChromium log:\n{}", tail.join("\n"))
        }
    }

    /// Wait until the browser exits, at most `limit`.
    fn wait_exit(&mut self, limit: Duration) {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: kill(2) with a negative pid sends a signal to the process
        // group that `launch` created for this child.
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Point the Chromium config and cache directories into `dir`.
///
/// By default Chromium writes them under `$HOME/.config` and `$HOME/.cache`,
/// and puts the crashpad database there. PHP workers often run with a
/// read-only `HOME` (for example `www-data` with `HOME=/var/www`), and then
/// Chromium exits at start. `HOME` itself stays as is, so `~/.fonts` works.
fn private_xdg_dirs(cmd: &mut Command, dir: &Path) {
    cmd.env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"));
}

/// Start Chromium with `--remote-debugging-pipe` on descriptors 3 and 4.
#[cfg(unix)]
fn launch(
    chrome: &Path,
    opts: &ChromePdfOptions,
    deadline: Instant,
) -> Result<(Browser, CdpClient<std::io::PipeWriter>), RenderError> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let profile = tempfile::tempdir().map_err(RenderError::Io)?;
    let work = tempfile::tempdir().map_err(RenderError::Io)?;
    let log = work.path().join("chromium.log");
    let log_file = std::fs::File::create(&log).map_err(RenderError::Io)?;

    // Chromium reads commands from fd 3 and writes replies to fd 4.
    let (child_in, parent_out) = std::io::pipe().map_err(RenderError::Io)?;
    let (parent_in, child_out) = std::io::pipe().map_err(RenderError::Io)?;
    let r = child_in.as_raw_fd();
    let w = child_out.as_raw_fd();

    let mut cmd = Command::new(chrome);
    cmd.arg("--headless=new")
        .arg("--remote-debugging-pipe")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-gpu")
        .arg("--hide-scrollbars")
        .arg(format!("--user-data-dir={}", profile.path().display()));
    if opts.no_sandbox {
        cmd.arg("--no-sandbox");
    }
    private_xdg_dirs(&mut cmd, work.path());
    cmd.arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log_file);

    // SAFETY: the closure runs in the child between fork and exec. It calls
    // only async-signal-safe functions (fcntl, dup2, close, setpgid).
    unsafe {
        cmd.pre_exec(move || {
            // Move both ends above fd 10 first, so that dup2 to 3 cannot
            // overwrite the other end.
            let r2 = libc::fcntl(r, libc::F_DUPFD, 10);
            let w2 = libc::fcntl(w, libc::F_DUPFD, 10);
            if r2 < 0 || w2 < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::dup2(r2, 3) < 0 || libc::dup2(w2, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(r2);
            libc::close(w2);
            // Own process group: one kill() stops all Chromium processes.
            if libc::setpgid(0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let child = cmd.spawn().map_err(|e| {
        RenderError::BackendUnavailable(format!(
            "failed to run Chrome at '{}': {e}",
            chrome.display()
        ))
    })?;
    drop(child_in);
    drop(child_out);

    let browser = Browser {
        child,
        log,
        _profile: profile,
        _work: work,
    };
    Ok((browser, CdpClient::new(parent_out, parent_in, deadline)))
}

#[cfg(not(unix))]
fn launch(
    _chrome: &Path,
    _opts: &ChromePdfOptions,
    _deadline: Instant,
) -> Result<(Browser, CdpClient<std::io::PipeWriter>), RenderError> {
    Err(RenderError::BackendUnavailable(
        "the chrome PDF backend needs a Unix system (DevTools pipe)".into(),
    ))
}

/// Attach to the page target of the browser. Return the session id.
fn attach_page<W: std::io::Write>(cdp: &mut CdpClient<W>) -> Result<String, CdpError> {
    let targets = cdp.call("Target.getTargets", json!({}), None)?;
    let page = targets["targetInfos"]
        .as_array()
        .and_then(|t| t.iter().find(|i| i["type"] == "page"))
        .and_then(|i| i["targetId"].as_str())
        .map(str::to_string);
    let target_id = match page {
        Some(id) => id,
        None => cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None)?["targetId"]
            .as_str()
            .ok_or_else(|| CdpError::Protocol("no targetId from Chromium".into()))?
            .to_string(),
    };
    let attached = cdp.call(
        "Target.attachToTarget",
        json!({ "targetId": target_id, "flatten": true }),
        None,
    )?;
    attached["sessionId"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| CdpError::Protocol("no sessionId from Chromium".into()))
}

/// Open `url` and wait for its `load` event.
fn navigate<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    url: &str,
    s: Option<&str>,
) -> Result<(), CdpError> {
    let nav = cdp.call("Page.navigate", json!({ "url": url }), s)?;
    if let Some(err) = nav["errorText"].as_str().filter(|e| !e.is_empty()) {
        return Err(CdpError::Command {
            method: "Page.navigate".into(),
            message: format!("failed to load {url}: {err}"),
        });
    }
    // The `load` event of this navigation. A `load` of the start page
    // (about:blank) has another loaderId and does not count.
    match (nav["frameId"].as_str(), nav["loaderId"].as_str()) {
        (Some(frame), Some(loader)) => {
            let mut wait = LoadWait::new(frame, loader);
            loop {
                let (method, p) = cdp.wait_any(
                    &["Page.frameNavigated", "Page.lifecycleEvent"],
                    s,
                    |m, p| wait.wants(m, p),
                )?;
                if wait.done(&method, &p) {
                    return Ok(());
                }
            }
        }
        _ => cdp.wait_event("Page.loadEventFired", s).map(|_| ()),
    }
}

/// Run the CDP commands for one page and return the PDF bytes.
fn print_with_cdp<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    url: &str,
    opts: &ChromePdfOptions,
    deadline: Instant,
) -> Result<Vec<Vec<u8>>, CdpError> {
    let session = attach_page(cdp)?;
    let s = Some(session.as_str());

    cdp.call("Page.enable", json!({}), s)?;
    cdp.call(
        "Page.setLifecycleEventsEnabled",
        json!({ "enabled": true }),
        s,
    )?;
    set_font_families(cdp, s)?;
    if !opts.print_media_type {
        // wkhtmltopdf 0.12 renders with the screen media type.
        cdp.call(
            "Emulation.setEmulatedMedia",
            json!({ "media": "screen" }),
            s,
        )?;
    }

    if !opts.enable_javascript {
        // Scripts of the page do not run. `Runtime.evaluate` of the
        // backend still runs.
        cdp.call(
            "Emulation.setScriptExecutionDisabled",
            json!({ "value": true }),
            s,
        )?;
    }

    if opts.smart_shrinking {
        // Lay out the page as wide as Qt WebKit does, to measure it.
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": layout_width_px(opts) as i64,
                "height": 960,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
            s,
        )?;
    }

    navigate(cdp, url, s)?;

    // wkhtmltopdf 0.12 runs `--run-script` right after the load, before
    // `--javascript-delay` and `--window-status`. With
    // `--disable-javascript`, 0.12 does not run them.
    if let Some(css) = &opts.user_style_sheet {
        let js = first_style_js("wkhtmltopdf-user", css);
        evaluate(cdp, &js, s, "--user-style-sheet")?;
    }
    if opts.enable_javascript {
        for script in &opts.run_scripts {
            evaluate(cdp, script, s, "--run-script")?;
        }
    }

    let delay = Duration::from_millis(opts.js_delay as u64);
    let left = deadline.saturating_duration_since(Instant::now());
    std::thread::sleep(delay.min(left));

    if let Some(status) = &opts.window_status {
        loop {
            let r = cdp.call(
                "Runtime.evaluate",
                json!({ "expression": "window.status", "returnByValue": true }),
                s,
            )?;
            if r["result"]["value"].as_str() == Some(status.as_str()) {
                break;
            }
            if Instant::now() >= deadline {
                return Err(CdpError::Timeout(format!("window.status = {status:?}")));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    if !opts.print_media_type {
        // Inserted after the user style sheet: its layer is lower.
        let js = first_style_js("wkhtmltopdf-thead", REPEAT_TABLE_HEADERS_CSS);
        evaluate(cdp, &js, s, "thead")?;
    }
    let js = first_style_js("wkhtmltopdf-rules", TABLE_RULES_CSS);
    evaluate(cdp, &js, s, "rules")?;

    let content_width = if opts.smart_shrinking {
        let r = cdp.call(
            "Runtime.evaluate",
            json!({
                "expression": "Math.max(document.documentElement.scrollWidth, \
                               document.body ? document.body.scrollWidth : 0)",
                "returnByValue": true,
            }),
            s,
        )?;
        cdp.call("Emulation.clearDeviceMetricsOverride", json!({}), s)?;
        r["result"]["value"].as_f64()
    } else {
        None
    };
    let (scale, warning) = print_scale(opts, content_width);
    if let Some(w) = warning {
        eprintln!("{w}");
    }
    let mut params = print_to_pdf_params(opts);
    params["scale"] = json!(scale);
    fit_bands(cdp, opts, &mut params)?;
    match opts.numbering {
        None => Ok(vec![print_page(cdp, params, s)?]),
        Some(n) => print_numbered(&params, n, |p| print_page(cdp, p, s)),
    }
}

/// wkhtmltopdf 0.12 (Qt WebKit) prints the default font, `serif` and
/// `sans-serif` with the font that fontconfig gives for Helvetica.
/// Chromium prints the default font with Times and does not use the
/// fontconfig substitutes, so the family name comes from `fc-match`.
/// `monospace` stays: Qt WebKit also prints it with Helvetica, but this
/// breaks the alignment of code.
fn qt_font_family() -> &'static str {
    static FAMILY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FAMILY.get_or_init(|| {
        std::process::Command::new("fc-match")
            .args(["-f", "%{family[0]}", "Helvetica"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|f| f.trim().to_string())
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| "Helvetica".into())
    })
}

/// Use the font families of wkhtmltopdf 0.12 in the page of session `s`.
/// The header and footer templates use them too.
fn set_font_families<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    s: Option<&str>,
) -> Result<(), CdpError> {
    let family = qt_font_family();
    cdp.call(
        "Page.setFontFamilies",
        json!({ "fontFamilies": {
            "standard": family,
            "serif": family,
            "sansSerif": family,
        }}),
        s,
    )?;
    Ok(())
}

/// Paper width in CSS pixels (96 per inch), after the rotation.
fn paper_width_px(opts: &ChromePdfOptions) -> f64 {
    let paper = if opts.landscape {
        opts.page_height_inches
    } else {
        opts.page_width_inches
    };
    paper * 96.0
}

/// wkhtmltopdf 0.12 measures the header and the footer with their images.
/// If a band is higher than its margin, the margin becomes the band height
/// plus the spacing. An HTML band gets the scale of a body that fits the
/// page: `--zoom`, and the smart shrinking factor when it is on.
fn fit_bands<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    opts: &ChromePdfOptions,
    params: &mut Value,
) -> Result<(), CdpError> {
    use crate::header_footer::{fit, GAP_ATTR};
    let (zoom, _) = print_scale(opts, Some(0.0));
    for (key, margin) in [
        ("headerTemplate", "marginTop"),
        ("footerTemplate", "marginBottom"),
    ] {
        let Some(template) = params[key].as_str().filter(|t| t.contains(GAP_ATTR)) else {
            continue;
        };
        let margin_mm = params[margin].as_f64().unwrap_or(0.0) * 25.4;
        let zoomed = fit(template, zoom, margin_mm);
        let band_mm = band_height_px(cdp, opts, &zoomed)? * 25.4 / 96.0;
        if band_mm > margin_mm {
            params[key] = json!(fit(template, zoom, band_mm));
            params[margin] = json!(band_mm / 25.4);
        } else {
            params[key] = json!(zoomed);
        }
    }
    Ok(())
}

/// Height in CSS pixels of the band content with the line and the spacing.
/// The template is opened in a new tab as wide as the paper. The `load`
/// event comes after the images, so their size is known.
fn band_height_px<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    opts: &ChromePdfOptions,
    template: &str,
) -> Result<f64, CdpError> {
    let target = cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None)?
        ["targetId"]
        .as_str()
        .ok_or_else(|| CdpError::Protocol("no targetId from Chromium".into()))?
        .to_string();
    let result = measure_in_target(cdp, opts, &target, template);
    // The tab is not needed after the measurement.
    let _ = cdp.call("Target.closeTarget", json!({ "targetId": target }), None);
    result
}

fn measure_in_target<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    opts: &ChromePdfOptions,
    target: &str,
    template: &str,
) -> Result<f64, CdpError> {
    use crate::header_footer::GAP_ATTR;
    let attached = cdp.call(
        "Target.attachToTarget",
        json!({ "targetId": target, "flatten": true }),
        None,
    )?;
    let session = attached["sessionId"]
        .as_str()
        .ok_or_else(|| CdpError::Protocol("no sessionId from Chromium".into()))?
        .to_string();
    let s = Some(session.as_str());
    cdp.call("Page.enable", json!({}), s)?;
    cdp.call(
        "Page.setLifecycleEventsEnabled",
        json!({ "enabled": true }),
        s,
    )?;
    set_font_families(cdp, s)?;
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": paper_width_px(opts).round() as i64,
            "height": 600,
            "deviceScaleFactor": 1,
            "mobile": false,
        }),
        s,
    )?;
    let doc = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head>\
         <body style=\"margin:0\">{template}</body></html>"
    );
    let url = format!(
        "data:text/html;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(doc)
    );
    navigate(cdp, &url, s)?;
    let r = cdp.call(
        "Runtime.evaluate",
        json!({
            "expression": format!(
                "(() => {{ const e = document.querySelector('[{GAP_ATTR}]'); \
                 return e ? e.getBoundingClientRect().height : 0; }})()"
            ),
            "returnByValue": true,
        }),
        s,
    )?;
    Ok(r["result"]["value"].as_f64().unwrap_or(0.0))
}

/// Run `script` in the page. An exception of the script is a warning,
/// as in wkhtmltopdf 0.12: the conversion goes on.
fn evaluate<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    script: &str,
    session: Option<&str>,
    what: &str,
) -> Result<(), CdpError> {
    let r = cdp.call("Runtime.evaluate", json!({ "expression": script }), session)?;
    if let Some(e) = r.get("exceptionDetails") {
        let text = e["exception"]["description"]
            .as_str()
            .or_else(|| e["text"].as_str())
            .unwrap_or("exception");
        eprintln!("Warning: {what}: {text}");
    }
    Ok(())
}

/// Waits for the `load` of the main frame. A script can start a new
/// navigation before `load` (`location.replace`). The new document has
/// another loaderId, so the expected loaderId follows `Page.frameNavigated`
/// of the main frame.
struct LoadWait {
    frame: String,
    loader: String,
}

impl LoadWait {
    fn new(frame: &str, loader: &str) -> Self {
        Self {
            frame: frame.into(),
            loader: loader.into(),
        }
    }

    /// Events of the main frame that can change the state.
    fn wants(&self, method: &str, p: &Value) -> bool {
        match method {
            "Page.frameNavigated" => p["frame"]["id"] == self.frame.as_str(),
            "Page.lifecycleEvent" => p["frameId"] == self.frame.as_str() && p["name"] == "load",
            _ => false,
        }
    }

    /// Take one event from [`wants`](Self::wants). Return true on the
    /// `load` of the current document.
    fn done(&mut self, method: &str, p: &Value) -> bool {
        if method == "Page.frameNavigated" {
            if let Some(l) = p["frame"]["loaderId"].as_str() {
                self.loader = l.into();
            }
            return false;
        }
        p["loaderId"] == self.loader.as_str()
    }
}

/// Chromium numbers the pages of one print job. For a document built from
/// several inputs, print each page with fixed numbers. The page count comes
/// from the first render. If the second render has a different count, the
/// numbers are wrong or pages are lost, so this is an error.
fn print_numbered(
    params: &Value,
    n: PageNumbering,
    mut print: impl FnMut(Value) -> Result<Vec<u8>, CdpError>,
) -> Result<Vec<Vec<u8>>, CdpError> {
    let changed = |detail: String| {
        CdpError::Protocol(format!(
            "page count changed between two renders of the same input \
             (first render: {} pages): {detail}",
            n.pages
        ))
    };
    let mut pages = Vec::with_capacity(n.pages as usize);
    for k in 0..n.pages {
        let mut p = params.clone();
        p["pageRanges"] = json!((k + 1).to_string());
        for key in ["headerTemplate", "footerTemplate"] {
            if let Some(t) = p[key].as_str() {
                p[key] = json!(fill_page_vars(t, n.first + k, n.total));
            }
        }
        let page = print(p).map_err(|e| match e {
            CdpError::Command { message, .. } => changed(message),
            e => e,
        })?;
        pages.push(page);
    }
    // Page n.pages + 1 must not exist.
    let mut probe = params.clone();
    probe["pageRanges"] = json!((n.pages + 1).to_string());
    match print(probe) {
        Ok(_) => Err(changed(format!("page {} exists", n.pages + 1))),
        // Chromium: "Page range exceeds page count". Other errors go to the caller.
        Err(CdpError::Command { message, .. }) if message.contains("exceeds page count") => {
            Ok(pages)
        }
        Err(e) => Err(e),
    }
}

fn print_page<W: std::io::Write>(
    cdp: &mut CdpClient<W>,
    params: Value,
    session: Option<&str>,
) -> Result<Vec<u8>, CdpError> {
    let pdf = cdp.call("Page.printToPDF", params, session)?;
    let data = pdf["data"]
        .as_str()
        .ok_or_else(|| CdpError::Protocol("Page.printToPDF returned no data".into()))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| CdpError::Protocol(format!("invalid base64 PDF: {e}")))?;
    if bytes.len() < 4 || &bytes[..4] != b"%PDF" {
        return Err(CdpError::Protocol(
            "Chrome produced an invalid PDF (missing %PDF header)".into(),
        ));
    }
    Ok(bytes)
}

/// Chromium fills the elements with these classes in a template.
const PAGE_CLASSES: [&str; 2] = ["pageNumber", "totalPages"];

/// The first class of `PAGE_CLASSES` in the `class` attribute.
fn page_class(attrs: &Attrs) -> Option<&'static str> {
    let value = attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("class"))?
        .1
        .as_deref()?;
    PAGE_CLASSES
        .into_iter()
        .find(|c| value.split_whitespace().any(|v| v == *c))
}

/// Replace the content of the `pageNumber` and `totalPages` elements of a
/// Chromium template with fixed numbers.
pub fn fill_page_vars(template: &str, page: u32, total: u32) -> String {
    replace_content(template, |_, attrs| {
        let class = page_class(attrs)?;
        // Chromium fills every element with these classes itself, so the
        // class is renamed and the number is written as text.
        for (k, v) in attrs.iter_mut() {
            if let (true, Some(v)) = (k.eq_ignore_ascii_case("class"), v) {
                *v = v
                    .split_whitespace()
                    .map(|c| {
                        if c == class {
                            format!("wk-{c}")
                        } else {
                            c.into()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
            }
        }
        Some(if class == "pageNumber" { page } else { total }.to_string())
    })
}

/// Return true if a Chromium template has a `pageNumber` or `totalPages`
/// element.
pub fn uses_page_vars(template: &str) -> bool {
    pieces(template).any(|p| matches!(p, Piece::Start(_, attrs, _) if page_class(&attrs).is_some()))
}

/// Print a warning once per process when fontconfig has no font with
/// Cyrillic letters. Without such a font Chromium prints Russian text as
/// empty boxes. If `fc-list` is missing, there is no warning.
fn warn_if_no_cyrillic_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Ok(out) = std::process::Command::new("fc-list")
            .args([":lang=ru", "family"])
            .output()
        else {
            return;
        };
        if out.status.success() && out.stdout.iter().all(u8::is_ascii_whitespace) {
            eprintln!(
                "Warning: no fonts with Cyrillic letters found (fc-list :lang=ru is empty). \
                 Install fonts-dejavu-core or fonts-liberation2."
            );
        }
    });
}

/// Render an HTML page to PDF with Chromium through the DevTools protocol.
///
/// The function starts one Chromium, sends `Page.printToPDF` and stops the
/// browser. On a timeout or an error, the Chromium process group is killed.
pub fn chrome_print_to_pdf(
    input: &HtmlInput,
    opts: &ChromePdfOptions,
) -> Result<Vec<u8>, RenderError> {
    let mut opts = opts.clone();
    opts.numbering = None;
    let mut pages = print_pages(input, &opts)?;
    Ok(pages.remove(0))
}

/// Like [`chrome_print_to_pdf`], but print every page into its own PDF with
/// the page numbers of `opts.numbering`.
pub fn chrome_print_numbered(
    input: &HtmlInput,
    opts: &ChromePdfOptions,
) -> Result<Vec<Vec<u8>>, RenderError> {
    print_pages(input, opts)
}

fn print_pages(input: &HtmlInput, opts: &ChromePdfOptions) -> Result<Vec<Vec<u8>>, RenderError> {
    let chrome = find_chrome()?;
    warn_if_no_cyrillic_fonts();
    let deadline = Instant::now() + opts.timeout;
    let (mut browser, mut cdp) = launch(&chrome, opts, deadline)?;

    // `--encoding`: print a copy of the page with a charset declaration.
    // The copy is deleted when `_copy` goes out of scope.
    let mut _copy = None;
    let input = match (input, &opts.default_encoding) {
        (HtmlInput::File(path), Some(enc)) => {
            match crate::charset::copy_with_charset(path, enc).map_err(RenderError::Io)? {
                Some(copy) => {
                    let copy_input = HtmlInput::File(copy.path().to_path_buf());
                    _copy = Some(copy);
                    copy_input
                }
                None => input.clone(),
            }
        }
        _ => input.clone(),
    };

    let result = print_with_cdp(&mut cdp, &input.to_url_string(), opts, deadline);
    finish(&mut browser, &mut cdp, result)
}

/// Close the browser after `result`. Add the Chromium log to an error.
fn finish<T, W: std::io::Write>(
    browser: &mut Browser,
    cdp: &mut CdpClient<W>,
    result: Result<T, CdpError>,
) -> Result<T, RenderError> {
    match result {
        Ok(value) => {
            // Ask for a clean exit. Chromium can close the pipe before it
            // replies, so the result of this call is not important.
            let _ = cdp.call("Browser.close", json!({}), None);
            browser.wait_exit(Duration::from_secs(5));
            Ok(value)
        }
        // The Chromium log helps only when the browser stopped or hung.
        Err(e @ (CdpError::Closed(_) | CdpError::Timeout(_))) => Err(RenderError::RenderFailed(
            format!("{e}{}", browser.log_tail()),
        )),
        Err(e) => Err(RenderError::RenderFailed(e.to_string())),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_params_carry_page_settings() {
        let opts = ChromePdfOptions {
            landscape: true,
            print_background: false,
            margin_top_inches: 1.5,
            ..ChromePdfOptions::default()
        };
        let p = print_to_pdf_params(&opts);
        assert_eq!(p["paperWidth"], 8.27);
        assert_eq!(p["paperHeight"], 11.69);
        assert_eq!(p["landscape"], true);
        assert_eq!(p["marginTop"], 1.5);
        assert_eq!(p["printBackground"], false);
        assert_eq!(p["generateTaggedPDF"], false);
        assert_eq!(p["preferCSSPageSize"], true);
        assert_eq!(p["displayHeaderFooter"], false);
        assert!(p.get("headerTemplate").is_none());
    }

    fn scale_of(opts: ChromePdfOptions, width: Option<f64>) -> f64 {
        print_scale(&opts, width).0
    }

    #[test]
    fn printable_width_follows_orientation() {
        let a4 = ChromePdfOptions::default();
        assert!((printable_width_px(&a4) - (8.27 - 0.78) * 96.0).abs() < 0.01);
        let land = ChromePdfOptions {
            landscape: true,
            ..ChromePdfOptions::default()
        };
        assert!((printable_width_px(&land) - (11.69 - 0.78) * 96.0).abs() < 0.01);
    }

    #[test]
    fn smart_shrinking_scale() {
        let o = ChromePdfOptions::default();
        let w = printable_width_px(&o);
        // A narrow page shrinks by the minimum factor.
        assert!((scale_of(o.clone(), Some(w)) - 0.8).abs() < 1e-9);
        // A page 1.6 times wider than the paper shrinks by 1.6.
        assert!((scale_of(o.clone(), Some(w * 1.6)) - 1.0 / 1.6).abs() < 1e-9);
        // Very wide pages stop at the maximum factor.
        assert!((scale_of(o.clone(), Some(w * 5.0)) - 0.5).abs() < 1e-9);
        // The layout viewport is 1.25 times the printable width.
        assert!((layout_width_px(&o) - (w * 1.25).round()).abs() < 1e-9);
    }

    #[test]
    fn zoom_and_shrinking() {
        let o = ChromePdfOptions {
            zoom: 0.82,
            ..ChromePdfOptions::default()
        };
        let w = printable_width_px(&o);
        assert!((scale_of(o.clone(), Some(w / 0.82)) - 0.82 / 1.25).abs() < 1e-9);
        let off = ChromePdfOptions {
            zoom: 0.5,
            smart_shrinking: false,
            ..ChromePdfOptions::default()
        };
        assert!((scale_of(off, Some(w * 3.0)) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn scale_out_of_range_is_clamped() {
        let big = ChromePdfOptions {
            zoom: 5.0,
            smart_shrinking: false,
            ..ChromePdfOptions::default()
        };
        let (scale, warning) = print_scale(&big, None);
        assert_eq!(scale, 2.0);
        assert!(warning.unwrap().contains("out of the range"));
        let small = ChromePdfOptions {
            zoom: 0.05,
            smart_shrinking: false,
            ..ChromePdfOptions::default()
        };
        assert_eq!(print_scale(&small, None).0, 0.1);
        let ok = ChromePdfOptions::default();
        assert!(print_scale(&ok, None).1.is_none());
    }

    #[test]
    fn bad_zoom_warns_and_uses_one() {
        for zoom in [0.0, -1.0, f64::NAN] {
            let o = ChromePdfOptions {
                zoom,
                smart_shrinking: false,
                ..ChromePdfOptions::default()
            };
            let (scale, warning) = print_scale(&o, None);
            assert_eq!(scale, 1.0);
            assert!(
                warning
                    .as_deref()
                    .is_some_and(|w| w.contains("not a positive number")),
                "zoom {zoom}: {warning:?}"
            );
        }
    }

    #[test]
    fn print_params_carry_bands() {
        let opts = ChromePdfOptions {
            footer_template: Some("<b>F</b>".into()),
            ..ChromePdfOptions::default()
        };
        let p = print_to_pdf_params(&opts);
        assert_eq!(p["displayHeaderFooter"], true);
        assert_eq!(p["footerTemplate"], "<b>F</b>");
        assert_eq!(p["headerTemplate"], "<span></span>");
    }

    #[test]
    fn chrome_pdf_options_default_is_a4() {
        let opts = ChromePdfOptions::default();
        assert!((opts.page_width_inches - 8.27).abs() < 0.01);
        assert!((opts.page_height_inches - 11.69).abs() < 0.01);
    }

    #[test]
    fn find_chrome_returns_error_when_not_installed() {
        // When CHROME_PATH is set to a non-existent path, we get an error.
        std::env::set_var("CHROME_PATH", "/nonexistent/chrome-test-binary");
        let result = find_chrome();
        std::env::remove_var("CHROME_PATH");
        assert!(result.is_err());
    }

    /// A fake `Page.printToPDF` for a document with `count` pages.
    fn fake_print(
        count: u32,
        calls: &mut Vec<String>,
    ) -> impl FnMut(Value) -> Result<Vec<u8>, CdpError> + '_ {
        move |p| {
            let range = p["pageRanges"].as_str().unwrap().to_string();
            calls.push(range.clone());
            if range.parse::<u32>().unwrap() > count {
                return Err(CdpError::Command {
                    method: "Page.printToPDF".into(),
                    message: "Page range exceeds page count".into(),
                });
            }
            Ok(range.into_bytes())
        }
    }

    #[test]
    fn numbered_print_accepts_same_page_count() {
        let n = PageNumbering {
            first: 3,
            total: 9,
            pages: 2,
        };
        let mut calls = Vec::new();
        let pages = print_numbered(&json!({}), n, fake_print(2, &mut calls)).unwrap();
        assert_eq!(pages, vec![b"1".to_vec(), b"2".to_vec()]);
        assert_eq!(calls, ["1", "2", "3"]);
    }

    #[test]
    fn numbered_print_rejects_more_pages() {
        let n = PageNumbering {
            first: 1,
            total: 2,
            pages: 2,
        };
        let mut calls = Vec::new();
        let err = print_numbered(&json!({}), n, fake_print(3, &mut calls)).unwrap_err();
        assert!(err.to_string().contains("page count changed"), "{err}");
    }

    #[test]
    fn numbered_print_rejects_fewer_pages() {
        let n = PageNumbering {
            first: 1,
            total: 3,
            pages: 3,
        };
        let mut calls = Vec::new();
        let err = print_numbered(&json!({}), n, fake_print(2, &mut calls)).unwrap_err();
        assert!(err.to_string().contains("page count changed"), "{err}");
        assert_eq!(calls, ["1", "2", "3"]);
    }

    #[test]
    fn numbered_print_returns_other_probe_error() {
        let n = PageNumbering {
            first: 1,
            total: 1,
            pages: 1,
        };
        let print = |p: Value| match p["pageRanges"].as_str() {
            Some("1") => Ok(b"1".to_vec()),
            _ => Err(CdpError::Command {
                method: "Page.printToPDF".into(),
                message: "Printing failed".into(),
            }),
        };
        let err = print_numbered(&json!({}), n, print).unwrap_err();
        assert!(err.to_string().contains("Printing failed"), "{err}");
    }

    #[test]
    fn page_vars_are_filled() {
        let t = "<span class=\"pageNumber\"></span>/<span class=\"x totalPages\"></span> \
                 <b>p</b>";
        assert_eq!(
            fill_page_vars(t, 7, 12),
            "<span class=\"wk-pageNumber\">7</span>/<span class=\"x wk-totalPages\">12</span> <b>p</b>"
        );
        assert!(uses_page_vars(t));
        assert!(!uses_page_vars("<b>x</b>"));
    }

    #[test]
    fn page_var_with_nested_markup_keeps_tags_paired() {
        let t = "<span class=\"pageNumber\"><b>0</b> <span>x</span></span> of <i>n</i>";
        assert_eq!(
            fill_page_vars(t, 3, 9),
            "<span class=\"wk-pageNumber\">3</span> of <i>n</i>"
        );
    }

    #[test]
    fn other_attributes_with_class_text_are_not_page_vars() {
        let t = "<span data-class=\"pageNumber\">a</span><p id=\"totalPages\">pageNumber</p>";
        assert_eq!(fill_page_vars(t, 1, 2), t);
        assert!(!uses_page_vars(t));
    }

    #[test]
    fn void_page_var_element_keeps_following_content() {
        let t = "<img class=\"pageNumber\"><b>p</b>";
        assert_eq!(
            fill_page_vars(t, 1, 2),
            "<img class=\"wk-pageNumber\"><b>p</b>"
        );
    }

    fn navigated(id: &str, loader: &str) -> Value {
        json!({ "frame": { "id": id, "loaderId": loader } })
    }

    fn load(frame: &str, loader: &str) -> Value {
        json!({ "frameId": frame, "loaderId": loader, "name": "load" })
    }

    #[test]
    fn load_wait_follows_script_navigation() {
        let mut w = LoadWait::new("F", "L1");
        let nav = "Page.frameNavigated";
        let life = "Page.lifecycleEvent";
        // A child frame and other lifecycle events do not count.
        assert!(!w.wants(nav, &navigated("child", "C1")));
        assert!(!w.wants(
            life,
            &json!({ "frameId": "F", "loaderId": "L1", "name": "DOMContentLoaded" })
        ));
        // The script replaced the document before `load`.
        assert!(w.wants(nav, &navigated("F", "L2")));
        assert!(!w.done(nav, &navigated("F", "L2")));
        assert!(w.wants(life, &load("F", "L1")));
        assert!(!w.done(life, &load("F", "L1")));
        assert!(w.done(life, &load("F", "L2")));
    }

    #[test]
    fn load_wait_without_navigation() {
        let mut w = LoadWait::new("F", "L1");
        assert!(!w.done("Page.lifecycleEvent", &load("F", "blank")));
        assert!(w.done("Page.lifecycleEvent", &load("F", "L1")));
    }

    #[test]
    fn first_style_js_quotes_the_css() {
        let css = "p::before { content: \"a'b\\\n</style>\"; }";
        let js = first_style_js("wkhtmltopdf-user", css);
        let expected = Value::String(format!("@layer wkhtmltopdf-user {{\n{css}\n}}"));
        assert!(js.contains(&expected.to_string()), "{js}");
        assert!(js.contains("insertBefore(s, p.firstChild)"), "{js}");
    }

    #[test]
    fn options_run_javascript_by_default() {
        let o = ChromePdfOptions::default();
        assert!(o.enable_javascript);
        assert!(o.user_style_sheet.is_none());
        assert!(o.run_scripts.is_empty());
    }
}
