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

use compositor::BACK_BUFFER_WIDTH;

pub const BACK_BUFFER_HEIGHT: usize = 800;
pub const BACK_BUFFER_PIXELS: usize = BACK_BUFFER_WIDTH * BACK_BUFFER_HEIGHT;
pub const BACK_BUFFER_BYTES: usize = BACK_BUFFER_PIXELS * core::mem::size_of::<u32>();

/// One statically allocated 1280x800x32 back buffer (4,096,000 bytes of BSS).
/// It is deliberately not sized from a firmware-provided dimension and never
/// grows through the kernel heap.
static mut BACK_BUFFER: [u32; BACK_BUFFER_PIXELS] = [0; BACK_BUFFER_PIXELS];
static BACK_BUFFER_TAKEN: AtomicBool = AtomicBool::new(false);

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
