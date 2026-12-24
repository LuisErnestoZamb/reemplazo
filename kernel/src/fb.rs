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
//! Scope: direct RGB at 15, 16, 24 or 32 bpp. The kernel draws in
//! `0x00RRGGBB`; any other layout is converted pixel by pixel on its way
//! to video memory (issue #34). Indexed modes fall back to the text path
//! with a note, never to invented memory.
//! The font is `font8x8` (MIT, `no_std`), scaled 1x or 2x depending
//! on the mode: 1024x768 → 1x (640x200 pixels of text), 1280x800 →
//! 2x (a 1280x400 band at the top of the MacBook's panel).

use crate::bootinfo::{BootInfo, FramebufferDesc, FramebufferKind, PhysAddr};
use core::fmt::Write as _;
use mmpolicy::rgb::RgbLayout;

/// Geometry limits for modes this mirror actually supports. They cover the
/// 1024x768 QEMU mode, the GMA950's 1280x800 panel, and modes through
/// 2048x2048, while bounding the clear to four million pixels and the address
/// range to 32 MiB even when firmware reports a maximally padded pitch.
const MAX_WIDTH: usize = 2048;
const MAX_HEIGHT: usize = 2048;
const MAX_PITCH: usize = 16 * 1024;
const MAX_PIXELS: usize = 4 * 1024 * 1024;

/// The 16-colour EGA palette (attribute low nibble = fg, high = bg).
const PALETTE: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA, 0x555555,
    0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

pub struct Fb {
    base: *mut u8,
    pitch: usize,
    pub width: usize,
    pub height: usize,
    /// Integer glyph scale (1 or 2): `min(width/640, height/400)`,
    /// capped at 2 so 1280x800 is exactly 80x25 of 16x16 cells.
    scale: usize,
    layout: RgbLayout,
}

impl Fb {
    /// Store `pixels` from `(x, y)` on. Returns how many fit in the row.
    fn store(&self, x: usize, y: usize, pixels: impl ExactSizeIterator<Item = u32>) -> usize {
        if y >= self.height || x >= self.width {
            return 0;
        }
        let count = pixels.len().min(self.width - x);
        let bytes = self.layout.bytes;
        let native = self.layout.is_native();
        // SAFETY: `init` validated the window: `height` rows of `pitch` bytes,
        // each at least `width * bytes` long, identity-mapped, with base and
        // pitch aligned for the store used below. `count` is clipped to the
        // row, so every store lands on a visible pixel.
        unsafe {
            let mut p = self.base.add(y * self.pitch + x * bytes);
            for rgb in pixels.take(count) {
                let value = if native { rgb } else { self.layout.pack(rgb) };
                match bytes {
                    4 => core::ptr::write_volatile(p.cast::<u32>(), value),
                    2 => core::ptr::write_volatile(p.cast::<u16>(), value as u16),
                    _ => {
                        for (i, byte) in value.to_le_bytes()[..3].iter().enumerate() {
                            core::ptr::write_volatile(p.add(i), *byte);
                        }
                    }
                }
                p = p.add(bytes);
            }
        }
        count
    }

    /// The colour at `(x, y)`, which the caller keeps inside the screen.
    fn load(&self, x: usize, y: usize) -> u32 {
        assert!(x < self.width && y < self.height);
        // SAFETY: as in `store`; the assertion bounds the pixel.
        let value = unsafe {
            let p = self.base.add(y * self.pitch + x * self.layout.bytes);
            match self.layout.bytes {
                4 => core::ptr::read_volatile(p.cast::<u32>()),
                2 => u32::from(core::ptr::read_volatile(p.cast::<u16>())),
                _ => u32::from_le_bytes([
                    core::ptr::read_volatile(p),
                    core::ptr::read_volatile(p.add(1)),
                    core::ptr::read_volatile(p.add(2)),
                    0,
                ]),
            }
        };
        if self.layout.is_native() {
            value
        } else {
            self.layout.unpack(value)
        }
    }

    /// What a pixel written with `rgb` reads back as.
    fn shown(&self, rgb: u32) -> u32 {
        if self.layout.is_native() {
            rgb
        } else {
            self.layout.shown(rgb)
        }
    }
}

/// Pixel encoding exposed to the kernel-owned 2D stack. This is the existing
/// direct-RGB convention (`0x00RRGGBB` stored in a little-endian u32), not a
/// second framebuffer driver or a channel-remapping abstraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    DirectRgb32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramebufferInfo {
    pub width: usize,
    pub height: usize,
    /// Distance between row starts in **bytes** (not pixels).
    pub pitch: usize,
    pub format: PixelFormat,
}

