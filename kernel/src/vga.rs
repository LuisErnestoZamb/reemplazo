//! VGA text console: mirror every console line onto the legacy text
//! buffer GRUB leaves behind (the boot log's `framebuffer 0xb8000
//! 80x25x16 pitch=160 kind=2` — Multiboot2 type2 = EGA text).
//!
//! Why this exists: the MacBook has no exposed serial port, so the
//! serial console (the development path, `-serial stdio`) is invisible
//! on real hardware — without a text-mode mirror a real boot would be a
//! black screen after GRUB. `crate::serial_print!` writes to **both**
//! sinks; the serial side keeps being the smoke harness's channel.
//!
//! Scope:80×25 cells,2 bytes/cell (char + attribute), light grey on
//! black, scrollback of one screen (lines move up when the cursor
//! passes the last row). No cursor hiding/color control yet — the
//! keyboard milestone's line editing drives it through the same byte
//! stream (`\x08` moves the cursor back, so the shell's
//! backspace-space-backspace erase works here too).

use core::fmt;

/// Bytes per text cell (character + attribute).
const CELL: usize = 2;
/// Default attribute: light grey on black (VGA color byte).
const ATTR: u8 = 0x07;
/// Attribute of the fixed status bar: black on light grey, so the one fixed
/// row reads as a bar in the operator's photograph (D-54).
const BAR_ATTR: u8 = 0x70;

/// Cursor state over one text buffer.
struct TextConsole {
    base: *mut u8,
    cols: usize,
    rows: usize,
    /// Next cell index (row-major); `cols * rows` means "scroll".
    cursor: usize,
    /// ANSI escape state: 0 none, 1 after ESC, 2 inside a CSI
    /// (`ESC [ … final`). Terminal sequences (`clear`'s `ESC[2J`,
    /// color codes) are swallowed — the text buffer shows glyphs, not
    /// escapes.
    esc: u8,
    /// Rows at the bottom owned by the fixed status bar (0 or 1). Reserved
    /// rows never scroll and are only written by [`status_row`] (D-54).
    reserved_rows: usize,
}

/// Escape states for [`TextConsole::esc`].
const ESC: u8 = 1;
const CSI: u8 = 2;

impl TextConsole {
    fn put(&mut self, byte: u8) {
        match byte {
            b'\n' => {
                let col = self.cursor % self.cols;
                self.cursor += self.cols - col; // start of next row
            }
            b'\r' => {
                let row = self.cursor / self.cols;
                self.cursor = row * self.cols; // back to column 0
            }
            0x08 => {
                // The shell's erase sequence (BS, space, BS) drives
                // this: one cell back, overwrite, one cell back.
                self.cursor = self.cursor.saturating_sub(1);
            }
            byte => {
                // SAFETY: cursor < cols*rows is the invariant `scroll`
                // maintains before every store; base..base+cells is
                // the bootloader-reported text buffer (checked in init).
                unsafe {
                    let cell = self.cursor * CELL;
                    core::ptr::write_volatile(self.base.add(cell), byte);
                    core::ptr::write_volatile(self.base.add(cell + 1), ATTR);
                }
                // M1: mirror the same cell as pixels on a graphics
                // framebuffer (no-op when the machine is in text mode).
                crate::fb::cell(self.cursor % self.cols, self.cursor / self.cols, byte, ATTR);
                self.cursor += 1;
            }
        }
        self.scroll();
    }

    /// Keep the cursor on screen: when it passes the last cell of the
    /// scrolling region, move every line up one row (overlapping copy =
    /// memmove) and clear the new last line. Rows reserved by the fixed
    /// status bar are outside the region: they never move and never clear.
    fn scroll(&mut self) {
        let scroll_rows = self.rows.saturating_sub(self.reserved_rows);
        if scroll_rows == 0 {
            return;
        }
        let cells = self.cols * scroll_rows;
        if self.cursor < cells {
            return;
        }
        let line = self.cols * CELL;
        // SAFETY: source and destination are inside the same buffer
        // (cursor - cols ≥ 0 because cursor ≥ cols once it scrolls);
        // `core::ptr::copy` handles the overlap.
        unsafe {
            core::ptr::copy(self.base.add(line), self.base, (scroll_rows - 1) * line);
        }
        // Clear the new last line with proper (space, ATTR) cells. A raw
        // write_bytes would leave 0x20 in the *attribute* bytes — a green
        // background, which the framebuffer mirror makes visible (and
        // which was wrong in text mode too).
        let last = (scroll_rows - 1) * line;
        for cell in 0..self.cols {
            // SAFETY: `last + cell*CELL + 1` stays inside the buffer
            // (cell < cols, last = (rows-1)*cols*CELL).
            unsafe {
                core::ptr::write_volatile(self.base.add(last + cell * CELL), b' ');
                core::ptr::write_volatile(self.base.add(last + cell * CELL + 1), ATTR);
            }
        }
        self.cursor = (scroll_rows - 1) * self.cols;
        // M1: the whole buffer moved — coalesce the mirror's repair
        // (time-throttled in `mirror`, forced from the idle loop).
        crate::fb::note_scroll();
    }

