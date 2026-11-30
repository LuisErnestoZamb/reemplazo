//! Fixed-capacity gap-buffer editor for `/NOTES.TXT`.
//!
//! Saving is explicit on Esc and automatic when the tab manager leaves this
//! tab. Files larger than the document cap open read-only: a later save can
//! therefore never silently truncate bytes that were not loaded.

use userlib as sys;

use crate::util::{ATTR_INVERSE, ATTR_TEXT, ATTR_TITLE, Screen};

const DOC_CAP: usize = 8192;
const MAX_LINES: usize = 160;
const GUTTER: u16 = 5;
const PATH: &[u8] = b"/NOTES.TXT";

struct Gap {
    data: [u8; DOC_CAP],
    gap_start: usize,
    gap_end: usize,
}

impl Gap {
    const fn new() -> Self {
        Self {
            data: [b' '; DOC_CAP],
            gap_start: 0,
            gap_end: DOC_CAP,
        }
    }

    fn len(&self) -> usize {
        self.gap_start + (DOC_CAP - self.gap_end)
    }

    fn load(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() > DOC_CAP {
            return false;
        }
        self.data[..bytes.len()].copy_from_slice(bytes);
        self.gap_start = bytes.len();
        self.gap_end = DOC_CAP;
        true
    }

    fn move_gap(&mut self, pos: usize) -> bool {
        if pos > self.len() {
            return false;
        }
        if pos < self.gap_start {
            let count = self.gap_start - pos;
            self.data
                .copy_within(pos..self.gap_start, self.gap_end - count);
            self.gap_start = pos;
            self.gap_end -= count;
        } else if pos > self.gap_start {
            let count = pos - self.gap_start;
            self.data
                .copy_within(self.gap_end..self.gap_end + count, self.gap_start);
            self.gap_start = pos;
            self.gap_end += count;
        }
        true
    }

    fn insert(&mut self, pos: usize, bytes: &[u8]) -> bool {
        if pos > self.len() || bytes.len() > DOC_CAP.saturating_sub(self.len()) {
            return false;
        }
        if !self.move_gap(pos) {
            return false;
        }
        self.data[pos..pos + bytes.len()].copy_from_slice(bytes);
        self.gap_start += bytes.len();
        true
    }

    fn remove(&mut self, pos: usize, count: usize) -> bool {
        if pos > self.len() || count > self.len() - pos {
            return false;
        }
        if count == 0 {
            return true;
        }
        if !self.move_gap(pos + count) {
            return false;
        }
        self.gap_start -= count;
        true
    }

    fn copy_out(&self, out: &mut [u8]) -> Option<usize> {
        let len = self.len();
        if out.len() < len {
            return None;
        }
        out[..self.gap_start].copy_from_slice(&self.data[..self.gap_start]);
        out[self.gap_start..len].copy_from_slice(&self.data[self.gap_end..]);
        Some(len)
    }
}

pub struct Editor {
    gap: Gap,
    cursor: usize,
    top: usize,
    left: usize,
    view_height: usize,
    loaded: bool,
    read_only: bool,
    dirty: bool,
    note: &'static [u8],
}

impl Editor {
    const fn new() -> Self {
        Self {
            gap: Gap::new(),
            cursor: 0,
            top: 0,
            left: 0,
            view_height: 1,
            loaded: false,
            read_only: false,
            dirty: false,
            note: b"cargando /NOTES.TXT",
        }
    }

    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let mut fd = sys::fs_open(PATH, sys::O_RDWR);
        if fd <= 0 {
            fd = sys::fs_open(PATH, sys::O_RDWR | sys::O_CREAT);
        }
        if fd <= 0 {
            self.note = b"no se pudo abrir /NOTES.TXT";
            self.read_only = true;
            return;
        }

        let mut stat = [b' '; sys::STAT_LEN];
        if sys::fs_stat(fd, &mut stat) == sys::STAT_LEN as i64
            && sys::stat_size(&stat).is_some_and(|size| size > DOC_CAP as u64)
        {
            self.note = b"archivo > 8 KiB: solo lectura";
            self.read_only = true;
        }