/// A bounded volatile-pixel view of the already validated boot framebuffer.
/// It hands out no references or pointers to MMIO. The WM owns one value for
/// its flush/readback pass; the text mirror continues to use the private `Fb`.
pub struct Framebuffer {
    pub inner: &'static Fb,
}

impl Framebuffer {
    pub fn info(&self) -> FramebufferInfo {
        FramebufferInfo {
            width: self.inner.width,
            height: self.inner.height,
            pitch: self.inner.pitch,
            format: PixelFormat::DirectRgb32,
        }
    }

    /// Checked singleton write retained for small clients; the WM uses rows.
    #[allow(dead_code)]
    pub fn write_pixel(&mut self, x: usize, y: usize, rgb: u32) -> bool {
        if x >= self.inner.width || y >= self.inner.height {
            return false;
        }
        row_run(self.inner, y, x, 1, rgb);
        true
    }

    /// Checked singleton read counterpart to the row readback API.
    #[allow(dead_code)]
    pub fn read_pixel(&self, x: usize, y: usize) -> Option<u32> {
        if x >= self.inner.width || y >= self.inner.height {
            return None;
        }
        Some(self.inner.load(x, y))
    }

    /// What a pixel written with `rgb` reads back as: on a screen with fewer
    /// colours, the closest one it has.
    pub fn shown(&self, rgb: u32) -> u32 {
        self.inner.shown(rgb)
    }

    /// Write at most one visible row, clipped at the right edge. Returns the
    /// number of source pixels consumed. Padding bytes are never touched.
    pub fn write_row(&mut self, x: usize, y: usize, pixels: &[u32]) -> usize {
        self.inner.store(x, y, pixels.iter().copied())
    }