    fn emit(&mut self, s: &str) {
        for &byte in s.as_bytes() {
            match self.esc {
                // Inside `ESC [ …`: swallow until the final byte
                // (0x40..=0x7E) — covers `clear` (`ESC[2J`, `ESC[H`)
                // and any color codes added later.
                CSI => {
                    if (0x40..=0x7E).contains(&byte) {
                        self.esc = 0;
                    }
                }
                // Just after ESC: `[` starts a CSI, anything else is a
                // simple sequence ending in this byte.
                ESC => {
                    self.esc = if byte == b'[' { CSI } else { 0 };
                }
                _ => {
                    if byte == 0x1B {
                        self.esc = ESC;
                    } else if byte == b'\n'
                        || byte == b'\r'
                        || byte == 0x08
                        || (0x20..=0x7E).contains(&byte)
                    {
                        self.put(byte);
                    }
                    // Other control bytes and non-ASCII are dropped:
                    // the text buffer shows glyphs, not control codes.
                }
            }
        }
    }

    /// Read row0 back and compare it with `expected` — the smoke's
    /// `VGA_OK` proof that init + mirroring landed in the buffer.
    fn holds(&self, expected: &str) -> bool {
        let bytes = expected.as_bytes();
        if bytes.len() > self.cols {
            return false;
        }
        for (i, &want) in bytes.iter().enumerate() {
            // SAFETY: i < expected.len() ≤ cols < cols*rows, inside
            // the buffer `init` validated; volatile reads of our writes.
            let got = unsafe { core::ptr::read_volatile(self.base.add(i * CELL)) };
            if got != want {
                return false;
            }
        }
        true
    }
}

static mut CONSOLE: Option<TextConsole> = None;

/// Bring up the text console over `[addr, addr + cols*rows*2)`.
/// Fail-soft: without a usable text framebuffer (no tag, unexpected
/// pitch) the serial console stays the only output — never panic.
pub fn init(addr: usize, cols: usize, rows: usize, pitch: usize) {
    // Audit H1: the bootloader supplies these through the MBI framebuffer
    // tag, so multiply with checked arithmetic — in release the plain
    // product wraps and the overflow guard below passes, installing a
    // console ~4 G cells wide that faults on the first newline.
    let Some(cols_bytes) = cols.checked_mul(CELL) else {
        return;
    };
    let Some(total) = cols_bytes.checked_mul(rows) else {
        return;
    };
    if cols == 0 || rows == 0 || pitch < cols_bytes || addr == 0 {
        return;
    }
    if addr > usize::MAX - total {
        return;
    }
    // SAFETY: `base` covers cols*rows cells inside the reported buffer,
    // identity-mapped (first 4 GiB) by entry.S; single writer.
    unsafe {
        *core::ptr::addr_of_mut!(CONSOLE) = Some(TextConsole {
            base: addr as *mut u8,
            cols,
            rows,
            cursor: 0,
            esc: 0,
            reserved_rows: 0,
        });
    }
}

/// M1: a RAM-backed text buffer for graphics mode. Under VBE the
/// legacy 0xb8000 window does not retain text (reads come back
/// empty), but every smoke reads the console back byte-for-byte — so
/// in graphics mode the cell buffer must be ordinary kernel RAM. The
/// framebuffer driver mirrors these cells as pixels.
static mut TEXT_RAM: [u8; 80 * 25 * CELL] = [0; 80 * 25 * CELL];

