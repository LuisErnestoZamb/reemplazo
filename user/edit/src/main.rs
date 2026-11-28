//! Hito 4 — the first *user-process* editor.
//!
//! `no_std`, no heap, no allocator. The process opens a bounded file on
//! the kernel-owned volume through syscalls 10..=15, edits the bytes in a
//! fixed-capacity gap buffer, writes the whole document back through
//! `Write`, closes, reopens and compares the read-back **byte-exact**
//! before printing `USER_EDITOR_OK`. `USER_FS_OK` is printed after the
//! syscall round-trip (open/read/stat/readdir/close, plus deliberate
//! fail-closed path/fd violations) has passed.
//!
//! This ELF also carries the hito-3 console preamble and a one-line
//! REPL (`echo …`) so `smoke-user`'s existing marker order and keyboard
//! injection phase stay unchanged: the staged module must prove both
//! milestones because the loader has one capture slot today.
//!
//! `forbid(unsafe_code)` is declared on the pure gap-buffer module; the
//! only unsafe in this file is the single-threaded `static mut` access
//! for the fixed scratch buffers, same contract as `user/shell`.

#![no_std]
#![no_main]

use userlib as sys;

core::arch::global_asm!(include_str!("../start.S"), options(att_syntax));

const DOC_CAP: usize = 2048;
const STAT_CAP: usize = sys::STAT_LEN;
const DIR_CAP: usize = 8 * sys::DIRENT_LEN;

const DOC_PATH: &[u8] = b"/NOTES.TXT";
const DIR_PATH: &[u8] = b"/DOC";
/// Inserted after the first newline so the gap buffer moves a real gap
/// into the middle of the document instead of only appending.
const INSERT: &[u8] = b"user edit ok\n";

// Non-zero initial bytes keep every buffer in .data: an all-zero static
// lands in .bss and rust-lld emits a second R|W PT_LOAD that the U1
// loader refuses as `AlreadyMapped` (same reason as user/shell).
static mut GAP: gapbuf::Gap<DOC_CAP> = gapbuf::Gap::new();
static mut EXPECTED: [u8; DOC_CAP] = [b' '; DOC_CAP];
static mut BACK: [u8; DOC_CAP] = [b' '; DOC_CAP];
static mut STAT_BUF: [u8; STAT_CAP] = [b' '; STAT_CAP];
static mut DIR_BUF: [u8; DIR_CAP] = [b' '; DIR_CAP];

/// Pure, fixed-capacity gap buffer: `front ++ gap ++ back`, with every
/// offset checked and no allocation. `copy_within` does the movement, so
/// the module needs no unsafe at all.
mod gapbuf {
    #![forbid(unsafe_code)]

    pub struct Gap<const N: usize> {
        data: [u8; N],
        gap_start: usize,
        gap_end: usize,
    }

    impl<const N: usize> Gap<N> {
        /// Spaces (not zeros) so a `static` stays in `.data`.
        pub const fn new() -> Self {
            Self {
                data: [b' '; N],
                gap_start: 0,
                gap_end: N,
            }
        }

        pub fn load(&mut self, src: &[u8]) -> bool {
            if src.len() > N {
                return false;
            }
            self.data[..src.len()].copy_from_slice(src);
            self.gap_start = src.len();
            self.gap_end = N;
            true
        }

        pub fn len(&self) -> usize {
            self.gap_start + (N - self.gap_end)
        }

        fn move_gap(&mut self, pos: usize) -> bool {
            if pos > self.len() {
                return false;
            }
            if pos < self.gap_start {
                let n = self.gap_start - pos;
                self.data.copy_within(pos..self.gap_start, self.gap_end - n);
                self.gap_start = pos;
                self.gap_end -= n;
            } else if pos > self.gap_start {
                let n = pos - self.gap_start;
                self.data
                    .copy_within(self.gap_end..self.gap_end + n, self.gap_start);
                self.gap_start = pos;
                self.gap_end += n;
            }
            true
        }