    /// Read at most one visible row into caller-owned storage. Used for the
    /// WM's real MMIO readback proof rather than a startup-only marker.
    pub fn read_row(&self, x: usize, y: usize, out: &mut [u32]) -> usize {
        if y >= self.inner.height || x >= self.inner.width {
            return 0;
        }
        let count = out.len().min(self.inner.width - x);
        for (i, pixel) in out[..count].iter_mut().enumerate() {
            *pixel = self.inner.load(x + i, y);
        }
        count
    }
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

/// Stop text-cell pixel writes while the WM owns the visible frame. The RAM
/// text console and its readback path remain live; returning to the shell calls
/// `enable_mirror` and repaints that console normally.
pub fn disable_mirror() {
    MIRROR.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// Check if the text mirror is currently enabled.
/// When disabled, the compositor must paint the entire screen including the band.
pub fn mirroring() -> bool {
    MIRROR.load(core::sync::atomic::Ordering::Relaxed)
}

/// True when a graphics framebuffer is live (used by the marker and
/// by `vga`'s mirror hooks, which stay no-ops otherwise).
pub fn active() -> bool {
    // SAFETY: `FB` is written only by `init`, on the single boot core before
    // any task runs (once for the boot tag, once more if the panel's native
    // mode replaces it). Handlers can reach it through `vga::mirror`, but
    // `cell` returns first while the mirror is off, as it is until then.
    unsafe { core::ptr::addr_of!(FB).read().is_some() }
}

/// Get the current framebuffer, if initialized.
pub fn fb() -> Option<&'static Fb> {
    // SAFETY: see `active`; `as_ref` borrows the static's place, not a
    // copy, so the reference lives as long as the kernel.
    unsafe { (*core::ptr::addr_of!(FB)).as_ref() }
}

/// Acquire the bounded pixel view after `init` succeeded. There is no second
/// probe and no new VBE mode set: geometry and provenance come from the same
/// validated `Fb` used by the text mirror.
pub fn framebuffer() -> Option<Framebuffer> {
    fb().map(|inner| Framebuffer { inner })
}

/// Heap-free ASCII label buffer for `logdisk::log`. `fb::init` runs from
/// `sync_vga`, **before** `heap::init` arms the global allocator, so no
/// allocation may happen on this path. 112 bytes matches logdisk's per-record
/// label capacity, so a captured label is never truncated twice.
struct LabelBuf {
    buf: [u8; 112],
    len: usize,
}

impl LabelBuf {
    const fn new() -> Self {
        Self {
            buf: [0; 112],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl core::fmt::Write for LabelBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let room = self.buf.len() - self.len;
        let n = bytes.len().min(room);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

/// Bind a direct-RGB framebuffer: validate geometry and boot-memory
/// provenance, clear to black, and prove one pixel round-trips (a dead MMIO
/// window must not silently claim success). On any refusal `FB` stays `None`
/// and the text path continues — fail-closed, never a hang.
///
/// The validation is unchanged from the Multiboot2-tag era; only its input
/// changed: the neutral [`FramebufferDesc`] plus the neutral [`BootInfo`]
/// (whose `overlaps_boot_memory` applies the same "usable RAM + every
/// boot-owned range" rule as before, with no address-range heuristic).
///
/// The persistent-bring-up-log records (0xE7 descriptor, 0xE8 outcome) are the
/// black-panel diagnostic on the MacBook (no serial port): a boot that dies
/// before userland still carries the accept/reject reason in the provisioned
/// log region. `logdisk` binds later in the boot, so these pre-disk records
/// are captured by `logdisk::log` and replayed when the provisioned region is
/// found; on unprovisioned disks every call stays a no-op (no sector written).
pub fn init(info: &BootInfo, desc: &FramebufferDesc) {
    let mut desc_label = LabelBuf::new();
    let _ = write!(
        desc_label,
        "fb desc kind={} bpp={} w={} h={} pitch={} base={:x}",
        desc.kind as u8,
        desc.bpp,
        desc.width,
        desc.height,
        desc.pitch,
        desc.base.get()
    );
    crate::logdisk::log(0xE7, desc_label.as_bytes());

    // At 32 bpp a loader that describes its channels badly still gets the
    // kernel's own format, as it always did.
    let layout = match (desc.kind, desc.layout, desc.bpp) {
        (FramebufferKind::DirectRgb, Some(layout), _) => layout,
        (FramebufferKind::DirectRgb, None, 32) => RgbLayout::NATIVE,
        _ => {
            crate::logdisk::log(0xE8, b"no direct-RGB mode");
            serial_println!("fb: no usable direct-RGB mode — text path kept");
            return;
        }
    };
    let (width, height, pitch) = (
        desc.width as usize,
        desc.height as usize,
        desc.pitch as usize,
    );
    let base_addr = desc.base.get();
    if width == 0 || height == 0 || base_addr == 0 {
        crate::logdisk::log(0xE8, b"implausible geometry");
        serial_println!("fb: implausible geometry — text path kept");
        return;
    }
    let Some(row_bytes) = width.checked_mul(layout.bytes) else {
        crate::logdisk::log(0xE8, b"geometry overflow");
        serial_println!("fb: geometry overflow — text path kept");
        return;
    };
    let Some(pixels) = width.checked_mul(height) else {
        crate::logdisk::log(0xE8, b"geometry overflow");
        serial_println!("fb: geometry overflow — text path kept");
        return;
    };
    if width > MAX_WIDTH
        || height > MAX_HEIGHT
        || pitch > MAX_PITCH
        || pixels > MAX_PIXELS
        || pitch < row_bytes
    {
        crate::logdisk::log(0xE8, b"unsupported geometry");
        serial_println!("fb: unsupported geometry — text path kept");
        return;
    }
    // Volatile pixel access requires aligned base and pitch: a malformed
    // firmware tag must not make the round-trip store invalid. Three-byte
    // pixels are stored byte by byte.
    let align = if layout.bytes == 3 { 1 } else { layout.bytes };
    if !base_addr.is_multiple_of(align as u64) || !pitch.is_multiple_of(align) {
        crate::logdisk::log(0xE8, b"unaligned base/pitch");
        serial_println!("fb: unaligned base/pitch — text path kept");
        return;
    }
    // The `entry.S` identity map covers only the first 4 GiB: a
    // framebuffer above it would fault on the very first store. Check
    // the *whole* range (address + height*pitch), not just the base.
    let Some(bytes) = (height as u64).checked_mul(pitch as u64) else {
        crate::logdisk::log(0xE8, b"range overflow");
        serial_println!("fb: range overflow — text path kept");
        return;
    };
    let Some(end) = base_addr.checked_add(bytes) else {
        crate::logdisk::log(0xE8, b"range overflow");
        serial_println!("fb: range overflow — text path kept");
        return;
    };
    if end > (1u64 << 32) {
        crate::logdisk::log(0xE8, b"outside identity map");
        serial_println!("fb: framebuffer outside the identity map — text path kept");
        return;
    }
    if info.overlaps_boot_memory(desc.base, PhysAddr::new(end)) {
        crate::logdisk::log(0xE8, b"overlaps boot RAM");
        serial_println!("fb: range overlaps boot RAM/metadata — text path kept");
        return;
    }
    // The glyph-scale rule lives in `mmpolicy` (host-testable, D-12). The
    // kernel calls it; it does not keep a second copy that could drift.
    let scale = mmpolicy::text_scale(width, height);
    // The window comes from the boot tag, or from `display` once it proved
    // that video memory backs the panel's native mode. `entry.S`
    // identity-maps the first 4 GiB, which covers it (checked above).
    let base = base_addr as usize as *mut u8;
    // SAFETY: single writer on the boot core, before any task runs, and no
    // `&'static Fb` is held across either call.
    unsafe {
        FB = Some(Fb {
            base,
            pitch,
            width,
            height,
            scale,
            layout,
        });
    }
    // The aperture must be UC, not WB: entry.S maps the first 4 GiB as WB
    // (PAT index 0), so CPU writes can sit in cache while the GMA950 scans
    // DRAM — which leaves the real panel black even though a CPU readback
    // passes (cache hit). Remap the covering 2 MiB PDEs to UC before the
    // first pixel store. No-op when already UC; harmless on QEMU.
    crate::display::remap_framebuffer_uc(desc.base, bytes);
    clear(0x000000);
    // Pixel round-trip proof: write a sentinel and read it back.
    put_pixel(0, 0, 0x112233);
    if fb().is_none_or(|f| f.load(0, 0) != f.shown(0x112233)) {
        crate::logdisk::log(0xE8, b"pixel round-trip failed");
        serial_println!("fb: pixel did not round-trip — text path kept");
        // SAFETY: single writer.
        unsafe { FB = None };
        return;
    }
    put_pixel(0, 0, 0x000000);
    crate::logdisk::log(0xE8, b"ok");
    serial_println!(
        "fb: {width}x{height}x{} pitch={pitch} scale={scale}",
        desc.bpp
    );
}

fn put_pixel(x: usize, y: usize, rgb: u32) {
    if let Some(f) = fb() {
        row_run(f, y, x, 1, rgb);
    }
}

/// Write a run of `n` same-colour pixels on one row, clipped to the
/// framebuffer. The hot path: one bounds check per run, then a tight
/// store loop — per-pixel helper calls would dominate the mirror
/// cost at scale 2 (the install boot blew its 60 s budget before this).
#[inline]
fn row_run(f: &Fb, y: usize, x: usize, n: usize, rgb: u32) {
    f.store(x, y, core::iter::repeat_n(rgb, n));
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

/// Where the bound framebuffer lives: physical base and length in bytes.
pub fn physical_range() -> Option<(u64, u64)> {
    fb().map(|f| (f.base as u64, (f.pitch * f.height) as u64))
}

/// Pixel rows at the top of the panel owned by the mirrored text console.
///
/// `None` means the console owns no pixel rows: there is no graphics
/// framebuffer, the mirror is disabled (whole-panel mode — the compositor
/// paints the entire panel and ring-3 window placement is not band-limited,
/// packet 52 B1), or no text console with rows is bound. Overflowing geometry
/// also returns `None`; window creation treats *that* case — the mirror on
/// with an unproven band — as unproven and refuses rather than guessing.
pub fn console_band_rows() -> Option<usize> {
    if !mirroring() {
        return None;
    }
    let f = fb()?;
    let (_, rows) = crate::vga::dims()?;
    if rows == 0 {
        return None;
    }
    mmpolicy::console_band_rows(f.width, f.height, rows)
}

/// Clear the whole framebuffer to one colour.
pub fn clear(rgb: u32) {
    if let Some(f) = fb() {
        fill_rect(0, 0, f.width, f.height, rgb);
    }
}

/// Clear only the mirrored console's top band, leaving the compositor's rows
/// untouched. With no band there is nothing to clear.
pub fn clear_band(rgb: u32) {
    let Some(rows) = console_band_rows() else {
        return;
    };
    if let Some(f) = fb() {
        fill_rect(0, 0, f.width, rows, rgb);
    }
}

/// The WM-exit handoff: clear every row the mirrored console does not own,
/// leaving the band to the console's next repaint. Band from
/// `mmpolicy::console_band_rows` + `vga::dims()` — NOT the mirror-gated helper
/// (mirror off => `None`, whole-panel mode); any unknown band => skip + one
/// diagnostic; no framebuffer => nothing new.
pub fn clear_below_console_band(rgb: u32) {
    let Some(f) = fb() else { return };
    let Some((_, rows)) = crate::vga::dims() else {
        skip_handoff_clear();
        return;
    };
    if rows == 0 {
        // `console_band_rows(w, h, 0)` is `Some(0)`; row 0 = the forbidden clear.
        skip_handoff_clear();
        return;
    }
    let Some(band) = mmpolicy::console_band_rows(f.width, f.height, rows) else {
        skip_handoff_clear(); // overflowing console geometry: unproven, refuse
        return;
    };
    // `band <= f.height` is mmpolicy's own clamp, so this cannot underflow.
    fill_rect(0, band, f.width, f.height - band, rgb);
}

/// One diagnostic per boot, and never a guess. Independent of the F3-3 latch.
fn skip_handoff_clear() {
    static SKIPPED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !SKIPPED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("fb: handoff clear skipped (no console band)");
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
