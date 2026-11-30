# Security Policy

## Supported Versions

The following versions of `wkhtmltopdf` (Rust rewrite) are currently supported
with security updates:

| Version | Supported          |
| ------- | ------------------ |
| 0.14    | :white_check_mark: |
| master  | :white_check_mark: |

## Reporting a Vulnerability

If you discover a security vulnerability, **please do not open a public GitHub
issue**.  Instead, report it privately so that we can address it before public
disclosure.

**To report a vulnerability:**

1. Navigate to the repository's
   [Security Advisories](https://github.com/freeunitdev/wkhtmltopdf/security/advisories)
   page and select **"Report a vulnerability"**, **or**
2. Email the maintainer directly (see `AUTHORS` for contact information).

Please include as much of the following as possible:

- A description of the vulnerability and its potential impact.
- Steps to reproduce or a proof-of-concept.
- Affected versions / components.
- Any suggested mitigations or fixes.

We aim to acknowledge reports within **72 hours** and to release a fix or
advisory within **14 days** for confirmed vulnerabilities.

---

## Security Considerations

### Rendering untrusted HTML

`wkhtmltopdf` renders arbitrary HTML by launching a headless Chromium
subprocess.  When rendering HTML that you do not fully control, keep the
following in mind:

- **Sandbox isolation** – The headless Chromium subprocess is launched with the
  OS sandbox enabled by default (`HeadlessRenderer::sandbox = true`).  This
  confines the renderer process to a restricted set of kernel syscalls and
  filesystem views.  Do not disable the sandbox unless your environment
  explicitly prevents it (e.g. some container runtimes running as root), and
  only after understanding the security implications.

- **Mandatory Access Control** – For additional defence-in-depth, deploy an
  AppArmor or SELinux profile around the `wkhtmltopdf` binary.  See
  [`docs/apparmor.md`](docs/apparmor.md) for an AppArmor example profile.

- **JavaScript** – JavaScript is enabled by default because many pages require
  it to render correctly.  When rendering untrusted HTML, consider setting
  `enable_javascript = false` on `HeadlessRenderer` (or passing
  `-n` / `--disable-javascript` on the CLI).  The `chrome` engine applies
  this switch.

### File-path handling

All local file paths passed to the converter (page sources, header/footer HTML
sources, and the outline dump target) are validated against **path traversal
attacks** before use.  Paths containing `..` (parent-directory) components are
rejected with an error.

When constructing file paths from user-supplied data, ensure the input is
properly sanitised before passing it to the library.

### Network inputs

Only `http://` and `https://` URL schemes are accepted for remote page
sources.  URLs with other schemes (e.g. `ftp://`, `javascript:`) are rejected
before the renderer is invoked.

TLS certificate verification is enabled by default.  It can be disabled via
`LoadPage::ssl_verify_peer` / `ssl_verify_host`, but this is strongly
discouraged in production environments.

### Proxy configuration

Proxy settings are passed through to the underlying HTTP client (`ureq`).
Ensure proxy URLs come from trusted configuration and not from user-supplied
request data.

### Dependency supply chain

The CI runs `cargo audit` on pushes and pull requests to `master`. This tool finds
Rust dependencies with known vulnerabilities in the RustSec database. A
vulnerability fails the job. Warnings for unmaintained or unsound crates do
not fail it.

The `.githooks/pre-push` hook runs the same check before each `git push`.
If `cargo-audit` is not installed, the hook runs it in docker
(`rust:1-slim-trixie`).

Enable the hook once per clone:

```sh
git config core.hooksPath .githooks
```

Run the check by hand:

```sh
.githooks/pre-push
```

To skip the check for one push, use `git push --no-verify`.

When `cargo audit` finds a vulnerability, update the crate in `Cargo.lock`
(`cargo update -p <crate>`). If a direct dependency pins the old version,
upgrade that dependency in its `Cargo.toml`.
