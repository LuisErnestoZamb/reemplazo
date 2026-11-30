//! Framebuffer driver (M1 of the desktop plan): pixels for the text
//! console on a VBE graphics mode.
//!
//! `entry.S` asks GRUB for a 1024x768x32 framebuffer (optional tag —
//! firmware without it boots text mode, which still works). When the
//! MB2 framebuffer tag reports direct RGB we bind here: the classic
//! cell buffer at `0xb8000` stays the source of truth (every smoke
//! reads it back byte-for-byte), and this module **mirrors** each
//! cell as an 8x8 glyph into the framebuffer after every change.
//!
//! Scope: direct RGB, 32 bpp only. Indexed or 16/24 bpp modes fall
//! back to the text path with a note, never to invented memory.
//! The font is `font8x8` (MIT, `no_std`), scaled 1x or 2x depending
//! on the mode: 1024x768 → 1x (640x400 pixels of text), 1280x800 →
//! 2x (1280x800 exactly — the MacBook's panel).

use multiboot2::{FramebufferTag, FramebufferType};

/// The 16-colour EGA palette (attribute low nibble = fg, high = bg).
const PALETTE: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA, 0x555555,
    0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

struct Fb {
    base: *mut u8,
    pitch: usize,
    width: usize,
    height: usize,
    /// Integer glyph scale (1 or 2): `min(width/640, height/400)`,
    /// capped at 2 so 1280x800 is exactly 80x25 of 16x16 cells.
    scale: usize,
}

static mut FB: Option<Fb> = None;

/// Whether cells are mirrored to pixels. Off during automated boot
/// proofs (thousands of lines nobody watches): the mirror exists for
/// interactive use — enabled by the shell, the userland demos and the
/// ssh showcase. Everything still lands in the RAM text buffer the
/// smokes read back, so this gate never affects their assertions.
static MIRROR: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Turn the mirror on (interactive entry points) and paint the current
/// console once, so what was printed before the handoff is visible.
pub fn enable_mirror() {
    MIRROR.store(true, core::sync::atomic::Ordering::Relaxed);
    // Paint what was printed before the handoff on the next flush.
    NEED_REPAINT.store(true, core::sync::atomic::Ordering::Relaxed);
}

fn mirroring() -> bool {
    MIRROR.load(core::sync::atomic::Ordering::Relaxed)
}

/// True when a graphics framebuffer is live (used by the marker and
/// by `vga`'s mirror hooks, which stay no-ops otherwise).
pub fn active() -> bool {
    // SAFETY: `FB` is written once by `init` during early boot
    // (single core, interrupts off); readers run afterwards.
    unsafe { core::ptr::addr_of!(FB).read().is_some() }
}

fn fb() -> Option<&'static Fb> {
    // SAFETY: see `active`; `as_ref` borrows the static's place, not a
    // copy, so the reference lives as long as the kernel.
    unsafe { (*core::ptr::addr_of!(FB)).as_ref() }
}

/// Bind a direct-RGB framebuffer: validate geometry, clear to black,
/// and prove one pixel round-trips (a dead MMIO window must not
/// silently claim success). On any refusal `FB` stays `None` and the
/// text path continues — fail-closed, never a hang.
pub fn init(tag: &FramebufferTag) {
    if !matches!(tag.buffer_type(), Ok(FramebufferType::RGB { .. })) || tag.bpp() != 32 {
        serial_println!("fb: no direct-RGB 32bpp mode — text path kept");
        return;
    }
    let (width, height, pitch) = (
        tag.width() as usize,
        tag.height() as usize,
        tag.pitch() as usize,
    );
    if width == 0 || height == 0 || pitch < width * 4 || tag.address() == 0 {
        serial_println!("fb: implausible geometry — text path kept");
        return;
    }
    // Volatile u32 pixel access requires aligned base and pitch: a
    // malformed firmware tag must not make the round-trip store invalid.
    if tag.address() & 3 != 0 || pitch & 3 != 0 {
        serial_println!("fb: unaligned base/pitch — text path kept");
        return;
    }
    // The `entry.S` identity map covers only the first 4 GiB: a
    // framebuffer above it would fault on the very first store. Check
    // the *whole* range (address + height*pitch), not just the base.
    let bytes = (height as u64).saturating_mul(pitch as u64);
    let Some(end) = tag.address().checked_add(bytes) else {
        serial_println!("fb: range overflow — text path kept");
        return;
    };
    if end > (1u64 << 32) {
        serial_println!("fb: framebuffer outside the identity map — text path kept");
        return;
    }
    let scale = (width / 640).min(height / 400).clamp(1, 2);
    // SAFETY: the bootloader reports this MMIO window and `entry.S`
    // identity-maps the first 4 GiB, which covers it; single core.
    let base = tag.address() as usize as *mut u8;
    // SAFETY: single writer, early boot.
    unsafe {
        FB = Some(Fb {
            base,
            pitch,
            width,
            height,
            scale,
        });
    }
    clear(0x000000);
    // Pixel round-trip proof: write a sentinel and read it back.
    put_pixel(0, 0, 0x112233);
    // SAFETY: same window, in bounds (0,0 is always inside).
    let read_back = unsafe { core::ptr::read_volatile(base.cast::<u32>()) };
    if read_back != 0x112233 {
        serial_println!("fb: pixel did not round-trip — text path kept");
        // SAFETY: single writer.
        unsafe { FB = None };
        return;
    }
    put_pixel(0, 0, 0x000000);
    serial_println!("fb: {width}x{height}x32 pitch={pitch} scale={scale}");
}

