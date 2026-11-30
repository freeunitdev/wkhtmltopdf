//! Speed of the 0.12 switches `--user-style-sheet`, `--run-script`, `-n`
//! and `-g` with the chrome backend, compared with the legacy wkhtmltopdf.
//!
//! The benchmark is ignored. Run it in release mode with one test thread:
//!
//! ```text
//! WKHTMLTOPDF_BINARY=/usr/local/bin/wkhtmltopdf BENCH_ITERATIONS=7 \
//! BENCH_OUTPUT_DIR=/tmp/perf cargo test --release -p wkhtmltopdf-cli \
//!     --test perf_switches -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Without `WKHTMLTOPDF_BINARY`, only the chrome backend is measured. With
//! `BENCH_OUTPUT_DIR`, the PDF of each case stays in this directory.
//!
//! Each round runs every case with every engine once, so a load of the host
//! has an effect on all cases. The first round is a warm-up and is not
//! measured. The table shows the median time of the other rounds. After the
//! rounds, the test reads the text of each PDF and checks that the switches
//! had an effect.

mod common;
use common::*;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// A paragraph that the user style sheet hides.
const HIDDEN: &str = "HIDDENTEXT";
/// A paragraph that a script of the page writes.
const JSTEXT: &str = "JSTEXT";
/// A paragraph that `--run-script` adds.
const RUNSCRIPT: &str = "RUNSCRIPT";

const USER_CSS: &str = "#h { display: none; } td { color: #c00000; }";
const RUN_SCRIPT: &str = "document.body.insertAdjacentHTML('beforeend', '<p>RUNSCRIPT</p>')";

/// A colored page with the three markers and a table of `rows` rows.
fn document(rows: usize) -> String {
    let rows: String = (1..=rows)
        .map(|i| format!("<tr><td>строка {i}</td><td>значение {i}</td></tr>"))
        .collect();
    format!(
        "<html><head><meta charset=\"utf-8\">\
         <style>th {{ background: #3060c0; color: #fff; }} td {{ color: #208020; }}</style>\
         </head><body><p id=\"h\">{HIDDEN}</p>\
         <script>document.write('<p>{JSTEXT}</p>');</script>\
         <table border=\"1\"><thead><tr><th>Номер</th><th>Значение</th></tr></thead>\
         <tbody>{rows}</tbody></table></body></html>"
    )
}

/// One set of switches and the markers that its PDF must contain.
struct Case {
    name: &'static str,
    args: Vec<String>,
    hidden: bool,
    jstext: bool,
    runscript: bool,
}

fn cases(css: &str) -> Vec<Case> {
    let case = |name, args: &[&str], hidden, jstext, runscript| Case {
        name,
        args: args.iter().map(|a| a.to_string()).collect(),
        hidden,
        jstext,
        runscript,
    };
    vec![
        case("no switches", &[], true, true, false),
        case(
            "--user-style-sheet",
            &["--user-style-sheet", css],
            false,
            true,
            false,
        ),
        case(
            "--run-script",
            &["--run-script", RUN_SCRIPT],
            true,
            true,
            true,
        ),
        case("-n", &["-n"], true, false, false),
        case("-g", &["-g"], true, true, false),
        // With -n, 0.12 does not run --run-script.
        case(
            "all four",
            &[
                "--user-style-sheet",
                css,
                "--run-script",
                RUN_SCRIPT,
                "-n",
                "-g",
            ],
            false,
            false,
            false,
        ),
    ]
}

fn iterations() -> usize {
    std::env::var("BENCH_ITERATIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5)
}

fn legacy_binary() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("WKHTMLTOPDF_BINARY")?);
    p.is_file().then_some(p)
}

/// Median of the durations. For an even count, the mean of the two middle values.
fn median(times: &mut [Duration]) -> Duration {
    assert!(!times.is_empty(), "no measurements");
    times.sort();
    let mid = times.len() / 2;
    if times.len() % 2 == 1 {
        times[mid]
    } else {
        (times[mid - 1] + times[mid]) / 2
    }
}

/// Makes the command of an engine for the arguments.
type Cmd<'a> = &'a dyn Fn(&[String]) -> Command;

/// The PDF of one engine and one case, and its times.
struct Run<'a> {
    engine: &'static str,
    case: &'a Case,
    args: Vec<String>,
    out: PathBuf,
    times: Vec<Duration>,
}

