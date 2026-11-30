---
layout: default
---

**Do not use wkhtmltopdf with any untrusted HTML.** Sanitize all HTML and
JavaScript that comes from users. Read [SECURITY.md](https://github.com/freeunitdev/wkhtmltopdf/blob/master/SECURITY.md).

## Rust rewrite (Chromium engine)

The binaries are attached to the
[GitHub releases](https://github.com/freeunitdev/wkhtmltopdf/releases) of this repository.
Each release has these files:

| Platform | Files |
|---|---|
| Linux x86_64 | `wkhtmltopdf-linux-x86_64`, `wkhtmltoimage-linux-x86_64` |
| Linux aarch64 | `wkhtmltopdf-linux-aarch64`, `wkhtmltoimage-linux-aarch64` |
| macOS | `wkhtmltopdf-macos`, `wkhtmltoimage-macos` |
| Windows | `wkhtmltopdf-windows.exe`, `wkhtmltoimage-windows.exe` |

Each release also has `.deb` packages for amd64:

| Distribution | File |
|---|---|
| Debian 13 (trixie) | `wkhtmltopdf_VERSION_debian13_amd64.deb` |
| Ubuntu 24.04 | `wkhtmltopdf_VERSION_ubuntu24.04_amd64.deb` |
| Ubuntu 26.04 | `wkhtmltopdf_VERSION_ubuntu26.04_amd64.deb` |

The packages put the binaries in `/usr/bin` and recommend `chromium`.
To build the Debian 13 package on a local host, run this command from the
repository root. The package goes to `dist/`.

```bash
docker build -f packaging/deb/Dockerfile --output dist .
```

The `chrome` engine needs Chromium or Google Chrome on the host.
Set `CHROME_PATH` when the browser is not in `$PATH`.

To build from source, see the [README](https://github.com/freeunitdev/wkhtmltopdf#building).

## Legacy C++ version 0.12 (Qt WebKit engine)

The legacy version is in a separate repository:
[freeunitdev/wkhtmltopdf-legacy](https://github.com/freeunitdev/wkhtmltopdf-legacy).
It uses the patched Qt from [freeunitdev/qt](https://github.com/freeunitdev/qt).

Packages are built with
[freeunitdev/wkhtmltopdf-packaging](https://github.com/freeunitdev/wkhtmltopdf-packaging).
The upstream 0.12.6 packages are in the
[wkhtmltopdf/packaging releases](https://github.com/wkhtmltopdf/packaging/releases).