fn put_pixel(x: usize, y: usize, rgb: u32) {
    if let Some(f) = fb() {
        row_run(f, y, x, 1, rgb);
    }
}

/// Write a run of `n` same-colour pixels on one row, clipped to the
/// framebuffer. The hot path: one bounds check per run, then a tight
/// `u32` store loop — per-pixel helper calls would dominate the mirror
/// cost at scale 2 (the install boot blew its 60 s budget before this).
#[inline]
fn row_run(f: &Fb, y: usize, x: usize, n: usize, rgb: u32) {
    if y >= f.height || x >= f.width {
        return;
    }
    let n = n.min(f.width - x);
    // SAFETY: clipped to the tag's geometry; 32bpp rows, pitch bytes
    // apart, inside the identity-mapped MMIO window.
    unsafe {
        let mut p = f.base.add(y * f.pitch + x * 4).cast::<u32>();
        for _ in 0..n {
            core::ptr::write_volatile(p, rgb);
            p = p.add(1);
        }
    }
}

fn fill_rect(x: usize, y: usize, w: usize, h: usize, rgb: u32) {
    let Some(f) = fb() else { return };
    // Clamp both ends to the framebuffer: an oversized rect can never
    // become an unbounded loop (a saturating_add to usize::MAX would
    // otherwise spin for aeons even with clipping).
    let x2 = x.saturating_add(w).min(f.width);
    let y2 = y.saturating_add(h).min(f.height);
    for row in y.min(f.height)..y2 {
        row_run(f, row, x, x2.saturating_sub(x), rgb);
    }
}

/// Clear the whole framebuffer to one colour.
pub fn clear(rgb: u32) {
    if let Some(f) = fb() {
        fill_rect(0, 0, f.width, f.height, rgb);
    }
}

/// Mirror one text cell (glyph + attribute) into the framebuffer.
/// `col`/`row` are console cells (80x25); out-of-range cells are
/// ignored, exactly like an off-screen write.
pub fn cell(col: usize, row: usize, glyph: u8, attr: u8) {
    use font8x8::UnicodeFonts;
    if !mirroring() {
        return;
    }
    let Some(f) = fb() else { return };
    let fg = PALETTE[(attr & 0x0F) as usize];
    let bg = PALETTE[(attr >> 4) as usize];
    let bitmap = font8x8::BASIC_FONTS
        .get(char::from(glyph))
        .unwrap_or([0; 8]);
    let (px, py) = (col * 8 * f.scale, row * 8 * f.scale);
    for (r, bits) in bitmap.iter().enumerate() {
        for dy in 0..f.scale {
            let y = py + r * f.scale + dy;
            let mut x = px;
            for c in 0..8usize {
                let on = bits & (1 << c) != 0;
                row_run(f, y, x, f.scale, if on { fg } else { bg });
                x += f.scale;
            }
        }
    }
}

/// Boot marker: `FB_OK` exactly once, whether the machine gave us a
/// graphics framebuffer or fell back to text — the marker chain must
/// not depend on firmware whims. The mode is printed by `init`.
pub fn status_marker() {
    if active() {
        serial_println!("FB_OK");
    } else {
        serial_println!("FB_OK (text mode)");
    }
}

/// A scroll invalidated every mirrored cell: coalesce the repair
/// instead of paying a full-screen render per newline.
static NEED_REPAINT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static LAST_REPAINT_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Note that the console scrolled (its rows moved up one).
pub fn note_scroll() {
    NEED_REPAINT.store(true, core::sync::atomic::Ordering::Relaxed);
}

/// Repair the mirror after a scroll, **at most 10 times per second**:
/// bulk boot output prints thousands of lines, and a full-screen render
/// per line was the install boot's dominant cost (~50 s). Every
/// character is already mirrored as it is written, so a delayed repair
/// only affects row *positions* — never what text is visible.
pub fn maybe_repaint(base: *const u8, cols: usize, rows: usize) {
    if !mirroring() {
        return;
    }
    if !NEED_REPAINT.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let now = crate::clock::now_ms();
    let last = LAST_REPAINT_MS.load(core::sync::atomic::Ordering::Relaxed);
    if now.saturating_sub(last) < 100 {
        return;
    }
    LAST_REPAINT_MS.store(now, core::sync::atomic::Ordering::Relaxed);
    repaint_all(base, cols, rows);
}

/// Repair the mirror right now if a scroll is pending. Called from the
/// shell's idle loop so the final screen is always exact, even when
/// the last print happened inside the throttle window.
pub fn idle_repaint(base: *const u8, cols: usize, rows: usize) {
    if !mirroring() {
        return;
    }
    if NEED_REPAINT.load(core::sync::atomic::Ordering::Relaxed) {
        LAST_REPAINT_MS.store(
            crate::clock::now_ms(),
            core::sync::atomic::Ordering::Relaxed,
        );
        repaint_all(base, cols, rows);
    }
}

/// Repaint every cell of the console (glyph render, not a memmove).
fn repaint_all(base: *const u8, cols: usize, rows: usize) {
    if fb().is_none() {
        return;
    }
    NEED_REPAINT.store(false, core::sync::atomic::Ordering::Relaxed);
    for row in 0..rows {
        for col in 0..cols {
            // SAFETY: caller guarantees base..base+cols*rows*2 is the
            // live text buffer; we only read it.
            let (glyph, attr) = unsafe {
                let p = base.add((row * cols + col) * 2);
                (
                    core::ptr::read_volatile(p),
                    core::ptr::read_volatile(p.add(1)),
                )
            };
            cell(col, row, glyph, attr);
        }
    }
}