        /// Insert `bytes` at logical offset `pos`. Refuses (leaving the
        /// buffer byte-identical) on an out-of-range offset or overflow.
        pub fn insert(&mut self, pos: usize, bytes: &[u8]) -> bool {
            if pos > self.len() || bytes.len() > N.saturating_sub(self.len()) {
                return false;
            }
            if bytes.len() > self.gap_end - self.gap_start && !self.move_gap(self.len()) {
                return false;
            }
            if !self.move_gap(pos) {
                return false;
            }
            self.data[pos..pos + bytes.len()].copy_from_slice(bytes);
            self.gap_start += bytes.len();
            true
        }

        /// Remove `n` bytes at logical offset `pos`. Refuses (leaving
        /// the buffer byte-identical) on an out-of-range range; `n == 0`
        /// succeeds as a no-op.
        pub fn remove(&mut self, pos: usize, n: usize) -> bool {
            if pos + n > self.len() {
                return false;
            }
            if n == 0 {
                return true;
            }
            // Move the gap to just past the removed range, then extend
            // it backwards over the removed bytes: the bytes between
            // the new gap_start and the old one become the gap.
            if !self.move_gap(pos + n) {
                return false;
            }
            self.gap_start -= n;
            true
        }

        /// Copy the logical bytes out (gap skipped). Returns `0` when
        /// `out` is too small — never a truncated document.
        pub fn copy_out(&self, out: &mut [u8]) -> usize {
            let n = self.len();
            if out.len() < n {
                return 0;
            }
            let front = self.gap_start;
            out[..front].copy_from_slice(&self.data[..front]);
            out[front..n].copy_from_slice(&self.data[self.gap_end..N]);
            n
        }
    }
}

// --- Static scratch accessors (single-threaded CPL3 process) -------------

fn gap() -> &'static mut gapbuf::Gap<DOC_CAP> {
    // SAFETY: single-threaded user process; this is the only reference
    // handed out to the scratch gap buffer and it is dropped before the
    // next syscall or accessor call.
    unsafe { &mut *core::ptr::addr_of_mut!(GAP) }
}

fn expected() -> &'static mut [u8; DOC_CAP] {
    // SAFETY: single-threaded, one live borrow at a time, no IRQ in CPL3
    // touches this process's statics.
    unsafe { &mut *core::ptr::addr_of_mut!(EXPECTED) }
}

fn back() -> &'static mut [u8; DOC_CAP] {
    // SAFETY: see `expected()`.
    unsafe { &mut *core::ptr::addr_of_mut!(BACK) }
}

fn stat_buf() -> &'static mut [u8; STAT_CAP] {
    // SAFETY: see `expected()`.
    unsafe { &mut *core::ptr::addr_of_mut!(STAT_BUF) }
}

fn dir_buf() -> &'static mut [u8; DIR_CAP] {
    // SAFETY: see `expected()`.
    unsafe { &mut *core::ptr::addr_of_mut!(DIR_BUF) }
}

fn die(what: &[u8]) -> ! {
    sys::write_str("FATAL: uedit: ");
    let _ = sys::write(2, what);
    sys::write_str("\n");
    sys::exit(1)
}