impl Run<'_> {
    /// Convert once. Return the time.
    fn once(&self, cmd: Cmd) -> Duration {
        let start = Instant::now();
        let o = cmd(&self.args).output().expect("run the converter");
        let elapsed = start.elapsed();
        assert!(
            o.status.success(),
            "{} {:?} failed: {}",
            self.engine,
            self.args,
            String::from_utf8_lossy(&o.stderr)
        );
        elapsed
    }

    /// Check the markers of the case in the PDF.
    fn check(&self) {
        let text = pdf_text(&self.out);
        let (engine, name) = (self.engine, self.case.name);
        let has = |m: &str| text.contains(m);
        assert_eq!(has(HIDDEN), self.case.hidden, "{engine} {name}: {HIDDEN}");
        assert_eq!(has(JSTEXT), self.case.jstext, "{engine} {name}: {JSTEXT}");
        assert_eq!(
            has(RUNSCRIPT),
            self.case.runscript,
            "{engine} {name}: {RUNSCRIPT}"
        );
    }

    fn median(&self) -> Duration {
        median(&mut self.times.clone())
    }

    /// Median time, number of pages and size of the PDF.
    fn cell(&self) -> String {
        let pages = load(&self.out).get_pages().len();
        let bytes = std::fs::metadata(&self.out).unwrap().len();
        format!(
            "{:.0} ms, {pages} pp., {} KB",
            ms(self.median()),
            bytes.div_ceil(1024)
        )
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// A file name part for the switches of a case.
fn slug(name: &str) -> String {
    name.trim_start_matches('-').replace(' ', "-")
}

#[test]
#[ignore = "benchmark: run with --ignored --release"]
fn perf_legacy_switches() {
    if !chrome_ready() {
        return;
    }
    let n = iterations();
    let legacy = legacy_binary();
    let tmp = tempfile::tempdir().unwrap();
    let dir = match std::env::var_os("BENCH_OUTPUT_DIR") {
        Some(d) => PathBuf::from(d),
        None => tmp.path().to_path_buf(),
    };
    std::fs::create_dir_all(&dir).unwrap();
    let css = dir.join("user.css");
    std::fs::write(&css, USER_CSS).unwrap();
    let cases = cases(css.to_str().unwrap());

    let chrome = |args: &[String]| {
        let mut c = Command::new(bin());
        c.env(MARK, mark_value())
            .arg("--backend")
            .arg("chrome")
            .args(args);
        c
    };
    let legacy_cmd = |args: &[String]| {
        let mut c = Command::new(legacy.as_deref().unwrap());
        c.args(args);
        c
    };
    let mut engines: Vec<(&'static str, Cmd)> = vec![("chrome", &chrome)];
    if legacy.is_some() {
        engines.push(("legacy", &legacy_cmd));
    }

    println!("\nrounds: {n} (+1 warm-up), median");
    match &legacy {
        Some(p) => println!("legacy: {}", p.display()),
        None => println!("legacy: WKHTMLTOPDF_BINARY is not set, skipped"),
    }
    println!("\n| Document | Switches | legacy | chrome | chrome / legacy | chrome: switch cost |");
    println!("|---|---|---|---|---|---|");

    for rows in [20, 5000] {
        let input = write_html(&dir, &format!("rows-{rows}.html"), &document(rows));
        let mut runs: Vec<(usize, Run)> = Vec::new();
        for case in &cases {
            for (e, (engine, _)) in engines.iter().enumerate() {
                let out = dir.join(format!("rows-{rows}-{engine}-{}.pdf", slug(case.name)));
                let mut args = vec!["-q".to_string()];
                args.extend(case.args.iter().cloned());
                args.push(input.to_str().unwrap().to_string());
                args.push(out.to_str().unwrap().to_string());
                let times = Vec::with_capacity(n);
                runs.push((
                    e,
                    Run {
                        engine,
                        case,
                        args,
                        out,
                        times,
                    },
                ));
            }
        }
        for round in 0..=n {
            for (e, run) in &mut runs {
                let t = run.once(engines[*e].1);
                if round > 0 {
                    run.times.push(t);
                }
            }
        }

        let find = |engine: &str, case: &Case| {
            runs.iter()
                .map(|(_, r)| r)
                .find(|r| r.engine == engine && std::ptr::eq(r.case, case))
        };
        let base = find("chrome", &cases[0]).unwrap().median();
        for case in &cases {
            let c = find("chrome", case).unwrap();
            c.check();
            let cost = ms(c.median()) - ms(base);
            let (old, ratio) = match find("legacy", case) {
                Some(l) => {
                    l.check();
                    let r = c.median().as_secs_f64() / l.median().as_secs_f64();
                    (l.cell(), format!("{r:.2}"))
                }
                None => ("n/a".into(), "n/a".into()),
            };
            println!(
                "| {rows} rows | `{}` | {old} | {} | {ratio} | {cost:+.0} ms |",
                case.name,
                c.cell()
            );
        }
    }
}

#[test]
fn median_of_odd_and_even_counts() {
    let d = Duration::from_millis;
    assert_eq!(median(&mut [d(30), d(10), d(20)]), d(20));
    assert_eq!(median(&mut [d(40), d(10), d(30), d(20)]), d(25));
}

#[test]
fn cases_cover_each_switch() {
    let cases = cases("user.css");
    let all: Vec<&str> = cases
        .iter()
        .flat_map(|c| c.args.iter())
        .map(String::as_str)
        .collect();
    for switch in ["--user-style-sheet", "--run-script", "-n", "-g"] {
        assert!(all.contains(&switch), "no case for {switch}");
    }
}
