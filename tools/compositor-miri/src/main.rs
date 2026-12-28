//! # Compositor singleton Miri model
//!
//! This standalone host crate models only `kernel/src/gfx/mod.rs`'s singleton and
//! scoped accessor. It is intentionally **not** a workspace member: the production
//! kernel is never built or tested for the host.
//!
//! The proof has two halves:
//!
//! 1. `compile-fail/old_two_safe_calls.rs` attempts to return two mutable
//!    compositor references from two safe calls. `rustc` must reject it because
//!    the closure borrow cannot escape.
//! 2. `src/main.rs` runs under Miri. It covers sequential pixel mutation/readback,
//!    `None` versus `Some(Err(_))`, and a re-entrant nested acquisition. The nested
//!    call must panic before aliasing, unwind its guard, and leave later access
//!    usable.
//!
//! ## Reproduce
//!
//! The pinned toolchain is the same nightly used by the `std` port. If necessary,
//! install its Miri component first:
//!
//! ```sh
//! rustup toolchain install nightly-2026-11-20 --component miri
//! ```
//!
//! From the repository root, run both assertions with:
//!
//! ```sh
//! tools/run-compositor-miri.sh
//! ```
//!
//! The runner requires a **nonzero** compile-fail exit with the closure-lifetime
//! diagnostic, then requires Miri exit **0** and the `COMPOSITOR_MIRI_OK` marker.
//! It writes compiler output under `target/compositor-miri/` and never starts a
//! container or VM.
//!
//! The equivalent individual commands are:
//!
//! ```sh
//! mkdir -p target/compositor-miri/compile-fail
//! rustc +nightly-2026-11-20 --edition=2024 \
//!   --crate-name old_two_safe_calls \
//!   tools/compositor-miri/compile-fail/old_two_safe_calls.rs \
//!   --out-dir target/compositor-miri/compile-fail
//! # Expected: exit 1, "lifetime may not live long enough".
//!
//! CARGO_TARGET_DIR=target/compositor-miri \
//!   cargo +nightly-2026-11-20 miri run \
//!   --manifest-path tools/compositor-miri/Cargo.toml
//! # Expected: exit 0, COMPOSITOR_MIRI_OK.
//! ```
//!
//! Set `MIRI_TOOLCHAIN` to override the toolchain name when reproducing on another
//! host; no target CPU features or host-feature detection are used.
use compositor_miri_model::{install_compositor, with_compositor};

fn main() {
    // The outer Option identifies a missing singleton independently of any
    // value (including a refusal) returned by an actually invoked closure.
    assert_eq!(with_compositor(|_| 0_u8), None);
    install_compositor();
    let refused = with_compositor(|_| -> Result<(), &'static str> { Err("refused") });
    assert_eq!(refused, Some(Err("refused")));

    // Sequential scoped accesses, including pixel mutation and readback, are
    // the shape that must remain Miri-clean.
    with_compositor(|compositor| {
        compositor.pixels[0] = 0x00C0_FFEE;
    })
    .expect("compositor installed");
    assert_eq!(
        with_compositor(|compositor| compositor.pixels[0]),
        Some(0x00C0_FFEE)
    );

    // A nested acquisition cannot be rejected by lexical lifetimes because the
    // singleton is independent of the outer reference. The dynamic guard must
    // panic before aliasing it, then unwind cleanly and permit later access.
    let panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let nested = std::panic::catch_unwind(|| {
        with_compositor(|outer| {
            outer.pixels[1] = 7;
            let _ = with_compositor(|inner| {
                inner.pixels[1] = 9;
            });
        });
    });
    std::panic::set_hook(panic_hook);
    assert!(nested.is_err(), "nested acquisition was not refused");
    assert_eq!(
        with_compositor(|compositor| compositor.pixels[1]),
        Some(7),
        "the outer borrow did not survive the refused nested call"
    );

    println!("COMPOSITOR_MIRI_OK");
}
