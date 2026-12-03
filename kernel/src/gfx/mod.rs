//! Kernel-owned bare-metal graphics stack: surface → font → compositor → WM.
//! No allocator, standard library or second framebuffer/VBE driver is used.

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
static mut COMPOSITOR: Option<Compositor> = None;

/// Install the kernel's one compositor and take its one-shot back buffer.
///
/// The WM calls this before its event loop; B2's ring-3 modes call it before
/// the first user process. A second call cannot replace a live compositor:
/// `take_surface` returns `None` and the caller receives a loud error.
pub fn install_compositor() -> Result<(), CompositorError> {
    let framebuffer = crate::fb::framebuffer().ok_or(CompositorError::NoFramebuffer)?;
    let info = framebuffer.info();
    if info.width < 800
        || info.height < 600
        || info.width > BACK_BUFFER_WIDTH
        || info.height > BACK_BUFFER_HEIGHT
    {
        return Err(CompositorError::UnsupportedGeometry);
    }
    let surface =
        take_surface(info.width, info.height).ok_or(CompositorError::BackBufferUnavailable)?;
    let compositor = Compositor::new(framebuffer, surface)?;
    // SAFETY: the successful one-shot back-buffer acquisition proves no other
    // installed compositor exists. Installation happens before the mode's event
    // loop or first user process, so no `compositor_mut` reference can be live.
    unsafe { core::ptr::write(core::ptr::addr_of_mut!(COMPOSITOR), Some(compositor)) };
    Ok(())
}

/// Borrow the installed compositor for the current synchronous mode.
///
/// Aliasing discipline: this is touched only from (a) the `wm` event loop,
/// where no user process exists and therefore no syscall can run concurrently,
/// and (b) B2's syscall path, whose `int 0x80` interrupt gate runs with IF=0.
/// Callers must not invoke this accessor re-entrantly while holding its result.
pub fn compositor_mut() -> Option<&'static mut Compositor> {
    // SAFETY: the two call contexts above are mutually exclusive and B2 keeps
    // interrupts disabled throughout its synchronous borrow. The raw-pointer
    // form avoids a reference to the `static mut` itself; no second mutable
    // borrow is created until the previous caller has returned.
    unsafe { (*core::ptr::addr_of_mut!(COMPOSITOR)).as_mut() }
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
