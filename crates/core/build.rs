fn main() {
    // Declare has_webkit as a valid cfg for downstream check-cfg.
    println!("cargo::rustc-check-cfg=cfg(has_webkit)");
    // When the `qt-webkit` feature is enabled, invoke cxx-qt-build to compile
    // the Qt C++ bridge.  Qt 5.6+ or Qt 6 with the WebEngineWidgets module
    // (plus cmake) must be installed on the build host for this to succeed.
    #[cfg(feature = "qt-webkit")]
    {
        let builder = cxx_qt_build::CxxQtBuilder::new()
            // Rust bridge module (#[cxx_qt::bridge]) that declares render_url().
            .file("src/qt_webkit.rs")
            // C++ source that implements render_url() via QWebEngineView;
            // cpp_file() compiles it with the Qt include paths.
            .cpp_file("src/webkit_renderer.cpp");
        // SAFETY: only an include path is added; cxx-qt's own compiler
        // settings are left untouched (cxx-qt-build 0.8 marks this unsafe).
        let builder = unsafe {
            builder.cc_builder(|cc| {
                // Lets the compiler find "wkhtmltopdf/webkit_renderer.h".
                cc.include("include");
            })
        };
        builder
            // Qt modules used by webkit_renderer.cpp; each one adds its
            // include path and link flags (Core is always added).
            .qt_module("Gui")
            .qt_module("Widgets")
            .qt_module("WebEngineCore")
            .qt_module("WebEngineWidgets")
            .build();
    }

    // ── Native WebKit rendering backend ──────────────────────────────────
    //
    // macOS:  Always available (WebKit.framework is part of the OS SDK).
    // Linux:  Available when pkg-config finds webkit2gtk-4.1 (or 4.0).
    //
    // Sets the `has_webkit` cfg flag so Rust code can conditionally include
    // the webkit module.

    #[cfg(target_os = "macos")]
    {
        cc::Build::new()
            .file("src/webkit_render_macos.m")
            .include("include")
            .flag("-fobjc-arc")
            // Silence deprecation warnings from older Cocoa APIs.
            .flag("-Wno-deprecated-declarations")
            .compile("webkit_render");

        println!("cargo:rustc-link-lib=framework=WebKit");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-cfg=has_webkit");
    }

    #[cfg(target_os = "linux")]
    {
        // Try webkit2gtk-4.1 first (GNOME 42+), then fall back to 4.0.
        let webkit = pkg_config::Config::new()
            .probe("webkit2gtk-4.1")
            .or_else(|_| pkg_config::Config::new().probe("webkit2gtk-4.0"));

        let gtk = pkg_config::Config::new().probe("gtk+-3.0");

        if let (Ok(wk), Ok(gt)) = (webkit, gtk) {
            let mut build = cc::Build::new();
            build.file("src/webkit_render_linux.c");
            build.include("include");

            for path in wk.include_paths.iter().chain(gt.include_paths.iter()) {
                build.include(path);
            }

            build.compile("webkit_render");

            println!("cargo:rustc-cfg=has_webkit");
        } else {
            // WebKitGTK not found — the `has_webkit` cfg will not be set and
            // the Rust code will fall back to BackendUnavailable.
            println!(
                "cargo:warning=webkit2gtk not found; WebKit backend disabled. \
                 Install webkit2gtk-4.1-dev (or webkit2gtk-4.0-dev) and \
                 libgtk-3-dev to enable it."
            );
        }
    }
}
