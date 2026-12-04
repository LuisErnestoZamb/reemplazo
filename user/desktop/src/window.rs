//! UAL-5 B4: leave one exactly patterned ring-3 window on screen.
//!
//! The desktop lane reads the real framebuffer afterwards. Keep the surface
//! mapped and the window live: destroying either would erase the evidence.

use userlib as sys;

const WIDTH: usize = 200;
const HEIGHT: usize = 150;
const PIXELS: usize = WIDTH * HEIGHT;
const YELLOW: u32 = 0xFFFF00;
const MAGENTA: u32 = 0xFF00FF;
const GREEN: u32 = 0x00FF00;
const WINDOW_X: i32 = 660;
const WINDOW_Y: i32 = 420;
const TITLE: &[u8] = b"ring3";

fn expect(ok: bool, what: &[u8]) {
    if ok {
        return;
    }
    sys::write_str("FATAL: desktop window: ");
    let _ = sys::write(2, what);
    sys::write_str("\n");
    sys::exit(1);
}

pub fn present() {
    let handle = sys::gfx_surface_create(WIDTH as u64, HEIGHT as u64);
    expect(handle > 0, b"surface create");
    let va = sys::gfx_surface_map(handle);
    expect(va > 0 && (va as u64).is_multiple_of(4096), b"surface map");
    {
        // SAFETY: the successful map returned this process's page-aligned,
        // writable 200x150x4 mapping. The u32 slice covers exactly its pixel
        // extent, and the mapping intentionally remains live with the window.
        let pixels = unsafe { core::slice::from_raw_parts_mut(va as *mut u32, PIXELS) };
        pixels.fill(YELLOW);
        pixels[0] = MAGENTA;
        pixels[PIXELS - 1] = GREEN;
    }
    let window = sys::gfx_window_create(handle, WINDOW_X, WINDOW_Y, TITLE);
    expect(window > 0, b"window create");
    expect(sys::gfx_window_present(window) == 0, b"window present");
    sys::write_str("DESKTOP_WINDOW_OK\n");
}