        let scratch = scratch();
        let mut total = 0usize;
        let mut failed = false;
        while total < DOC_CAP {
            match sys::fs_read(fd, &mut scratch[total..]) {
                n if n > 0 && n as usize <= DOC_CAP - total => total += n as usize,
                0 => break,
                _ => {
                    failed = true;
                    break;
                }
            }
        }
        let _ = sys::fs_close(fd);
        if failed {
            self.note = b"error leyendo /NOTES.TXT";
            self.read_only = true;
            return;
        }
        if !self.gap.load(&scratch[..total]) {
            self.note = b"documento no cabe";
            self.read_only = true;
            return;
        }
        self.cursor = 0;
        self.top = 0;
        self.left = 0;
        if !self.read_only {
            self.note = b"-- INSERT --";
        }
    }

    fn readback_matches(&self, expected: &[u8]) -> bool {
        let fd = sys::fs_open(PATH, sys::O_RDONLY);
        if fd <= 0 {
            return false;
        }
        let mut offset = 0usize;
        let mut chunk = [0u8; 512];
        let mut ok = true;
        while offset < expected.len() {
            let take = chunk.len().min(expected.len() - offset);
            match sys::fs_read(fd, &mut chunk[..take]) {
                n if n > 0 && n as usize <= take => {
                    let count = n as usize;
                    if chunk[..count] != expected[offset..offset + count] {
                        ok = false;
                        break;
                    }
                    offset += count;
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let mut extra = [0u8; 1];
            ok = sys::fs_read(fd, &mut extra) == 0;
        }
        if sys::fs_close(fd) != 0 {
            ok = false;
        }
        ok && offset == expected.len()
    }

    fn save(&mut self) {
        if !self.loaded || self.read_only || !self.dirty {
            return;
        }
        let out = scratch();
        let Some(len) = self.gap.copy_out(out) else {
            self.note = b"error interno al guardar";
            return;
        };
        let fd = sys::fs_open(PATH, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC);
        if fd <= 0 {
            self.note = b"error abriendo archivo para guardar";
            return;
        }
        let mut written = 0usize;
        let mut ok = true;
        while written < len {
            match sys::fs_write(fd, &out[written..len]) {
                n if n > 0 && n as usize <= len - written => written += n as usize,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if sys::fs_close(fd) != 0 {
            ok = false;
        }
        if ok {
            ok = self.readback_matches(&out[..len]);
        }
        if ok {
            self.dirty = false;
            self.note = b"guardado y releido /NOTES.TXT";
            // Emitted only after a fresh open and byte-exact readback. The
            // next tab render repairs the serial mirror's VGA writes.
            sys::write_str("desktop: saved /NOTES.TXT readback=ok\n");
        } else {
            self.note = b"error al guardar o releer /NOTES.TXT";
        }
    }

    fn handle_key(&mut self, key: i64) {
        self.load();
        if key == sys::KEY_ESC {
            self.save();
            return;
        }
        if self.read_only
            && !matches!(
                key,
                sys::KEY_UP
                    | sys::KEY_DOWN
                    | sys::KEY_LEFT
                    | sys::KEY_RIGHT
                    | sys::KEY_HOME
                    | sys::KEY_END
                    | sys::KEY_PGUP
                    | sys::KEY_PGDN
            )
        {
            self.note = b"solo lectura";
            return;
        }

        let doc = scratch();
        let Some(len) = self.gap.copy_out(doc) else {
            return;
        };
        self.cursor = self.cursor.min(len);
        let count = scan_lines(&doc[..len]);
        let row = cursor_row(&doc[..len], count, self.cursor);
        let (start, end) = line_span(&doc[..len], count, row);
        let col = self.cursor.saturating_sub(start).min(end - start);

        match key {
            sys::KEY_ENTER => {
                if count >= MAX_LINES {
                    self.note = b"limite de lineas alcanzado";
                } else if self.gap.insert(self.cursor, b"\n") {
                    self.cursor += 1;
                    self.dirty = true;
                } else {
                    self.note = b"documento lleno";
                }
            }
            sys::KEY_BACKSPACE => {
                if self.cursor > 0 && self.gap.remove(self.cursor - 1, 1) {
                    self.cursor -= 1;
                    self.dirty = true;
                }
            }
            sys::KEY_DELETE => {
                if self.cursor < len && self.gap.remove(self.cursor, 1) {
                    self.dirty = true;
                }
            }
            sys::KEY_LEFT => self.cursor = self.cursor.saturating_sub(1),
            sys::KEY_RIGHT => self.cursor = (self.cursor + 1).min(len),
            sys::KEY_HOME => self.cursor = start,
            sys::KEY_END => self.cursor = end,
            sys::KEY_UP => {
                if row > 0 {
                    let (target_start, target_end) = line_span(&doc[..len], count, row - 1);
                    self.cursor = target_start + col.min(target_end - target_start);
                }
            }
            sys::KEY_DOWN => {
                if row + 1 < count {
                    let (target_start, target_end) = line_span(&doc[..len], count, row + 1);
                    self.cursor = target_start + col.min(target_end - target_start);
                }
            }
            sys::KEY_PGUP => {
                let target = row.saturating_sub(self.view_height.max(1));
                let (target_start, target_end) = line_span(&doc[..len], count, target);
                self.cursor = target_start + col.min(target_end - target_start);
            }
            sys::KEY_PGDN => {
                let target = (row + self.view_height.max(1)).min(count - 1);
                let (target_start, target_end) = line_span(&doc[..len], count, target);
                self.cursor = target_start + col.min(target_end - target_start);
            }
            0x20..=0x7e => {
                let byte = [key as u8];
                if self.gap.insert(self.cursor, &byte) {
                    self.cursor += 1;
                    self.dirty = true;
                } else {
                    self.note = b"documento lleno";
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, screen: &Screen) {
        self.load();
        let doc = scratch();
        let Some(len) = self.gap.copy_out(doc) else {
            return;
        };
        self.cursor = self.cursor.min(len);
        let count = scan_lines(&doc[..len]);
        let row = cursor_row(&doc[..len], count, self.cursor);
        let (start, end) = line_span(&doc[..len], count, row);
        let col = self.cursor.saturating_sub(start).min(end - start);

        let height = (screen.rows as usize).saturating_sub(2).max(1);
        let width = (screen.cols as usize)
            .saturating_sub(GUTTER as usize)
            .max(1);
        self.view_height = height;
        if row < self.top {
            self.top = row;
        } else if row >= self.top + height {
            self.top = row + 1 - height;
        }
        if col < self.left {
            self.left = col;
        } else if col >= self.left + width {
            self.left = col + 1 - width;
        }

        for visible in 0..height {
            let y = 1 + visible as u16;
            screen.row(y, ATTR_TEXT);
            let line = self.top + visible;
            if line >= count {
                continue;
            }
            let number = line + 1;
            let mut digits = [b' '; 3];
            digits[0] = b'0' + ((number / 100) % 10) as u8;
            digits[1] = b'0' + ((number / 10) % 10) as u8;
            digits[2] = b'0' + (number % 10) as u8;
            screen.text(0, y, &digits, ATTR_TITLE);
            screen.text(3, y, b" |", ATTR_TITLE);
            let (line_start, line_end) = line_span(&doc[..len], count, line);
            let line_len = line_end - line_start;
            if self.left < line_len {
                let take = width.min(line_len - self.left);
                screen.text(
                    GUTTER,
                    y,
                    &doc[line_start + self.left..line_start + self.left + take],
                    ATTR_TEXT,
                );
            }
        }

        if row >= self.top && row < self.top + height && col >= self.left && col < self.left + width
        {
            let x = GUTTER + (col - self.left) as u16;
            let y = 1 + (row - self.top) as u16;
            let glyph = if self.cursor < end {
                doc[self.cursor]
            } else {
                b' '
            };
            screen.cell(x, y, glyph, ATTR_INVERSE);
        }

        let status_y = screen.rows.saturating_sub(1);
        screen.row(status_y, ATTR_INVERSE);
        let mut x = screen.text(0, status_y, b" Ln ", ATTR_INVERSE);
        x = screen.number(x, status_y, (row + 1) as u64, ATTR_INVERSE);
        x = screen.text(x, status_y, b", Col ", ATTR_INVERSE);
        x = screen.number(x, status_y, (col + 1) as u64, ATTR_INVERSE);
        x = screen.text(x, status_y, b" | ", ATTR_INVERSE);
        x = screen.text(x, status_y, self.note, ATTR_INVERSE);
        let _ = screen.text(x, status_y, b" | Esc guarda", ATTR_INVERSE);
    }
}

static mut EDITOR: Editor = Editor::new();
static mut SCRATCH: [u8; DOC_CAP] = [b' '; DOC_CAP];
static mut LINE_START: [usize; MAX_LINES + 1] = [usize::MAX; MAX_LINES + 1];

fn editor() -> &'static mut Editor {
    // SAFETY: this ring-3 process is single-threaded and has one live borrow
    // of each static at a time. Syscalls never retain user references.
    unsafe { &mut *core::ptr::addr_of_mut!(EDITOR) }
}

fn scratch() -> &'static mut [u8; DOC_CAP] {
    // SAFETY: see `editor()`; the gap copy and subsequent read are sequential.
    unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) }
}

fn line_start() -> &'static mut [usize; MAX_LINES + 1] {
    // SAFETY: see `editor()`; this index is rebuilt before every use.
    unsafe { &mut *core::ptr::addr_of_mut!(LINE_START) }
}

fn scan_lines(doc: &[u8]) -> usize {
    let index = line_start();
    index[0] = 0;
    let mut count = 1usize;
    for (at, byte) in doc.iter().enumerate() {
        if *byte == b'\n' && count <= MAX_LINES {
            index[count] = at + 1;
            count += 1;
        }
    }
    count
}

fn line_span(doc: &[u8], count: usize, line: usize) -> (usize, usize) {
    let index = line_start();
    let start = index[line];
    let end = if line + 1 < count {
        index[line + 1].saturating_sub(1)
    } else {
        doc.len()
    };
    (start, end)
}

fn cursor_row(doc: &[u8], count: usize, cursor: usize) -> usize {
    let index = line_start();
    let mut row = 0usize;
    for line in 0..count {
        if index[line] <= cursor {
            row = line;
        } else {
            break;
        }
    }
    let _ = doc;
    row.min(count - 1)
}

pub fn init() {
    editor().load();
}

pub fn render(screen: &Screen) {
    editor().render(screen);
}

pub fn handle_key(key: i64) {
    editor().handle_key(key);
}

pub fn save() {
    editor().save();
}

pub fn document_len() -> usize {
    editor().gap.len()
}

pub fn tab_digits() -> bool {
    editor().gap.len() == 0
}
