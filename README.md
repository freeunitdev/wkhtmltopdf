wkhtmltopdf and wkhtmltoimage
-----------------------------

wkhtmltopdf and wkhtmltoimage are command line tools to render HTML into PDF
and various image formats using the QT Webkit rendering engine. These run
entirely "headless" and do not require a display or display service.

This is the freeunitdev fork of the legacy C++ wkhtmltopdf 0.12.
It uses the patched Qt from https://github.com/freeunitdev/qt (branch `wk_4.8.7`).
The patched Qt builds with gcc 14 (Debian 13). It also repeats `<thead>`
on page breaks without overlap.

The Rust rewrite with the Chromium engine is in
https://github.com/freeunitdev/wkhtmltopdf.

See https://wkhtmltopdf.org for the documentation of version 0.12.

## Building
wkhtmltopdf has its own dedicated repository for building and packaging.

See https://github.com/freeunitdev/wkhtmltopdf-packaging
