//! Kernel-owned bare-metal graphics stack: surface → font → compositor → WM.
//! Only the list of the windows is on the heap; there is no standard library and
//! no second framebuffer/VBE driver.

pub mod compositor;
pub mod font;
pub mod input;
pub mod psf;
pub mod surface;
pub mod wm;

use core::sync::atomic::{AtomicBool, Ordering};

pub use surface::Surface;

use compositor::{BACK_BUFFER_WIDTH, Compositor, CompositorError};

pub const BACK_BUFFER_HEIGHT: usize = 800;
pub const BACK_BUFFER_PIXELS: usize = BACK_BUFFER_WIDTH * BACK_BUFFER_HEIGHT;
pub const BACK_BUFFER_BYTES: usize = BACK_BUFFER_PIXELS * core::mem::size_of::<u32>();

/// One statically allocated 1280x800x32 back buffer (4,096,000 bytes of BSS).
/// It is deliberately not sized from a firmware-provided dimension and never
/// grows through the kernel heap.
static mut BACK_BUFFER: [u32; BACK_BUFFER_PIXELS] = [0; BACK_BUFFER_PIXELS];
static BACK_BUFFER_TAKEN: AtomicBool = AtomicBool::new(false);
static COMPOSITOR_BORROWED: AtomicBool = AtomicBool::new(false);
static mut COMPOSITOR: Option<Compositor> = None;

/// Owns the singleton's dynamic borrow until the scoped closure returns.
/// The guard is what rejects re-entrant acquisition before it can alias the
/// outer closure's `&mut Compositor`.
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

fn supported(info: &crate::fb::FramebufferInfo) -> bool {
    (800..=BACK_BUFFER_WIDTH).contains(&info.width)
        && (600..=BACK_BUFFER_HEIGHT).contains(&info.height)
}

/// Can this screen show the graphical desktop?
pub fn available() -> bool {
    crate::fb::framebuffer().is_some_and(|screen| supported(&screen.info()))
}

/// Install the kernel's one compositor and take its one-shot back buffer.
///
/// The WM calls this before its event loop; B2's ring-3 modes call it before
/// the first user process. A second call cannot replace a live compositor:
/// `take_surface` returns `None` and the caller receives a loud error.
pub fn install_compositor() -> Result<(), CompositorError> {
    let _borrow = CompositorBorrow::acquire();
    let framebuffer = crate::fb::framebuffer().ok_or(CompositorError::NoFramebuffer)?;
    let info = framebuffer.info();
    if !supported(&info) {
        return Err(CompositorError::UnsupportedGeometry);
    }
    let surface =
        take_surface(info.width, info.height).ok_or(CompositorError::BackBufferUnavailable)?;
    let compositor = Compositor::new(framebuffer, surface)?;
    let slot = core::ptr::addr_of_mut!(COMPOSITOR);
    // SAFETY: `_borrow` excludes every scoped accessor for the whole install,
    // and the successful one-shot back-buffer acquisition proves no other
    // installed compositor exists. The explicit assertion pins the write's
    // no-old-value premise: `ptr::write` does not drop a previous value. The
    // raw pointer is valid for the static's lifetime.
    unsafe {
        assert!(
            (*slot).is_none(),
            "compositor installed over an existing value"
        );
        core::ptr::write(slot, Some(compositor));
    }
    Ok(())
}

/// Run `f` with exclusive access to the installed compositor.
///
/// The borrow cannot escape the closure, so safe code cannot retain two
/// `&mut Compositor` references from separate calls. Re-entrant acquisition
/// panics before creating a second reference, and the guard releases even if
/// the closure unwinds. `None` means no compositor is installed; when `f`
/// returns a `Result`, the outer `Option` keeps that outcome distinct from a
/// refusal returned by the closure itself.
///
/// The WM event loop and B2's IF=0 syscall path are mutually exclusive. The
/// dynamic borrow guard additionally makes accidental re-entry fail closed.
pub fn with_compositor<R>(f: impl FnOnce(&mut Compositor) -> R) -> Option<R> {
    let _borrow = CompositorBorrow::acquire();
    // SAFETY: `_borrow` is the sole dynamic borrow until this function returns,
    // so no other call can create an alias. The raw pointer comes from the
    // static allocation and is valid for reads and writes. `f` receives only a
    // closure-scoped reborrow; its return type cannot carry that borrow out.
    unsafe { &mut *core::ptr::addr_of_mut!(COMPOSITOR) }
        .as_mut()
        .map(f)
}

/// Is somebody in the middle of using the compositor? Only the timer tick can
/// find it so.
pub fn compositor_in_use() -> bool {
    COMPOSITOR_BORROWED.load(Ordering::Acquire)
}

/// Take the unique back buffer for one compositor lifetime. The atomic makes
/// accidental second ownership fail closed instead of creating `&mut` aliases.
fn take_surface(width: usize, height: usize) -> Option<Surface<'static>> {
    if width == 0 || height == 0 || width > BACK_BUFFER_WIDTH || height > BACK_BUFFER_HEIGHT {
        return None;
    }
    BACK_BUFFER_TAKEN
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()?;
    let required = (height - 1)
        .checked_mul(BACK_BUFFER_WIDTH)?
        .checked_add(width)?;
    // SAFETY: the successful compare_exchange above grants unique ownership
    // until kernel shutdown. The WM is single-core and no IRQ touches this BSS;
    // the slice length is checked and remains inside the one static allocation.
    let pixels = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(BACK_BUFFER).cast::<u32>(),
            required,
        )
    };
    Surface::new(pixels, width, height, BACK_BUFFER_WIDTH).ok()
}
