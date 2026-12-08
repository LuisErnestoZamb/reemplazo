//! The `mmpolicy` package surface the kernel links must be `no_std`-clear.
//!
//! D4's `stdpal-caps` printer is a host-only seam. If it stops requiring the
//! `host-caps` feature it is built by default, and
//! `cargo build -p mmpolicy --target x86_64-unknown-none` — the kernel's own
//! dependency built for the kernel's own target — fails with `E0463: can't
//! find crate for std` (D4 review F3-N1). This pins the manifest gate so that
//! regression cannot land silently; the feature stays off in every
//! kernel-facing build, and the harness opts in explicitly.

#[test]
fn the_caps_printer_stays_behind_the_host_caps_feature() {
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("mmpolicy/Cargo.toml is readable");
    assert!(
        manifest.contains("host-caps = []"),
        "the host-caps feature is not declared"
    );
    let bin = manifest
        .split("[[bin]]")
        .find(|table| table.contains("name = \"stdpal-caps\""))
        .expect("the stdpal-caps bin table exists");
    assert!(
        bin.contains("required-features = [\"host-caps\"]"),
        "stdpal-caps must require the host-caps feature"
    );
}
