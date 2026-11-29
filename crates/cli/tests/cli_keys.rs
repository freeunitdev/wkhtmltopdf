//! wkhtmltopdf command-line switches with the chrome backend (DevTools).

mod common;
use common::*;

#[test]
fn parallel_runs() {
    if !chrome_ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let d = dir.path().join(format!("run{i}"));
            std::fs::create_dir(&d).unwrap();
            std::thread::spawn(move || {
                let html = format!("<html><body><h1>run number {i}</h1></body></html>");
                let input = write_html(&d, "in.html", &html);
                let pdf = convert(&d, &[], &input);
                (i, pdf_text(&pdf))
            })
        })
        .collect();
    for h in handles {
        let (i, text) = h.join().expect("thread");
        assert!(text.contains(&format!("run number {i}")), "run {i}: {text}");
    }
    assert_eq!(chromium_processes(), 0, "Chromium processes are left");
}
