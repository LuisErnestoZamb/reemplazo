//! Compile-fail counterpart of the old two-safe-call aliasing shape.
//!
//! Both closures try to return their mutable borrow, which is what the removed
//! `compositor_mut() -> Option<&'static mut Compositor>` API allowed directly.
//! The scoped API must reject this program before either reference can be used.

#[path = "../src/lib.rs"]
mod compositor_miri_model;

use compositor_miri_model::{install_compositor, with_compositor};

fn main() {
    install_compositor();
    let first = with_compositor(|compositor| compositor).expect("compositor installed");
    let second = with_compositor(|compositor| compositor).expect("compositor installed");
    first.pixels[0] = 1;
    second.pixels[1] = 2;
}