/// Bind the console to the RAM text buffer (graphics mode only).
pub fn init_ram() {
    // SAFETY: the static is kernel-owned, exactly 80*25 cells, and
    // lives for the whole kernel; single writer during early boot.
    let base = core::ptr::addr_of_mut!(TEXT_RAM) as *mut u8;
    // Zero it so the first verify does not see stale bytes.
    unsafe { core::ptr::write_bytes(base, 0, 80 * 25 * CELL) };
    init(base as usize, 80, 25, 160);
}

/// Reconcile with the bootloader's real framebuffer tag: keep the
/// defaults when the tag agrees (GRUB text mode does on our chain —
/// 0xb8000, 80×25, pitch160), rebind when it points elsewhere, and
/// shut the console off for anything that is not EGA text — never
/// write to unknown memory.
pub fn sync(addr: usize, cols: usize, rows: usize, pitch: usize, text: bool) {
    if !text {
        disable();
        return;
    }
    // SAFETY: read-only peek at the current binding (single core,
    // written once by init before any print).
    let current = unsafe { &*core::ptr::addr_of!(CONSOLE) }
        .as_ref()
        .map(|console| (console.base as usize, console.cols, console.rows));
    match current {
        Some((base, c, r)) if base == addr && c == cols && r == rows => {} // agrees: keep cursor
        _ => init(addr, cols, rows, pitch),
    }
}

/// Turn the mirror off (the tag said "not text").
pub fn disable() {
    // SAFETY: single core; the console is only ever written by
    // init/sync/disable during early boot.
    unsafe {
        *core::ptr::addr_of_mut!(CONSOLE) = None;
    }
}

/// Does row0 of the text buffer start with `expected`? The smoke's
/// `VGA_OK` assertion (see [`TextConsole::holds`]).
pub fn verify(expected: &str) -> bool {
    // SAFETY: read-only peek; single core, `init` ran before prints.
    unsafe { &*core::ptr::addr_of!(CONSOLE) }
        .as_ref()
        .is_some_and(|console| console.holds(expected))
}

/// Geometry of the live text console for full-screen apps:
/// `(cols, rows)` when the mirror is enabled, `None` when it is off.
///
/// This is what `kernel/src/apps/screen.rs` sizes its off-screen cell
/// buffer from — never a hardcoded 80×25 (GRUB's framebuffer tag is
/// reconciled by [`sync`]).
pub fn dims() -> Option<(usize, usize)> {
    // SAFETY: read-only peek; `CONSOLE` is written only by
    // init/sync/disable during early boot (single core, and IRQ
    // handlers never print — see serial.rs), so no aliasing writer.
    unsafe { &*core::ptr::addr_of!(CONSOLE) }
        .as_ref()
        .map(|console| (console.cols, console.rows))
}

/// Reserve the console's bottom text row for the fixed status bar (D-54).
///
/// The scrolling region shrinks by one row, so ordinary prints can never
/// move or clear the bar; [`status_row`] is its only writer. Idempotent and
/// fail-soft (no console, or a one-row console, keeps the full screen).
/// Called once when the bar is enabled (the tab-shell services arm), before
/// ring 3; every other boot keeps the full 25-row screen unchanged.
pub fn reserve_last_row() {
    // SAFETY: CONSOLE is single-writer (init/sync/disable at boot, this at
    // arm time before ring 3 starts) and the loop below stays inside the
    // buffer `init` validated.
    let console = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) };
    let Some(console) = console else {
        return;
    };
    if console.rows < 2 {
        return;
    }
    console.reserved_rows = 1;
    // A cursor that was already inside the newly reserved row would write one
    // cell into the bar before the next scroll pulled it back: clamp it into
    // the scrolling region first (fail-soft, never a panic).
    let limit = (console.rows - 1) * console.cols;
    if console.cursor >= limit {
        console.cursor = limit.saturating_sub(console.cols);
    }
    let row = console.rows - 1;
    for col in 0..console.cols {
        let Some(offset) = cell_offset(console.cols, console.rows, col, row) else {
            return;
        };
        // SAFETY: cell_offset proved the cell is inside the buffer.
        unsafe {
            core::ptr::write_volatile(console.base.add(offset), b' ');
            core::ptr::write_volatile(console.base.add(offset + 1), ATTR);
        }
        crate::fb::cell(col, row, b' ', ATTR);
    }
}

