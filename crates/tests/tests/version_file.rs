//! The `VERSION` file is the source of the release version.
//!
//! Cargo cannot read the version from a file, so `[workspace.package]` in the
//! root `Cargo.toml` repeats it.  This test fails when the two values differ.
//! The release workflow reads `VERSION` and checks the tag against it.

#[test]
fn version_file_matches_cargo_version() {
    let file = include_str!("../../../VERSION").trim();
    assert_eq!(
        file,
        env!("CARGO_PKG_VERSION"),
        "VERSION and [workspace.package] version in Cargo.toml differ"
    );
}