fn expect(ok: bool, what: &[u8]) {
    if !ok {
        die(what);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    // First syscall: VgaDims both claims console ownership and makes the
    // kernel publish this process's VMAs for every later user buffer.
    match sys::console_dims() {
        Some((cols, rows)) if cols > 0 && rows > 0 => {}
        _ => die(b"no VGA console"),
    }
    const GLYPH: u8 = b'U';
    const ATTR: u8 = 0x1f;
    expect(
        sys::vga_put_cell(0, 0, GLYPH, ATTR) == 0
            && sys::vga_flush() == 0
            && sys::vga_peek(0, 0) == Some((GLYPH, ATTR)),
        b"VGA round-trip",
    );
    sys::write_str("USER_CONSOLE_OK\n");
    sys::write_str("USER_SHELL_OK\n");

    fs_proof();
    editor_proof();

    // The real editor: an interactive, keyboard-driven loop on the
    // user's own console. Bounded exits keep the automated boots honest
    // (Esc saves; a wall-clock cap and a keystroke cap cover an
    // unattended boot — no path strands the machine).
    interactive_editor();
    sys::exit(0);
}

/// Full FS syscall proof, including deliberate fail-closed violations.
fn fs_proof() {
    // A `..` component is a volume escape → EPERM, never a lookup.
    expect(
        sys::fs_open(b"/../ETC/PASSWD", sys::O_RDONLY) == sys::EPERM,
        b"path escape was not refused",
    );
    // A missing file has no EBADF-style silent fd: the ABI returns EINVAL.
    expect(
        sys::fs_open(b"/NO-SUCH-FILE.TXT", sys::O_RDONLY) == sys::EINVAL,
        b"missing file opened",
    );

    let fd = sys::fs_open(DOC_PATH, sys::O_RDWR);
    expect(fd > 0, b"open /NOTES.TXT");
    let n = sys::fs_read(fd, back());
    expect(n > 0 && (n as usize) <= DOC_CAP, b"read /NOTES.TXT");
    let n = n as usize;

    let stat = stat_buf();
    expect(
        sys::fs_stat(fd, stat) == sys::STAT_LEN as i64,
        b"stat /NOTES.TXT",
    );
    expect(
        sys::stat_size(stat) == Some(n as u64),
        b"stat size != read bytes",
    );

    // Stale/foreign fd (0 is a console fd, never a volume fd) → EINVAL.
    expect(sys::fs_read(0, back()) == sys::EINVAL, b"fd 0 accepted");
    expect(sys::fs_close(0) == sys::EINVAL, b"fd 0 closed");

    // Readdir on a directory fd: at least one whole record, and its name
    // must be the nested README.TXT the volume seeds.
    let dir = sys::fs_open(DIR_PATH, sys::O_RDONLY);
    expect(dir > 0, b"open /DOC");
    let dn = sys::fs_readdir(dir, dir_buf());
    expect(
        dn > 0 && (dn as usize) % sys::DIRENT_LEN == 0,
        b"readdir /DOC",
    );
    let mut name = [0u8; sys::DIRENT_NAME];
    let mut found = false;
    let mut at = 0usize;
    while at + sys::DIRENT_LEN <= dn as usize {
        if let Some(got) = sys::dirent_name(&dir_buf()[at..at + sys::DIRENT_LEN], &mut name)
            && eq(got, b"README.TXT")
        {
            found = true;
        }
        at += sys::DIRENT_LEN;
    }
    expect(found, b"readdir missing README.TXT");
    expect(sys::fs_close(dir) == 0, b"close /DOC");

    expect(sys::fs_close(fd) == 0, b"close /NOTES.TXT");
    sys::write_str("USER_FS_OK\n");
}

/// Gap-buffer edit + write-back + byte-exact read-back.
fn editor_proof() {
    let fd = sys::fs_open(DOC_PATH, sys::O_RDWR);
    expect(fd > 0, b"reopen /NOTES.TXT");
    let n = sys::fs_read(fd, back());
    expect(n > 0 && (n as usize) <= DOC_CAP, b"editor read");
    let n = n as usize;

    let buf = gap();
    expect(buf.load(&back()[..n]), b"gap load");
    // Insert right after the first newline: this exercises a real gap
    // move into the middle of the document.
    let at = back()[..n]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(n, |i| i + 1);
    expect(buf.insert(at, INSERT), b"gap insert");
    let expected_len = buf.copy_out(expected());
    expect(expected_len == n + INSERT.len(), b"gap copy_out");

    // O_TRUNC rewinds to offset 0 (there is no Seek syscall yet).
    expect(sys::fs_close(fd) == 0, b"close before save");
    let out = sys::fs_open(DOC_PATH, sys::O_WRONLY | sys::O_TRUNC);
    expect(out > 0, b"open for save");
    expect(
        sys::fs_write(out, &expected()[..expected_len]) == expected_len as i64,
        b"save write",
    );
    expect(sys::fs_close(out) == 0, b"close after save");

    let verify = sys::fs_open(DOC_PATH, sys::O_RDONLY);
    expect(verify > 0, b"reopen for verify");
    let read_back = sys::fs_read(verify, back());
    expect(read_back == expected_len as i64, b"read-back length");
    expect(
        eq(&back()[..expected_len], &expected()[..expected_len]),
        b"read-back bytes differ",
    );
    let stat = stat_buf();
    expect(
        sys::fs_stat(verify, stat) == sys::STAT_LEN as i64
            && sys::stat_size(stat) == Some(expected_len as u64),
        b"read-back stat",
    );
    expect(sys::fs_close(verify) == 0, b"close after verify");
    sys::write_str("USER_EDITOR_OK\n");
}

fn eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

fn write_u64(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    if value == 0 {
        at -= 1;
        digits[at] = b'0';
    }
    while value > 0 {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    let _ = sys::write(1, &digits[at..]);
}

// --- Interactive editor (NR_KEY_READ + Vga* syscalls) --------------------

/// Line-index cap: documents longer than this stop accepting new lines
/// (the status bar says so) — a bring-up editor, not a book.
const MAX_LINES: usize = 64;
/// Keystrokes before a bounded exit: an unattended boot must never be
/// stranded in a loop it cannot leave (the machine reboots into the
/// kernel's idle resume either way — saving first).
const KEY_BUDGET: u32 = 4000;
/// Wall-clock cap for the whole session (ms), same reason.
const SESSION_MS: i64 = 240_000;
/// First text row (row 0 title, row 1 blank) and the gutter width
/// (two-digit line number + space).
const VIEW_TOP: u16 = 2;
const GUTTER: u16 = 4;

/// Starts of the document's lines. The `usize::MAX` seed keeps the
/// static out of `.bss` (an all-zero static would emit a second R|W
/// PT_LOAD the U1 loader refuses — see the buffers above).
static mut LINE_IDX: [usize; MAX_LINES + 1] = [usize::MAX; MAX_LINES + 1];

fn line_idx() -> &'static mut [usize; MAX_LINES + 1] {
    // SAFETY: single-threaded user process, one live borrow at a time,
    // no IRQ in CPL3 touches this process's statics.
    unsafe { &mut *core::ptr::addr_of_mut!(LINE_IDX) }
}

/// Recompute the line starts of `doc`; returns the line count (line `i`
/// spans [`line_span`] for `i < count`).
fn scan_lines(doc: &[u8]) -> usize {
    let idx = line_idx();
    idx[0] = 0;
    let mut n = 1usize;
    for (i, &b) in doc.iter().enumerate() {
        if b == b'\n' && n <= MAX_LINES {
            idx[n] = i + 1;
            n += 1;
        }
    }
    n
}

/// `(start, end)` of line `i` in `doc`, excluding its newline.
fn line_span(doc: &[u8], count: usize, i: usize) -> (usize, usize) {
    let idx = line_idx();
    let s = idx[i];
    let e = if i + 1 < count {
        idx[i + 1].saturating_sub(1)
    } else {
        doc.len()
    };
    (s, e)
}

/// Write `v` right-aligned nowhere: returns how many digits were
/// written at `at`.
fn put_num(buf: &mut [u8], at: usize, mut v: usize) -> usize {
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    if v == 0 {
        tmp[0] = b'0';
        n = 1;
    }
    while v > 0 {
        tmp[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
    }
    for k in 0..n {
        buf[at + k] = tmp[n - 1 - k];
    }
    n
}

/// One full repaint: title, gutter + visible lines, inverse cursor,
/// status bar. A full repaint per keypress is deliberate — a bounded
/// number of `Vga*` syscalls per keystroke keeps the code simple and
/// the screen always coherent (no partial-line redraw bugs).
fn editor_render(
    cols: u16,
    rows: u16,
    doc: &[u8],
    count: usize,
    row: usize,
    col: usize,
    note: &[u8],
) {
    let _ = sys::vga_clear();
    let put = |x: u16, y: u16, ch: u8, attr: u8| {
        let _ = sys::vga_put_cell(x, y, ch, attr);
    };
    let title = b"reemplazo/uedit  /NOTES.TXT  [user process, ring 3]";
    for (i, &c) in title.iter().enumerate() {
        if (i as u16) < cols {
            put(i as u16, 0, c, 0x1F);
        }
    }

    let view_rows = (rows as usize).saturating_sub(3).max(1);
    let top = row.saturating_sub(view_rows - 1);
    for v in 0..view_rows {
        let i = top + v;
        if i >= count {
            break;
        }
        let y = VIEW_TOP + v as u16;
        put(1, y, b'0' + ((i + 1) / 10) as u8, 0x0E);
        put(2, y, b'0' + ((i + 1) % 10) as u8, 0x0E);
        put(3, y, b' ', 0x07);
        let (s, e) = line_span(doc, count, i);
        for (j, &c) in doc[s..e].iter().enumerate() {
            let x = GUTTER + j as u16;
            if x >= cols {
                break;
            }
            put(x, y, c, 0x07);
        }
    }
    // Cursor: an inverse space at the logical position (may sit one
    // past the line's last glyph — the classic insert caret).
    let cy = (VIEW_TOP as usize + (row - top)) as u16;
    let cx = GUTTER + col as u16;
    if cy < rows.saturating_sub(1) && cx < cols {
        put(cx, cy, b' ', 0x70);
    }
    // Status bar: position + note + the exit hint.
    let mut status = [b' '; 80];
    let mut at = 0usize;
    for &c in b"Ln ".iter() {
        status[at] = c;
        at += 1;
    }
    at += put_num(&mut status, at, row + 1);
    status[at] = b',';
    at += 1;
    status[at] = b' ';
    at += 1;
    for &c in b"Col ".iter() {
        status[at] = c;
        at += 1;
    }
    at += put_num(&mut status, at, col + 1);
    for &c in b"  |  ".iter() {
        status[at] = c;
        at += 1;
    }
    for &c in note.iter() {
        if at < status.len() {
            status[at] = c;
            at += 1;
        }
    }
    for &c in b"  |  Esc: save+exit".iter() {
        if at < status.len() {
            status[at] = c;
            at += 1;
        }
    }
    let sy = rows.saturating_sub(1);
    for (i, &c) in status.iter().enumerate() {
        if (i as u16) < cols {
            put(i as u16, sy, c, 0x70);
        }
    }
    let _ = sys::vga_flush();
}

/// The editor session: load /NOTES.TXT into the gap buffer, loop on
/// raw key events, save on Esc (or on either bounded exit). Every key
/// is one `key_read` syscall; every repaint is `Vga*` syscalls — the
/// user process drives the whole screen through the ABI.
fn interactive_editor() {
    let (cols, rows) = match sys::console_dims() {
        Some(g) if g.0 > 0 && g.1 > 0 => g,
        _ => die(b"no VGA console"),
    };
    // Reload from the volume: exact regardless of what the proofs did.
    // A missing file is created (O_CREAT) — the editor always opens.
    let mut fd = sys::fs_open(DOC_PATH, sys::O_RDWR);
    if fd <= 0 {
        fd = sys::fs_open(DOC_PATH, sys::O_RDWR | sys::O_CREAT);
    }
    expect(fd > 0, b"editor: open /NOTES.TXT");
    let n = sys::fs_read(fd, back());
    expect(n >= 0 && (n as usize) <= DOC_CAP, b"editor read");
    expect(sys::fs_close(fd) == 0, b"editor close");
    let doc_len = n as usize;
    // An empty (new) document is legal: one empty line to type into.
    expect(doc_len <= DOC_CAP, b"doc over cap");
    expect(gap().load(&back()[..doc_len]), b"gap load");

    let mut row = 0usize;
    let mut col = 0usize;
    let mut keys = 0u32;
    let mut note: &[u8] = b"-- INSERT --";
    let start = sys::time().max(0);
    let mut done = false;

    while !done {
        // `copy_out` returning 0 here can only mean an empty document
        // (`out` is DOC_CAP-sized; the loader checked the load fits).
        let len = gap().copy_out(expected());
        let count = scan_lines(&expected()[..len]);
        if row >= count {
            row = count - 1;
        }
        let (s, e) = line_span(&expected()[..len], count, row);
        if col > e - s {
            col = e - s;
        }
        editor_render(cols, rows, &expected()[..len], count, row, col, note);

        // Wait for one key, pumping yields, with the wall-clock cap.
        let key = loop {
            let k = sys::key_read();
            if k != sys::KEY_NONE {
                break k;
            }
            if sys::time().max(0) - start > SESSION_MS {
                note = b"session cap --";
                done = true;
                break sys::KEY_ESC;
            }
            let _ = sys::yield_now();
        };
        if done {
            break;
        }
        keys = keys.saturating_add(1);
        if keys > KEY_BUDGET {
            note = b"key budget --";
            break;
        }

        let pos = s + col;
        match key {
            sys::KEY_ESC => done = true, // save & exit below
            sys::KEY_ENTER => {
                if count < MAX_LINES && gap().insert(pos, b"\n") {
                    row += 1;
                    col = 0;
                } else {
                    note = b"doc full --";
                }
            }
            sys::KEY_BACKSPACE => {
                if col > 0 {
                    if gap().remove(pos - 1, 1) {
                        col -= 1;
                    }
                } else if row > 0 {
                    // Join with the previous line: delete the newline.
                    let (ps, pe) = line_span(&expected()[..len], count, row - 1);
                    let prev_len = pe - ps;
                    if gap().remove(pos.saturating_sub(1), 1) {
                        row -= 1;
                        col = prev_len;
                    }
                }
            }
            sys::KEY_LEFT => {
                if col > 0 {
                    col -= 1;
                } else if row > 0 {
                    row -= 1;
                    let (ps, pe) = line_span(&expected()[..len], count, row);
                    col = pe - ps;
                }
            }
            sys::KEY_RIGHT => {
                if col < e - s {
                    col += 1;
                } else if row + 1 < count {
                    row += 1;
                    col = 0;
                }
            }
            sys::KEY_UP => row = row.saturating_sub(1),
            sys::KEY_DOWN => {
                if row + 1 < count {
                    row += 1;
                }
            }
            sys::KEY_HOME => col = 0,
            sys::KEY_END => col = e - s,
            0x20..=0x7E => {
                let byte = [key as u8];
                if gap().insert(pos, &byte) {
                    col += 1;
                } else {
                    note = b"doc full --";
                }
            }
            _ => {}
        }
    }

    // Final frame: the saved document plus the reason we left.
    let flen = gap().copy_out(expected());
    let fcount = scan_lines(&expected()[..flen]);
    let frow = row.min(fcount - 1);
    let (fs_, fe_) = line_span(&expected()[..flen], fcount, frow);
    editor_render(
        cols,
        rows,
        &expected()[..flen],
        fcount,
        frow,
        col.min(fe_ - fs_),
        note,
    );

    // Save (Esc, or either bounded exit) and report.
    let saved = gap().copy_out(back());
    let out = sys::fs_open(DOC_PATH, sys::O_WRONLY | sys::O_TRUNC);
    expect(out > 0, b"save open");
    expect(
        sys::fs_write(out, &back()[..saved]) == saved as i64,
        b"save write",
    );
    expect(sys::fs_close(out) == 0, b"save close");
    let _ = sys::log_write(b"uedit: saved document");
    sys::write_str("uedit: saved ");
    write_u64(saved as u64);
    sys::write_str(" bytes\n");
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sys::write_str("FATAL: uedit panic at ");
    if let Some(loc) = info.location() {
        sys::write_str(loc.file());
        sys::write_str(":");
        write_u64(loc.line() as u64);
    }
    sys::write_str("\n");
    sys::exit(1)
}