/// Overwrite the reserved bottom row **in place** with `text`, padded with
/// spaces to the full row width (D-54's fixed status bar).
///
/// Never moves the console cursor and never scrolls: the row is outside the
/// scrolling region ([`reserve_last_row`]), so a redraw only replaces cells.
/// Non-printable bytes are shown as `?`; without a reserved row this is a
/// no-op (normal boots never pay for it).
pub fn status_row(text: &str) {
    // SAFETY: CONSOLE is single-writer; this runs on the single core with
    // interrupts masked (the IRQ0 timer path) or in early boot, and the
    // loop stays inside the buffer `init` validated.
    let console = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) };
    let Some(console) = console else {
        return;
    };
    if console.reserved_rows == 0 {
        return;
    }
    let row = console.rows - 1;
    let bytes = text.as_bytes();
    for col in 0..console.cols {
        let glyph = match bytes.get(col) {
            Some(&byte) if (0x20..=0x7E).contains(&byte) => byte,
            Some(_) => b'?',
            None => b' ',
        };
        let Some(offset) = cell_offset(console.cols, console.rows, col, row) else {
            return;
        };
        // Only cells that changed are written: a full row is 80 glyphs and,
        // at text scale 2, ~20 000 framebuffer stores per redraw. Under QEMU
        // (MMIO traps) and on the 2007 GPU that is real CPU; one or two
        // changed digits per idle window are not. The read-back also repairs
        // any cell another path clobbered.
        // SAFETY: cell_offset proved the cell is inside the buffer.
        let (current, current_attr) = unsafe {
            (
                core::ptr::read_volatile(console.base.add(offset)),
                core::ptr::read_volatile(console.base.add(offset + 1)),
            )
        };
        if current == glyph && current_attr == BAR_ATTR {
            continue;
        }
        // SAFETY: as above.
        unsafe {
            core::ptr::write_volatile(console.base.add(offset), glyph);
            core::ptr::write_volatile(console.base.add(offset + 1), BAR_ATTR);
        }
        crate::fb::cell(col, row, glyph, BAR_ATTR);
    }
}

/// Write one raw text cell (glyph byte + attribute byte) at `(x, y)`,
/// **bypassing the console cursor** — the full-screen path the apps
/// layer flushes its cell buffer through (`apps::screen::flush_diff`).
///
/// Returns `false` and writes nothing when the mirror is disabled or
/// the coordinates fall outside the console: never write to unknown
/// memory, never panic. The serial mirror and the ANSI-swallowing log
/// path are untouched — this is an *additional* entry point.
pub fn put_cell(x: usize, y: usize, glyph: u8, attr: u8) -> bool {
    // SAFETY: `CONSOLE` is single-writer (init/sync/disable, boot
    // time) and every address below is checked before the volatile
    // stores — the same validated buffer range `TextConsole::put`
    // relies on (`base..base+cols*rows*CELL`, identity-mapped).
    let console = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) };
    let Some(console) = console else {
        return false;
    };
    let Some(offset) = cell_offset(console.cols, console.rows, x, y) else {
        return false;
    };
    let Some(attr_at) = offset.checked_add(CELL - 1) else {
        return false;
    };
    // SAFETY: `cell_offset` proved the index is inside cols*rows and
    // that `offset + CELL - 1` does not overflow, so both bytes land
    // on the cell `init` validated.
    unsafe {
        core::ptr::write_volatile(console.base.add(offset), glyph);
        core::ptr::write_volatile(console.base.add(attr_at), attr);
    }
    // M1: app frames go through this path (apps::screen::flush_diff),
    // not through TextConsole::put — mirror them to pixels too, or the
    // editor/TUI are invisible on the MacBook's panel (they run
    // and read keys but their frame never appears — the "frozen" edit).
    crate::fb::cell(x, y, glyph, attr);
    true
}

/// Read one raw text cell back from the buffer — the apps layer's
/// diff ([`crate::apps::screen::flush_diff`]) and the boot proof's
/// `TUI_OK` readback both go through here. `None` when the mirror is
/// disabled or the coordinates are out of range.
pub fn peek_cell(x: usize, y: usize) -> Option<(u8, u8)> {
    // SAFETY: read-only peek of the single-writer console (see
    // [`dims`]); the address arithmetic is checked before the reads.
    let console = unsafe { &*core::ptr::addr_of!(CONSOLE) }.as_ref()?;
    let offset = cell_offset(console.cols, console.rows, x, y)?;
    let attr_at = offset.checked_add(CELL - 1)?;
    // SAFETY: as [`put_cell`] — offset addresses a validated cell.
    unsafe {
        let glyph = core::ptr::read_volatile(console.base.add(offset));
        let attr = core::ptr::read_volatile(console.base.add(attr_at));
        Some((glyph, attr))
    }
}

