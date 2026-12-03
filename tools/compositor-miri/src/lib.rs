//! Minimal host model of the kernel's compositor singleton.
//!
//! Only the soundness-relevant pieces are represented: a `static mut Option`,
//! scoped mutable access, and the guard that rejects re-entrant acquisition.

use core::sync::atomic::{AtomicBool, Ordering};

static COMPOSITOR_BORROWED: AtomicBool = AtomicBool::new(false);
static mut COMPOSITOR: Option<Compositor> = None;

pub struct Compositor {
    pub pixels: [u32; 4],
}

struct CompositorBorrow;

impl CompositorBorrow {
    fn acquire() -> Self {
        assert!(
            !COMPOSITOR_BORROWED.swap(true, Ordering::AcqRel),
            "compositor borrowed re-entrantly"
        );
        Self
    }
}

impl Drop for CompositorBorrow {
    fn drop(&mut self) {
        COMPOSITOR_BORROWED.store(false, Ordering::Release);
    }
}

/// Install the model's one compositor. The assertion mirrors the production
/// `ptr::write` precondition rather than relying on a separate one-shot flag.
pub fn install_compositor() {
    let _borrow = CompositorBorrow::acquire();
    let slot = core::ptr::addr_of_mut!(COMPOSITOR);
    // SAFETY: `_borrow` excludes every scoped access during installation, and
    // this host model calls installation exactly once. The raw pointer is valid
    // for the static's full lifetime; the assertion ensures `ptr::write` cannot
    // discard an initialized value.
    unsafe {
        assert!(
            (*slot).is_none(),
            "compositor installed over an existing value"
        );
        core::ptr::write(slot, Some(Compositor { pixels: [0; 4] }));
    }
}

/// Model of `gfx::with_compositor`. The generic return type cannot capture the
/// closure argument's lifetime, and the guard rejects nested dynamic borrows.
pub fn with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R> {
    let _borrow = CompositorBorrow::acquire();
    // SAFETY: `_borrow` excludes every other acquisition until this function
    // returns. The pointer denotes the static allocation, and the closure gets
    // only a reborrow whose lifetime cannot escape through the generic `R`.
    unsafe { &mut *core::ptr::addr_of_mut!(COMPOSITOR) }
        .as_mut()
        .map(f)
}