/// Clear the whole text screen and reset the console cursor and escape
/// state to their boot defaults — how a full-screen app hands a clean
/// screen back to the shell (`apps::tui`). The serial side is
/// untouched: the boot log lives there, and nothing already printed is
/// reordered or suppressed.
pub fn clear_screen() {
    // SAFETY: single writer; the loop below walks the same validated
    // cell range as [`put_cell`] with overflow-checked offsets.
    let console = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) };
    let Some(console) = console else {
        return;
    };
    let Some(last) = last_attr_offset(console.cols, console.rows) else {
        return;
    };
    let mut offset = 0usize;
    while offset <= last {
        // `offset + CELL - 1` cannot overflow for u32-derived
        // geometry (see `last_attr_offset`), but it is checked like
        // every other address in this module — fail soft, never wrap.
        let Some(attr_at) = offset.checked_add(CELL - 1) else {
            return;
        };
        // SAFETY: offset addresses the first byte of a cell inside the
        // buffer `init` validated, `attr_at` its attribute byte.
        unsafe {
            core::ptr::write_volatile(console.base.add(offset), b' ');
            core::ptr::write_volatile(console.base.add(attr_at), ATTR);
        }
        offset += CELL;
    }
    console.cursor = 0; // next mirrored print starts top-left
    console.esc = 0; // no half-consumed escape sequence survives
    // M1: clear the mirrored text band too, or the app frame stays on the
    // panel after the buffer is already blank. Rows below that band belong to
    // the compositor and must survive a console clear.
    crate::fb::clear_band(0x000000);
}

/// Byte offset of cell `(x, y)` — `None` when out of range or on
/// overflow. Shared by the cell read/write paths so their bounds
/// arithmetic cannot drift apart.
fn cell_offset(cols: usize, rows: usize, x: usize, y: usize) -> Option<usize> {
    if cols == 0 || rows == 0 || x >= cols || y >= rows {
        return None;
    }
    let index = y.checked_mul(cols)?.checked_add(x)?;
    index.checked_mul(CELL)
}

/// Attribute-byte offset of the *last* cell — `None` when the
/// geometry itself cannot address a buffer (zero or overflowing).
fn last_attr_offset(cols: usize, rows: usize) -> Option<usize> {
    let cells = cols.checked_mul(rows)?;
    cells
        .checked_sub(1)?
        .checked_mul(CELL)?
        .checked_add(CELL - 1)
}

/// While set, printed lines skip the text buffer: the screen belongs to an app
/// that draws its own cells. Serial and the logs still get them.
static OWNED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Give the screen to an app (`true`) or back to the printed lines.
pub fn set_owned(owned: bool) {
    OWNED.store(owned, core::sync::atomic::Ordering::Relaxed);
}

/// One formatted write to the text buffer, if present. Called by
/// `serial_print!` next to the UART write; never fails.
pub fn mirror(args: fmt::Arguments<'_>) {
    // SSH console capture: forward before the VGA sink so a captured
    // builtin's output is byte-identical to what the screen shows.
    crate::console::push(args);
    if OWNED.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // SAFETY: CONSOLE is written once by `init` during early boot,
    // before any mirrored print; single core (IRQ0 handlers never
    // print — see serial.rs).
    let console = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) };
    if let Some(console) = console {
        use fmt::Write as _;
        let _ = console.write_fmt(args);
        // M1: repair the mirror after any scroll this print caused.
        crate::fb::maybe_repaint(console.base, console.cols, console.rows);
    }
}

/// Force the mirror's repair from the shell's idle loop (final screens
/// must be exact even inside the throttle window).
pub fn idle_flush() {
    // SAFETY: single core; the console is only mutated here and in
    // init/sync/disable during early boot.
    let console = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) };
    if let Some(console) = console {
        crate::fb::idle_repaint(console.base, console.cols, console.rows);
    }
}

impl fmt::Write for TextConsole {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.emit(s);
        Ok(())
    }
}
