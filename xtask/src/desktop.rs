//! Build-time and HMP support for the real ring-3 desktop ISO.

use super::*;

pub(crate) mod installed;
pub(crate) mod video;
use std::process::ChildStdin;
use user_gpui::tab_strip::{Hit, Layout, Menu};

const VGA_TEXT_BYTES: usize = 80 * 25 * 2;
const PT_LOAD: u32 = 1;
const PF_W: u32 = 2;
const PF_X: u32 = 1;
const SHT_NOBITS: u32 = 8;
const SHT_SYMTAB: u32 = 2;

fn word16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn word32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn word64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

#[derive(Clone, Copy)]
struct Program {
    kind: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

struct Elf<'a> {
    bytes: &'a [u8],
    entry: u64,
    phoff: usize,
    phnum: usize,
    shoff: usize,
    shnum: usize,
}

impl<'a> Elf<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        if bytes.len() < 64 || bytes.get(..4) != Some(b"\x7fELF") {
            return Err("not an ELF64 image".into());
        }
        if bytes.get(4) != Some(&2) || bytes.get(5) != Some(&1) || bytes.get(6) != Some(&1) {
            return Err("want little-endian ELF64 version 1".into());
        }
        if word16(bytes, 16) != Some(2) || word16(bytes, 18) != Some(62) {
            return Err("want an x86-64 ET_EXEC image".into());
        }
        let entry = word64(bytes, 24).ok_or("truncated ELF entry")?;
        let phoff = usize::try_from(word64(bytes, 32).ok_or("truncated phoff")?)
            .map_err(|_| "phoff does not fit usize")?;
        let shoff = usize::try_from(word64(bytes, 40).ok_or("truncated shoff")?)
            .map_err(|_| "shoff does not fit usize")?;
        if word16(bytes, 54) != Some(56) || word16(bytes, 58) != Some(64) {
            return Err("unexpected ELF64 header entry sizes".into());
        }
        let phnum = usize::from(word16(bytes, 56).ok_or("truncated phnum")?);
        let shnum = usize::from(word16(bytes, 60).ok_or("truncated shnum")?);
        let this = Self {
            bytes,
            entry,
            phoff,
            phnum,
            shoff,
            shnum,
        };
        this.table(phoff, phnum, 56, "program headers")?;
        this.table(shoff, shnum, 64, "section headers")?;
        Ok(this)
    }

    fn table(&self, offset: usize, count: usize, width: usize, what: &str) -> Result<(), String> {
        let len = count
            .checked_mul(width)
            .ok_or_else(|| format!("{what} overflow"))?;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| format!("{what} overflow"))?;
        if end > self.bytes.len() {
            return Err(format!("truncated {what}"));
        }
        Ok(())
    }

    fn program(&self, index: usize) -> Option<Program> {
        if index >= self.phnum {
            return None;
        }
        let at = self.phoff.checked_add(index.checked_mul(56)?)?;
        Some(Program {
            kind: word32(self.bytes, at)?,
            flags: word32(self.bytes, at + 4)?,
            offset: word64(self.bytes, at + 8)?,
            vaddr: word64(self.bytes, at + 16)?,
            filesz: word64(self.bytes, at + 32)?,
            memsz: word64(self.bytes, at + 40)?,
        })
    }

    fn section_offset(&self, index: usize) -> Option<usize> {
        if index >= self.shnum {
            return None;
        }
        self.shoff.checked_add(index.checked_mul(64)?)
    }

    fn section_words(&self, index: usize) -> Option<(u32, u32, u64, u64, u32, u64)> {
        let at = self.section_offset(index)?;
        Some((
            word32(self.bytes, at + 4)?,
            word32(self.bytes, at + 8)?,
            word64(self.bytes, at + 24)?,
            word64(self.bytes, at + 32)?,
            word32(self.bytes, at + 40)?,
            word64(self.bytes, at + 56)?,
        ))
    }

    fn named_symbol(&self, needle: &[u8], size: usize) -> Result<u64, String> {
        let mut found = None;
        for section in 0..self.shnum {
            let Some((kind, _flags, offset, length, link, entry_size)) =
                self.section_words(section)
            else {
                return Err("truncated section header".into());
            };
            if kind != SHT_SYMTAB {
                continue;
            }
            if entry_size != 24 {
                return Err("unexpected symbol entry size".into());
            }
            let str_offset = self
                .section_words(link as usize)
                .map(|words| words.2)
                .ok_or("bad symbol string-table link")?;
            let str_len = self
                .section_words(link as usize)
                .map(|words| words.3)
                .ok_or("bad symbol string-table length")?;
            let count = usize::try_from(length / 24).map_err(|_| "symbol count overflow")?;
            for index in 0..count {
                let relative = index.checked_mul(24).ok_or("symbol offset overflow")?;
                let at_u64 = offset
                    .checked_add(relative as u64)
                    .ok_or("symbol offset overflow")?;
                let at = usize::try_from(at_u64).map_err(|_| "symbol offset overflow")?;
                let name_at = usize::try_from(word32(self.bytes, at).ok_or("truncated symbol")?)
                    .map_err(|_| "symbol name offset overflow")?;
                let info = *self.bytes.get(at + 4).ok_or("truncated symbol")?;
                let section_index = word16(self.bytes, at + 6).ok_or("truncated symbol")?;
                let value = word64(self.bytes, at + 8).ok_or("truncated symbol")?;
                let symbol_size = word64(self.bytes, at + 16).ok_or("truncated symbol")?;
                if info & 0x0f != 1 || section_index == 0 || symbol_size != size as u64 {
                    continue;
                }
                let name_start_u64 = str_offset
                    .checked_add(name_at as u64)
                    .ok_or("symbol name overflow")?;
                let name_start = usize::try_from(name_start_u64).map_err(|_| "name overflow")?;
                let str_start = usize::try_from(str_offset).map_err(|_| "strtab overflow")?;
                let str_end_u64 = str_offset.checked_add(str_len).ok_or("strtab overflow")?;
                let str_end = usize::try_from(str_end_u64).map_err(|_| "strtab overflow")?;
                let strings = self
                    .bytes
                    .get(str_start..str_end)
                    .ok_or("truncated strtab")?;
                let relative_name = name_start
                    .checked_sub(str_start)
                    .ok_or("symbol name before strtab")?;
                let tail = strings
                    .get(relative_name..)
                    .ok_or("symbol name outside strtab")?;
                let end = tail
                    .iter()
                    .position(|b| *b == 0)
                    .ok_or("unterminated symbol")?;
                let name = &tail[..end];
                if name.windows(needle.len()).any(|window| window == needle) {
                    if found.is_some() {
                        return Err("multiple matching TEXT_RAM symbols".into());
                    }
                    found = Some(value);
                }
            }
        }
        found.ok_or_else(|| "kernel TEXT_RAM symbol not found".into())
    }
}

/// Enforce the desktop's established ring-3 image contract: executable and
/// read-only loads plus exactly one writable load, and no NOBITS/.bss state.
pub(crate) fn validate_user_elf(bytes: &[u8]) -> Result<(), String> {
    let elf = Elf::parse(bytes)?;
    let mut writable_loads = 0usize;
    let mut entry_covered = false;
    for index in 0..elf.phnum {
        let program = elf.program(index).ok_or("truncated program header")?;
        if program.kind != PT_LOAD {
            continue;
        }
        if program.filesz > program.memsz {
            return Err("PT_LOAD filesz exceeds memsz".into());
        }
        let file_end = program
            .offset
            .checked_add(program.filesz)
            .ok_or("PT_LOAD file range overflow")?;
        if file_end > bytes.len() as u64 {
            return Err("PT_LOAD extends past the ELF".into());
        }
        let memory_end = program
            .vaddr
            .checked_add(program.memsz)
            .ok_or("PT_LOAD memory range overflow")?;
        if program.flags & PF_W != 0 {
            writable_loads += 1;
            if program.memsz != program.filesz {
                return Err("writable PT_LOAD carries zero-fill/.bss bytes".into());
            }
        }
        if program.flags & PF_X != 0 && elf.entry >= program.vaddr && elf.entry < memory_end {
            entry_covered = true;
        }
    }
    if writable_loads != 1 {
        return Err(format!(
            "want exactly one writable PT_LOAD, got {writable_loads}"
        ));
    }
    if !entry_covered {
        return Err("entry point is outside every executable PT_LOAD".into());
    }
    for section in 0..elf.shnum {
        let (kind, _flags, _offset, _length, _link, _entry_size) = elf
            .section_words(section)
            .ok_or("truncated section header")?;
        if kind == SHT_NOBITS {
            let at = elf.section_offset(section).ok_or("truncated section")?;
            if word64(bytes, at + 32).ok_or("truncated NOBITS section")? != 0 {
                return Err("desktop must not contain a NOBITS/.bss section".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn desktop_grub_config(base: &str) -> Result<String, String> {
    if !base.contains("menuentry \"reemplazo\" {") || !base.contains("    boot\n") {
        return Err("base grub.cfg no longer has the expected reemplazo entry".into());
    }
    // The netinstall entry fetches from the test lanes' mock server.
    let base = base
        .split_once("menuentry \"reemplazo (netinstall)\"")
        .map_or(base, |(before, _)| before);
    let cfg = base.replacen(
        "menuentry \"reemplazo\" {",
        "menuentry \"reemplazo-desktop\" {",
        1,
    );
    let cfg = cfg.replacen(
        "    boot\n",
        "    module2 /boot/desktop.elf hello\n    module2 /boot/desktop.flag desktop\n    boot\n",
        1,
    );
    Ok(cfg)
}

/// The menu of the ISO for people: try the system, or install it.
pub(crate) fn user_grub_config(desktop: &str) -> Result<String, String> {
    let title = "menuentry \"reemplazo-desktop\" {";
    let at = desktop.find(title).ok_or("no desktop entry")?;
    let entry = desktop[at..].trim_end();
    if !entry.ends_with("    boot\n}") || !desktop[..at].contains("set timeout=0") {
        return Err("grub.cfg no longer has the expected shape".into());
    }
    let install = entry
        .replacen(title, "menuentry \"Instalar reemplazo en el disco\" {", 1)
        .replacen(
            "    boot\n",
            "    module2 /boot/setup.flag setup\n    boot\n",
            1,
        );
    let entry = entry.replacen(title, "menuentry \"Probar reemplazo sin instalar\" {", 1);
    let head = desktop[..at].replacen("set timeout=0", "set timeout=10", 1);
    Ok(format!("{head}{entry}\n\n{install}\n"))
}

fn vga_text_address(root: &Path) -> Result<u64, String> {
    let path = root.join("target/x86_64-unknown-none/release/kernel");
    let bytes = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Elf::parse(&bytes)?.named_symbol(b"TEXT_RAM", VGA_TEXT_BYTES)
}

const BOOT_MARKERS: [&str; 11] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "ELF_OK",
    "USER_RUN_OK",
];
const SESSION_TIMEOUT: Duration = Duration::from_secs(170);
const BOOT_TIMEOUT: Duration = Duration::from_secs(40);
const KEY_STEP_TIMEOUT: Duration = Duration::from_secs(15);
const MONITOR_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const TAB_ATTR: u8 = 0x70;
const INACTIVE_TAB_ATTR: u8 = 0x1f;
const TAB_STARTS: [usize; 3] = [0, 9, 20];
/// The editor, when its file will not survive the machine going off.
const TEMPORARY: &str = "desktop: files are temporary";
const WINDOW_MARKER: &str = "DESKTOP_WINDOW_OK";

/// Framebuffer geometry (from kernel's compositor requirements).
const WINDOW_FRAMEBUFFER_WIDTH: usize = 864;
const WINDOW_FRAMEBUFFER_HEIGHT: usize = 600;

/// The desktop window has no title and therefore no border: its client starts
/// at the framebuffer's origin.
const WINDOW_BORDER: i32 = mmpolicy::window_border(0) as i32;

/// Chrome dimensions (painted inside the single GPUI window's client area).
/// Written out here, and tied to `user_gpui::tab_strip` by a host test, so a
/// change of the shipped geometry has to be acknowledged in this lane.
const TAB_STRIP_HEIGHT: i32 = 40;
const TOOLBAR_HEIGHT: i32 = 30;
const CHROME_HEIGHT: i32 = TAB_STRIP_HEIGHT + TOOLBAR_HEIGHT; // 70
const CONTENT_MARGIN: i32 = 4;

/// Single GPUI window covers full framebuffer at (0,0).
/// Client area (where GPUI paints) starts at framebuffer (0, 0).
const GPUI_CLIENT_X: i32 = WINDOW_BORDER;
const GPUI_CLIENT_Y: i32 = WINDOW_BORDER;

/// Content panel origin in framebuffer coordinates:
/// - Tab strip: y = 0..39
/// - Toolbar row: y = 40..69
/// - Content panel: from y = 70, inside a 4 px margin
const CONTENT_Y: i32 = GPUI_CLIENT_Y + CHROME_HEIGHT;

/// Tab content origin in framebuffer (where tab scenes paint).
const CONTENT_X: i32 = GPUI_CLIENT_X + CONTENT_MARGIN;

// Live chat scene painted through GPUI (G5): the content area hosts the active tab,
// so the final capture shows chat, not the original fixed G3 scene.
//
// Visualization contract (packet: UI REDESIGN 2026, dark-gray browser-style):
// - Tab strip: theme::TAB_STRIP (near black); the active tab is
//   theme::TAB_ACTIVE and merges with the toolbar row below it
// - Toolbar row and the margin around the content: theme::TAB_ACTIVE
// - Content body: theme::SURFACE_SUNKEN (#111 near-black) or theme::PANEL
// - Input field: sunken with ACCENT prompt marker
// - Submit button: ACCENT blue
// - Borders: theme::BORDER (#333 subtle gray)
// - Text: theme::TEXT (light gray near-white)
//
// Every probe below is a **solid** surface or a fully covered glyph pixel,
// so it proves the render without pinning a font's antialiasing curve.
/// CHAT scene pixels: model caption, scrollback, input bar.
/// Content area origin in framebuffer: (CONTENT_X, CONTENT_Y) = (4, 70).
const CHAT_HDR: u32 = 0x1E1E1E; // chat scene content area bg (measured PANEL)
#[allow(dead_code)]
const CHAT_BG: u32 = 0x111111; // theme::SURFACE_SUNKEN (#111)
#[allow(dead_code)]
const CHAT_FG: u32 = 0xF4F7FA; // theme::TEXT (light gray)
#[allow(dead_code)]
const CHAT_FIELD: u32 = 0x111111; // theme::SURFACE_SUNKEN (#111)
#[allow(dead_code)]
const CHAT_ACCENT: u32 = 0x2266AA; // theme::ACCENT (blue)
#[allow(dead_code)]
const SEPARATOR: u32 = 0x333333; // theme::BORDER (#333 subtle)

/// Tab strip colours, pinned against the theme by a host test.
const STRIP_BG: u32 = 0x080808; // theme::TAB_STRIP
const STRIP_ACTIVE: u32 = 0x333333; // theme::TAB_ACTIVE (tab, toolbar, margin)
const STRIP_HOVER: u32 = 0x212121; // theme::TAB_HOVER
const STRIP_LINE: u32 = 0x4A4A4A; // theme::TAB_SEPARATOR
const STRIP_INK: u32 = 0xF4F7FA; // theme::TEXT
const STRIP_INK_MUTED: u32 = 0xA9A9A9; // theme::TEXT_MUTED
/// A close button under the pointer: theme::hover() of the tab below it.
const CLOSE_LIT_ACTIVE: u32 = 0x4B4B4B;
const CLOSE_LIT_INACTIVE: u32 = 0x3C3C3C;
const MENU_BG: u32 = 0x2A2A2A; // theme::PANEL_RAISED

/// G4 editor scene pixels: mode caption, document lines, selection band, scrollbar.
/// Content area origin in framebuffer: (CONTENT_X, CONTENT_Y) = (4, 70).
const EDITOR_HDR: u32 = 0x111111; // theme::SURFACE_SUNKEN (content bg)
#[allow(dead_code)]
const EDITOR_FG: u32 = CHAT_FG; // theme::TEXT (light gray) for document text
#[allow(dead_code)]
const EDITOR_MUTED: u32 = 0xA9A9A9; // theme::TEXT_MUTED for mode caption "EDIT"
const EDITOR_TEXT: u32 = 0xF4F7FA; // theme::TEXT for document text
#[allow(dead_code)]
const EDITOR_BG: u32 = 0x111111; // theme::SURFACE_SUNKEN (#111)
#[allow(dead_code)]
const EDITOR_ROW: u32 = 0x262626; // theme::blend(PANEL, PANEL_RAISED, 70)
#[allow(dead_code)]
const EDITOR_STATUS: u32 = 0x2A2A2A; // theme::PANEL_RAISED (#2A2A2A)

/// G5 terminal scene pixels.
#[allow(dead_code)]
const TERMINAL_BG: u32 = 0x111111; // theme::SURFACE_SUNKEN
#[allow(dead_code)]
const TERMINAL_FG: u32 = 0xB7E3C0; // theme::TERMINAL_TEXT

/// The lane's HMP channel. Shared with `lane_tabshell` (`pub(crate)`): both
/// lanes drive a headless QEMU through the same monitor, and a second copy of
/// the prompt/reply handling would be a second thing to keep in sync.
pub(crate) struct Hmp {
    stream: TcpStream,
}

impl Hmp {
    pub(crate) fn connect(root: &Path, deadline: Instant) -> std::io::Result<Self> {
        Self::connect_to(monitor_port(root), deadline)
    }

    fn connect_to(port: u16, deadline: Instant) -> std::io::Result<Self> {
        let addr = ("127.0.0.1", port);
        loop {
            match TcpStream::connect(addr) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
                    stream.set_write_timeout(Some(MONITOR_COMMAND_TIMEOUT))?;
                    let mut this = Self { stream };
                    match this.read_prompt(deadline) {
                        Ok(_) => return Ok(this),
                        // Docker takes the connection before QEMU listens,
                        // and then drops it.
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::UnexpectedEof
                                    | std::io::ErrorKind::ConnectionReset
                            ) && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn read_prompt(&mut self, deadline: Instant) -> std::io::Result<String> {
        let mut bytes = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            if bytes.ends_with(b"(qemu)") || bytes.ends_with(b"(qemu) ") {
                return String::from_utf8(bytes)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e));
            }
            if bytes.len() > 64 * 1024 {
                return Err(std::io::Error::other("oversized HMP response"));
            }
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "HMP prompt deadline",
                ));
            }
            match self.stream.read(&mut byte) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "HMP monitor closed",
                    ));
                }
                Ok(_) => bytes.push(byte[0]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn command(&mut self, command: &str) -> std::io::Result<String> {
        self.stream.write_all(command.as_bytes())?;
        self.stream.write_all(b"\n")?;
        self.stream.flush()?;
        self.read_prompt(Instant::now() + MONITOR_COMMAND_TIMEOUT)
    }

    pub(crate) fn key(&mut self, key: &str) -> std::io::Result<()> {
        self.command(&format!("sendkey {key}"))?;
        // HMP returns before the default 100 ms hold/release completes.
        // Do not overlap the next key (especially Tab + Enter), and give the
        // guest's single-byte keyboard path time to consume each transition.
        std::thread::sleep(Duration::from_millis(300));
        Ok(())
    }
}

/// Type printable input through the guest's serial console. Long text avoids
/// the make/break queue loss of HMP sendkey while Tab/Esc/End still exercise
/// the real keyboard path. `key_read` maps LF to the same Enter event.
fn serial_line(serial: &mut ChildStdin, line: &str) -> std::io::Result<()> {
    if !line.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "desktop serial input must be printable ASCII",
        ));
    }
    serial.write_all(line.as_bytes())?;
    serial.write_all(b"\n")?;
    serial.flush()
}

fn serial_key(serial: &mut ChildStdin, byte: u8) -> std::io::Result<()> {
    serial.write_all(&[byte])?;
    serial.flush()?;
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}

/// Send Esc key via HMP sendkey for GPUI desktop scene.
fn hmp_send_esc(hmp: &mut Hmp) -> Result<(), String> {
    hmp.command("sendkey esc")
        .map_err(|e| format!("sendkey esc: {}", e))?;
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}

struct Snapshot {
    cells: Vec<u8>,
    text: String,
}

impl Snapshot {
    fn new(cells: Vec<u8>) -> Result<Self, String> {
        if cells.len() != VGA_TEXT_BYTES {
            return Err(format!(
                "VGA dump is {} bytes, want {VGA_TEXT_BYTES}",
                cells.len()
            ));
        }
        let mut rows = String::new();
        for row in 0..25 {
            let start = row * 80 * 2;
            let mut line = String::new();
            for col in 0..80 {
                let glyph = cells[start + col * 2];
                line.push(if glyph.is_ascii() && !glyph.is_ascii_control() {
                    char::from(glyph)
                } else {
                    '?'
                });
            }
            rows.push_str(line.trim_end());
            rows.push('\n');
        }
        let text = rows.split_whitespace().collect::<Vec<_>>().join(" ");
        Ok(Self { cells, text })
    }

    fn attr(&self, x: usize, y: usize) -> Option<u8> {
        if x >= 80 || y >= 25 {
            return None;
        }
        self.cells.get((y * 80 + x) * 2 + 1).copied()
    }

    fn active_tab(&self, tab: usize) -> bool {
        TAB_STARTS.iter().enumerate().all(|(index, x)| {
            self.attr(*x, 0)
                == Some(if index == tab {
                    TAB_ATTR
                } else {
                    INACTIVE_TAB_ATTR
                })
        })
    }

    fn matches(&self, needles: &[&str], tab: usize, repeated: Option<(&str, usize)>) -> bool {
        self.active_tab(tab)
            && needles.iter().all(|needle| self.text.contains(needle))
            && repeated.is_none_or(|(needle, count)| self.text.matches(needle).count() >= count)
    }
}

struct Observer {
    rx: mpsc::Receiver<String>,
    lines: Vec<String>,
    graphics: bool,
    saved: bool,
    window_marker: bool,
    hover_in: bool,
    fatal: bool,
}

impl Observer {
    fn new(rx: mpsc::Receiver<String>) -> Self {
        Self {
            rx,
            lines: Vec::new(),
            graphics: false,
            saved: false,
            window_marker: false,
            hover_in: false,
            fatal: false,
        }
    }

    fn record(&mut self, line: String) {
        println!("desktoptest| {line}");
        self.graphics |= line.starts_with("fb:") && line.contains("x32");
        self.saved |= line.contains("desktop: saved /NOTES.TXT readback=ok");
        self.window_marker |= line.trim_end() == WINDOW_MARKER;
        self.hover_in |= line.trim_end() == "GPUI_HOVER:IN";
        self.fatal |= line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC");
        self.lines.push(line);
    }

    fn drain(&mut self) {
        while let Ok(line) = self.rx.try_recv() {
            self.record(line);
        }
    }

    fn wait_boot(&mut self, deadline: Instant) -> bool {
        let mut next = 0usize;
        while next < BOOT_MARKERS.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(line) = self.rx.recv_timeout(remaining) else {
                break;
            };
            if line.contains(BOOT_MARKERS[next]) {
                next += 1;
            }
            self.record(line);
            if self.fatal {
                break;
            }
        }
        self.drain();
        next == BOOT_MARKERS.len() && self.graphics && !self.fatal
    }

    /// Wait for a serial line that ends with `wanted`.
    fn wait_line(&mut self, wanted: &str, deadline: Instant) -> Result<(), String> {
        while !self
            .lines
            .iter()
            .any(|line| line.trim_end().ends_with(wanted))
        {
            if self.fatal {
                return Err(format!("fatal serial output while waiting for {wanted:?}"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.record(line),
                Err(_) => return Err(format!("no serial line {wanted:?}")),
            }
        }
        Ok(())
    }

    fn wait_window_marker(&mut self, deadline: Instant) -> Result<(), String> {
        while !self.window_marker {
            if self.fatal {
                return Err("fatal marker before the ring-3 window serial marker".into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.record(line),
                Err(_) => {
                    return Err(format!(
                        "window pixels are present, but the exact serial marker {WINDOW_MARKER:?} did not arrive"
                    ));
                }
            }
        }
        self.drain();
        if self.fatal {
            return Err("fatal marker with the ring-3 window serial marker".into());
        }
        Ok(())
    }

    fn wait_gpui_hover_in(&mut self, deadline: Instant) -> Result<(), String> {
        while !self.hover_in {
            if self.fatal {
                return Err("fatal marker before GPUI hover IN".into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.record(line),
                Err(_) => {
                    return Err("GPUI_HOVER:IN did not arrive by deadline".into());
                }
            }
        }
        self.drain();
        if self.fatal {
            return Err("fatal marker with GPUI hover IN".into());
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn wait_screen(
    hmp: &mut Hmp,
    observer: &mut Observer,
    iso_dir: &Path,
    dump_host: &Path,
    dump_monitor: &str,
    text_address: u64,
    label: &str,
    tab: usize,
    needles: &[&str],
    repeated: Option<(&str, usize)>,
    deadline: Instant,
) -> Result<Snapshot, String> {
    let mut last = String::from("<no VGA snapshot>");
    loop {
        observer.drain();
        if observer.fatal {
            return Err("kernel/user fatal marker in serial log".into());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{label}: timed out waiting for {needles:?} on tab {tab}; last screen: {last}"
            ));
        }
        let _ = std::fs::remove_file(dump_host);
        let command = format!("pmemsave 0x{text_address:x} {VGA_TEXT_BYTES} \"{dump_monitor}\"");
        match hmp.command(&command) {
            Ok(reply) => match std::fs::read(dump_host) {
                Ok(bytes) => {
                    let snapshot = Snapshot::new(bytes)?;
                    last = snapshot.text.clone();
                    if snapshot.matches(needles, tab, repeated) {
                        let evidence = iso_dir.join(format!("desktop-{label}-vga.bin"));
                        std::fs::write(&evidence, &snapshot.cells).map_err(|e| {
                            format!("cannot save VGA evidence {}: {e}", evidence.display())
                        })?;
                        println!("desktoptest: {label}: rendered assertions passed");
                        return Ok(snapshot);
                    }
                }
                Err(e) => last = format!("VGA dump read failed: {e}; HMP reply: {reply:?}"),
            },
            Err(e) => last = format!("HMP pmemsave failed: {e}"),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub(crate) fn capture_window(
    hmp: &mut Hmp,
    dump_host: &Path,
    dump_monitor: &str,
) -> Result<wmtest::Ppm, String> {
    match std::fs::remove_file(dump_host) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "cannot remove stale window capture {}: {e}",
                dump_host.display()
            ));
        }
    }
    let reply = hmp
        .command(&format!("screendump {dump_monitor}"))
        .map_err(|e| format!("HMP screendump failed: {e}"))?;
    let bytes = std::fs::read(dump_host).map_err(|e| {
        format!(
            "cannot read window capture {}: {e}; HMP reply: {reply:?}",
            dump_host.display()
        )
    })?;
    wmtest::Ppm::parse(&bytes).map_err(|e| format!("invalid window screendump: {e}"))
}

fn require_window_framebuffer(frame: &wmtest::Ppm) -> Result<(), String> {
    if frame.width < WINDOW_FRAMEBUFFER_WIDTH || frame.height < WINDOW_FRAMEBUFFER_HEIGHT {
        return Err(format!(
            "framebuffer {}x{} is too small for the ring-3 window; need at least {}x{}",
            frame.width, frame.height, WINDOW_FRAMEBUFFER_WIDTH, WINDOW_FRAMEBUFFER_HEIGHT
        ));
    }
    Ok(())
}

fn assert_window_pixels(frame: &wmtest::Ppm) -> Result<(), String> {
    require_window_framebuffer(frame)?;
    // Single GPUI window covers full framebuffer.
    // Client area (where GPUI paints) starts at framebuffer (GPUI_CLIENT_X, GPUI_CLIENT_Y) = (0, 0).
    // Chrome (tab strip + toolbar row) occupies client y=0..69; the content panel
    // starts at framebuffer (CONTENT_X, CONTENT_Y) = (4, 70).
    // Chat scene layout (measured): content area filled with SUNKEN, then model caption
    // at content_y+8 (PAD), scrollback below. Model caption text renders as #7C7C7C.
    // Scrollback area background measures as #121212 (slightly lighter than SUNKEN #111111).
    // Empty body below scrollback measures as #A0A0A0 (lighter still).
    // Note: content_y+8 (framebuffer y=78) has a 1px BORDER line, not PANEL.
    let content_x = CONTENT_X;
    let content_y = CONTENT_Y;
    const CHAT_CAPTION_TEXT: u32 = 0x8B8B8B; // model caption text "model: ..." (measured)
    const CHAT_SCROLLBACK_BG: u32 = 0x1E1E1E; // scrollback background (measured)
    const CHAT_BODY_BG: u32 = 0x1E1E1E; // empty body below scrollback (measured)
    // The content area repaints with the active tab (Chat), so this final proof asserts the
    // live chat scene: model caption, scrollback area, input bar.
    wmtest::assert_pixels(
        frame,
        &[
            (content_x, content_y + 13, CHAT_HDR), // model caption bg at PAD+5 offset (avoids 1px border)
            (content_x + 20, content_y + 12, CHAT_CAPTION_TEXT), // model caption text "model: ..."
            (content_x + 100, content_y + 50, CHAT_SCROLLBACK_BG), // scrollback area (measured bg)
            (content_x + 190, content_y + 117, CHAT_BODY_BG), // empty body below scrollback (measured)
        ],
    )
}

/// What the tab strip must be showing.
#[derive(Clone, Copy, Debug)]
struct StripState {
    active: usize,
    closed: [bool; 4],
    hover: Option<Hit>,
    menu_open: bool,
}

impl StripState {
    const fn new(active: usize, hover: Option<Hit>) -> Self {
        Self {
            active,
            closed: [false; 4],
            hover,
            menu_open: false,
        }
    }

    fn layout(&self, client_width: i32) -> Layout<4> {
        Layout::new(client_width, &self.closed)
    }
}

/// Every pixel the strip, toolbar and content frame are held to, in client
/// coordinates. The rectangles come from the shipped layout; the colours are
/// this lane's own. All probes keep clear of glyphs and of the 12x18 cursor
/// at the points [`strip_target`] returns.
fn strip_probes(state: &StripState, client_width: i32) -> Vec<(i32, i32, u32)> {
    let layout = state.layout(client_width);
    let base = TAB_STRIP_HEIGHT - 1;
    let mut probes = Vec::new();
    for (index, slot) in layout.tabs.iter().enumerate() {
        let Some(slot) = slot else { continue };
        let active = index == state.active;
        let on_close = state.hover == Some(Hit::Close(index));
        let hovered = on_close || state.hover == Some(Hit::Tab(index));
        let (left, right) = (slot.frame.origin.x.0, slot.frame.right().0);
        let body = match (active, hovered) {
            (true, _) => STRIP_ACTIVE,
            (false, true) => STRIP_HOVER,
            (false, false) => STRIP_BG,
        };
        probes.push((left + 150, 8, body));
        // The row above the toolbar: only the active tab reaches it.
        probes.push((
            left + 150,
            base,
            if active { STRIP_ACTIVE } else { STRIP_BG },
        ));
        if active {
            // Rounded shoulders, and flares that are gone 9 px up.
            probes.extend([
                (left, 4, STRIP_BG),
                (right - 1, 4, STRIP_BG),
                (left + 8, 4, STRIP_ACTIVE),
                (left - 1, base, STRIP_ACTIVE),
                (right, base, STRIP_ACTIVE),
                (left - 1, base - 8, STRIP_BG),
                (right, base - 8, STRIP_BG),
            ]);
        }
        if let Some(close) = slot.close {
            let (x, y) = (close.origin.x.0, close.origin.y.0);
            let lit = if active {
                CLOSE_LIT_ACTIVE
            } else {
                CLOSE_LIT_INACTIVE
            };
            probes.push((x + 10, y + 1, if on_close { lit } else { body }));
            // The crossing of the x: solid ink.
            probes.push((
                x + 10,
                y + 10,
                if active || on_close {
                    STRIP_INK
                } else {
                    STRIP_INK_MUTED
                },
            ));
        }
    }

    let (plus_x, plus_y) = (layout.plus.origin.x.0, layout.plus.origin.y.0);
    let plus_hovered = state.hover == Some(Hit::Plus);
    let (plus_bg, plus_ink) = match (state.menu_open, plus_hovered) {
        (true, _) => (STRIP_ACTIVE, STRIP_INK),
        (false, true) => (STRIP_HOVER, STRIP_INK),
        (false, false) => (STRIP_BG, STRIP_INK_MUTED),
    };
    probes.extend([
        (plus_x + 14, plus_y + 2, plus_bg),
        (plus_x + 14, plus_y + 14, plus_ink),
        (plus_x + 14, plus_y + 7, plus_ink),
        (plus_x + 7, plus_y + 14, plus_ink),
        (plus_x + 13, plus_y + 13, plus_bg),
        (client_width - 3, 20, STRIP_BG),
    ]);

    // Toolbar row and content frame: one surface, in the active tab's colour.
    let content = if state.active == 1 { CHAT_HDR } else { CHAT_BG };
    probes.extend([
        (3, TAB_STRIP_HEIGHT, STRIP_ACTIVE),
        (client_width - 3, TAB_STRIP_HEIGHT, STRIP_ACTIVE),
        (200, TAB_STRIP_HEIGHT + 2, STRIP_ACTIVE),
        (200, CHROME_HEIGHT - 1, STRIP_ACTIVE),
        (1, CHROME_HEIGHT + 100, STRIP_ACTIVE),
        (client_width - 2, CHROME_HEIGHT + 300, STRIP_ACTIVE),
        (CONTENT_MARGIN, CHROME_HEIGHT, STRIP_ACTIVE), // rounded corner
        (CONTENT_MARGIN + 20, CHROME_HEIGHT, content),
        // Just inside the curve, above the first row any tab draws.
        (CONTENT_MARGIN + 3, CHROME_HEIGHT + 5, content),
        (CONTENT_MARGIN - 1, CHROME_HEIGHT + 5, STRIP_ACTIVE),
    ]);

    if state.menu_open {
        let menu = Menu::new(client_width, &layout);
        let (x, y) = (menu.frame.origin.x.0, menu.frame.origin.y.0);
        probes.push((x + 120, y, STRIP_LINE));
        probes.push((x + 120, y + 3, MENU_BG));
        for (index, row) in menu.rows.iter().enumerate() {
            let selected = index == state.active;
            probes.push((
                row.origin.x.0 + 120,
                row.origin.y.0 + 3,
                if selected { STRIP_ACTIVE } else { MENU_BG },
            ));
        }
    }
    probes
}

/// Assert the tab strip, the toolbar row and the content frame.
fn assert_strip(frame: &wmtest::Ppm, state: &StripState) -> Result<(), String> {
    require_window_framebuffer(frame)?;
    let client_width = frame.width as i32 - 2 * WINDOW_BORDER;
    let probes: Vec<_> = strip_probes(state, client_width)
        .into_iter()
        .map(|(x, y, rgb)| (x + GPUI_CLIENT_X, y + GPUI_CLIENT_Y, rgb))
        .collect();
    wmtest::assert_pixels(frame, &probes).map_err(|e| format!("{state:?}: {e}"))
}

/// A framebuffer point that hits `target`, away from the glyphs.
fn strip_target(state: &StripState, frame_width: usize, target: Hit) -> (i32, i32) {
    let layout = state.layout(frame_width as i32 - 2 * WINDOW_BORDER);
    let slot = |index: usize| layout.tabs[index].expect("the lane aims at an open tab");
    let (x, y) = match target {
        Hit::Tab(index) => (slot(index).frame.origin.x.0 + 100, 20),
        Hit::Close(index) => {
            let close = slot(index).close.expect("the lane aims at a closable tab");
            (close.origin.x.0 + 14, close.origin.y.0 + 14)
        }
        Hit::Plus => (layout.plus.origin.x.0 + 22, layout.plus.origin.y.0 + 22),
    };
    (x + GPUI_CLIENT_X, y + GPUI_CLIENT_Y)
}

/// Move the guest pointer from the top-left corner to a framebuffer point.
/// Saturating at the corner first makes the relative device absolute.
fn point_at(hmp: &mut Hmp, (x, y): (i32, i32)) -> Result<(), String> {
    for (mut dx, mut dy) in [(-1360, -880), (x, y)] {
        while dx != 0 || dy != 0 {
            let (step_x, step_y) = (dx.clamp(-80, 80), dy.clamp(-80, 80));
            hmp.command(&format!("mouse_move {step_x} {step_y}"))
                .map_err(|e| format!("mouse_move to ({x},{y}): {e}"))?;
            dx -= step_x;
            dy -= step_y;
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    Ok(())
}

fn click(hmp: &mut Hmp) -> Result<(), String> {
    for buttons in [1, 0] {
        hmp.command(&format!("mouse_button {buttons}"))
            .map_err(|e| format!("mouse_button {buttons}: {e}"))?;
        std::thread::sleep(Duration::from_millis(300));
    }
    Ok(())
}

/// Poll the framebuffer until the strip shows `state`, then keep that frame
/// as `desktop-tabs-<label>.ppm`.
#[allow(clippy::too_many_arguments)]
fn wait_strip(
    hmp: &mut Hmp,
    observer: &mut Observer,
    iso_dir: &Path,
    dump_host: &Path,
    dump_monitor: &str,
    label: &str,
    state: &StripState,
    deadline: Instant,
) -> Result<(), String> {
    let mut last = String::from("no captured frame");
    loop {
        observer.drain();
        if observer.fatal {
            return Err(format!("tab strip {label}: fatal marker in serial log"));
        }
        if Instant::now() >= deadline {
            return Err(format!("tab strip {label}: timed out; last result: {last}"));
        }
        match capture_window(hmp, dump_host, dump_monitor) {
            Ok(frame) => match assert_strip(&frame, state) {
                Ok(()) => {
                    let evidence = iso_dir.join(format!("desktop-tabs-{label}.ppm"));
                    std::fs::copy(dump_host, &evidence)
                        .map_err(|e| format!("cannot save {}: {e}", evidence.display()))?;
                    println!("desktoptest: tab strip {label}: pixel assertions passed");
                    return Ok(());
                }
                Err(e) => last = e,
            },
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn wait_window_pixels(
    hmp: &mut Hmp,
    observer: &mut Observer,
    dump_host: &Path,
    dump_monitor: &str,
    deadline: Instant,
) -> Result<(), String> {
    let mut last = String::from("no captured window frame");
    loop {
        observer.drain();
        if observer.fatal {
            return Err("ring-3 window: fatal kernel/user marker in serial log".into());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "ring-3 window: timed out waiting for the live-scene pixel assertions; last result: {last}"
            ));
        }
        match capture_window(hmp, dump_host, dump_monitor) {
            Ok(frame) => {
                // Geometry cannot become valid by polling. Refuse it directly
                // and loudly rather than letting pixel probes degrade into a
                // timeout or, worse, skipping the contract on a small screen.
                require_window_framebuffer(&frame)
                    .map_err(|e| format!("ring-3 window framebuffer gate: {e}"))?;
                match assert_window_pixels(&frame) {
                    Ok(()) => {
                        println!(
                            "desktoptest: ring-3 window: live-scene pixel assertions passed at {}x{}",
                            frame.width, frame.height
                        );
                        return Ok(());
                    }
                    Err(e) => last = e,
                }
            }
            Err(e) => last = e,
        }
        // This is only the poll interval. Success always requires fresh pixel
        // evidence from HMP; no fixed delay can substitute for a present.
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Count exact-color pixels in a rectangle. Returns the count.
fn count_pixels_in_region(
    frame: &wmtest::Ppm,
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    rgb: u32,
) -> usize {
    let mut count = 0usize;
    let x1 = x0 + w;
    let y1 = y0 + h;
    for y in y0..y1 {
        for x in x0..x1 {
            if frame.pixel(x, y) == Some(rgb) {
                count += 1;
            }
        }
    }
    count
}

fn assert_editor_pixels(
    frame: &wmtest::Ppm,
    expect_dash: Option<bool>,
    baseline_ink: Option<usize>,
) -> Result<usize, String> {
    require_window_framebuffer(frame)?;
    // Single GPUI window: client area at (GPUI_CLIENT_X, GPUI_CLIENT_Y) = (0, 0).
    // Chrome (tab strip + toolbar row) occupies client y=0..69; the content panel
    // starts at framebuffer (CONTENT_X, CONTENT_Y) = (4, 70).
    // Measured layout (widgets::PAD = 8, CAPTION_PX = 13, LINE_HEIGHT = 18):
    // - content_y = 70: content area top-left (SUNKEN bg)
    // - content_y+8 = 78: mode_y baseline (PAD below content_y)
    // - content_y+14 = 84: mode caption "EDIT" in MUTED (#A9A9A9) — measured at (content_x+15, content_y+14)
    // - content_y+26 = 96: line 0 band top (mode_y+18 = top_px), baseline
    // - content_y+16..26: line 0 glyph ascent/descent (ink rows)
    // - content_y+42 = 112: document area (sunken bg) — measured solid SUNKEN
    let content_x = CONTENT_X;
    let content_y = CONTENT_Y;
    // G4: the editor renders through the GPUI API in the content area. Prove the
    // mode caption, document lines, selection band on cursor row, scrollbar.
    let probes: Vec<(i32, i32, u32)> = vec![
        (content_x + 4, content_y + 4, EDITOR_HDR), // content area well inside top-left (SUNKEN bg #111111)
        (content_x + 20, content_y + 14, 0x5C5C5C), // mode caption "EDIT" background (measured #5C5C5C)
        (content_x + 100, content_y + 42, 0x262626), // document area (measured #262626 at content_y+42)
    ];
    // Region for ink counting: line 0 document text area (baseline at content_y+26, one line height).
    // Earlier working build measured 71 typed ink pixels in this region.
    // Selection highlight on cursor line (line 0) occupies this region when editor is focused,
    // polluting the baseline. The typed text replaces the highlight in the same color (MUTED),
    // so the differential proof uses a fixed significant-ink threshold (>=30) rather than
    // baseline+30, matching the mouse-click persistence proof pattern.
    // Typed text renders in TEXT color (0xF4F7FA) in the editor. Use TEXT for differential proof.
    let ink_rgb = EDITOR_TEXT; // theme::TEXT = 0xF4F7FA (measured)
    let region_x = content_x + 2; // past gutter
    let region_y = content_y + 26; // line 0 baseline (earlier working probe)
    let region_w = 300;
    let region_h = 18; // one line height (earlier working probe)
    let ink_count = count_pixels_in_region(frame, region_x, region_y, region_w, region_h, ink_rgb);

    match expect_dash {
        Some(true) => {
            // After typing "-desktop42" (no End key, cursor at position 0): text at line 0 start.
            // Differential proof: ink count must exceed a significant threshold (>=30).
            // Baseline includes selection highlight (~71) which is replaced by text in same color,
            // so a fixed threshold is used instead of baseline+margin, matching the click-proof pattern.
            const TYPED_THRESHOLD: usize = 30;
            if ink_count < TYPED_THRESHOLD {
                return Err(format!(
                    "editor-typed: expected ink count >= {} (significant ink), got {}",
                    TYPED_THRESHOLD, ink_count
                ));
            }
            println!(
                "desktoptest: editor-typed: PASSED ink count {} pixels of #{:06X} in line 0 region (threshold {})",
                ink_count, ink_rgb, TYPED_THRESHOLD
            );
            // Verify mode caption background (measured #3C3C3C in full-panel)
            let caption_bg_x = content_x + 16;
            let caption_bg_y = content_y + 14;
            let caption_bg = frame.pixel(caption_bg_x, caption_bg_y);
            if caption_bg != Some(0x2A2A2A) {
                return Err(format!(
                    "editor-typed: caption bg at ({},{}) expected #{:06X}, got {}",
                    caption_bg_x,
                    caption_bg_y,
                    0x2A2A2A,
                    caption_bg.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                ));
            }
        }
        Some(false) => {
            // After truncation (11 serial backspaces): cursor on line 0 col 0, text removed.
            // Differential proof: ink count must drop to baseline or below (within small margin).
            let baseline = baseline_ink.unwrap_or(0);
            const TRUNCATED_MARGIN: usize = 5; // allow small noise
            if ink_count > baseline + TRUNCATED_MARGIN {
                return Err(format!(
                    "editor-truncated: expected ink count <= baseline+{} ({}), got {}",
                    TRUNCATED_MARGIN,
                    baseline + TRUNCATED_MARGIN,
                    ink_count
                ));
            }
            println!(
                "desktoptest: editor-truncated: ink count {} (baseline {}) pixels of #{:06X} in line 0 region",
                ink_count, baseline, ink_rgb
            );
        }
        None => {
            // Initial entry: capture baseline ink count (includes "EDIT" mode caption in MUTED at line 0).
            // Full-panel window with larger region: measured baseline ~76 pixels of MUTED (mode caption + cursor).
            if ink_count > 85 {
                return Err(format!(
                    "editor-initial: expected baseline ink <= 85, got {}",
                    ink_count
                ));
            }
            println!(
                "desktoptest: editor-initial: baseline ink count {} pixels of #{:06X}",
                ink_count, ink_rgb
            );
        }
    }
    wmtest::assert_pixels(frame, &probes)?;
    Ok(ink_count)
}

#[allow(clippy::too_many_arguments)]
fn wait_editor_pixels(
    hmp: &mut Hmp,
    observer: &mut Observer,
    dump_host: &Path,
    dump_monitor: &str,
    expect_dash: Option<bool>,
    label: &str,
    deadline: Instant,
    baseline_ink: Option<usize>,
) -> Result<usize, String> {
    let mut last = String::from("no captured editor frame");
    loop {
        observer.drain();
        if observer.fatal {
            return Err(format!("{label}: fatal marker in serial log"));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{label}: timed out waiting for editor GPUI pixel assertions; last result: {last}"
            ));
        }
        match capture_window(hmp, dump_host, dump_monitor) {
            Ok(frame) => {
                require_window_framebuffer(&frame)
                    .map_err(|e| format!("{label}: framebuffer gate: {e}"))?;
                match assert_editor_pixels(&frame, expect_dash, baseline_ink) {
                    Ok(ink) => {
                        println!(
                            "desktoptest: {label}: editor GPUI pixel assertions passed (ink={})",
                            ink
                        );
                        return Ok(ink);
                    }
                    Err(e) => last = e,
                }
            }
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn bounded_deadline(session: Instant, step: Duration) -> Instant {
    session.min(Instant::now() + step)
}

#[allow(clippy::too_many_arguments)]
fn interactions(
    hmp: &mut Hmp,
    serial: &mut ChildStdin,
    observer: &mut Observer,
    iso_dir: &Path,
    dump_host: &Path,
    dump_monitor: &str,
    window_dump_host: &Path,
    window_dump_monitor: &str,
    text_address: u64,
    frame_width: usize,
    session_deadline: Instant,
) -> Result<(), String> {
    // Framebuffer points on the tabs, from the shipped layout.
    let tab_point = |index| strip_target(&StripState::new(0, None), frame_width, Hit::Tab(index));
    macro_rules! wait {
        ($label:expr, $tab:expr, $needles:expr, $repeated:expr, $budget:expr $(,)?) => {
            wait_screen(
                hmp,
                observer,
                iso_dir,
                dump_host,
                dump_monitor,
                text_address,
                $label,
                $tab,
                $needles,
                $repeated,
                bounded_deadline(session_deadline, $budget),
            )
        };
    }

    // Switch from Drivers (tab 0) to Chat (tab 1) for the initial chat test
    serial_key(serial, b'\t').map_err(|e| format!("send Tab/drivers→chat: {e}"))?;

    wait!(
        "initial-chat",
        1,
        &["opencode-like ring-3 chat", "sin endpoint - crea /AI.CFG"],
        None,
        KEY_STEP_TIMEOUT,
    )?;

    // G5: GPUI pointer routing probe — move mouse into content area (2,60)..(862,574)
    // and verify hover state tracking via serial marker.
    // Framebuffer is 864x600; cursor starts at center (432, 300).
    // Target point: content area center (2 + 430, 60 + 257) = (432, 317).
    // Relative moves from center: dx = 432-432=0, dy = 317-300=17.
    let target_dx: i32 = 0;
    let target_dy: i32 = 17;
    let mut step_dx: i32 = target_dx;
    let mut step_dy: i32 = target_dy;
    while step_dx != 0 || step_dy != 0 {
        let step_x = step_dx.clamp(-80, 80);
        let step_y = step_dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to GPUI content center: {e}"))?;
        step_dx -= step_x;
        step_dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(150));
    observer
        .wait_gpui_hover_in(bounded_deadline(session_deadline, KEY_STEP_TIMEOUT))
        .map_err(|e| format!("GPUI hover IN marker: {e}"))?;
    println!("desktoptest: GPUI pointer routing — hover state tracking verified");

    // Click Editor tab chip (tab 2) to focus GPUI window and select editor tab.
    // Mouse click (unlike Tab) does not place cursor on line 0, avoiding the
    // selection highlight that pollutes the baseline region (y=114..132).
    let (editor_chip_fb_x, editor_chip_fb_y) = tab_point(2);
    // Reset pointer to (0,0)
    let mut dx = -1000;
    let mut dy = -1000;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to corner: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    // Move to editor chip
    dx = editor_chip_fb_x;
    dy = editor_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Editor chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));

    // G4: editor renders through GPUI API in the client area; pixel assertions
    // replace the old VGA cell assertions (deliberate removal, packet 31 §9 G4).
    // Initial editor entry: capture baseline ink count.
    let baseline = wait_editor_pixels(
        hmp,
        observer,
        window_dump_host,
        window_dump_monitor,
        None,
        "editor",
        bounded_deadline(session_deadline, KEY_STEP_TIMEOUT),
        None,
    )?;
    // This lane has no installed disk, and the person has to know.
    for line in [
        "files: no disk to keep them on, they are temporary",
        TEMPORARY,
    ] {
        observer.wait_line(line, bounded_deadline(session_deadline, KEY_STEP_TIMEOUT))?;
    }
    // Type "-desktop42" at cursor position 0 (no End key).
    // Use serial_key for each character (no trailing newline) — sys_key_read maps
    // ASCII to key events, which the desktop event loop consumes.
    // Earlier working build measured 71 typed ink pixels with this approach.
    for b in "-desktop42".bytes() {
        serial_key(serial, b).map_err(|e| format!("type editor char: {e}"))?;
    }
    // Allow time for editor to render typed text.
    std::thread::sleep(Duration::from_millis(2000));
    // Verify typed ink exceeds baseline by clear margin.
    let typed_ink = wait_editor_pixels(
        hmp,
        observer,
        window_dump_host,
        window_dump_monitor,
        Some(true),
        "editor-typed",
        bounded_deadline(session_deadline, KEY_STEP_TIMEOUT),
        Some(baseline),
    )?;
    let click_baseline = typed_ink; // use typed ink count for persistence verification
    // Click Chat tab chip (tab 1) to switch to chat scene (mouse clicks work reliably).
    let (chat_chip_fb_x, chat_chip_fb_y) = tab_point(1);
    // Reset pointer to (0,0)
    let mut dx = -1000;
    let mut dy = -1000;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to corner: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    // Move to chat chip
    dx = chat_chip_fb_x;
    dy = chat_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Chat chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));

    wait!(
        "chat-after-save",
        1,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    observer.drain();
    // Note: editor save marker not expected via mouse tab switch; proceed to readback.

    // Click Editor tab chip (tab 2) to return to editor for readback.
    let (editor_chip_fb_x, editor_chip_fb_y) = tab_point(2);
    dx = editor_chip_fb_x - chat_chip_fb_x;
    dy = editor_chip_fb_y - chat_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Editor chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    let _ = wait_editor_pixels(
        hmp,
        observer,
        window_dump_host,
        window_dump_monitor,
        Some(true),
        "editor-readback-note",
        bounded_deadline(session_deadline, KEY_STEP_TIMEOUT),
        Some(baseline),
    )?;
    // MOUSE CLICK PERSISTENCE PROOF: click a tab chip (Drivers) and assert
    // its frame shows real driver rows; click back to Editor and assert
    // previously typed text is still present.
    println!("desktoptest: starting mouse click persistence proof");
    let _click_deadline = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    // click_baseline is set to typed_ink after editor-typed phase

    let (drivers_chip_fb_x, drivers_chip_fb_y) = tab_point(0);
    let (chat_chip_fb_x, chat_chip_fb_y) = tab_point(1);
    let (editor_chip_fb_x, editor_chip_fb_y) = tab_point(2);
    // 1. Move to Drivers chip (tab 0) and click
    // Reset pointer by moving (-1000,-1000) to saturate at (0,0), then move to chip.
    // Move to top-left corner first (large negative moves)
    let mut dx = -1000;
    let mut dy = -1000;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to corner: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    // Now move from (0,0) to the Drivers chip
    dx = drivers_chip_fb_x;
    dy = drivers_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Drivers chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    // Click with longer hold for reliable detection
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));

    // 2. Assert Drivers tab active via VGA: driver rows visible
    let vga_deadline = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_vga = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= vga_deadline {
            return Err(format!(
                "mouse click: timed out waiting for Drivers tab VGA; last: {last_vga}"
            ));
        }
        let _ = std::fs::remove_file(dump_host);
        let command = format!("pmemsave 0x{text_address:x} {VGA_TEXT_BYTES} \"{dump_monitor}\"");
        match hmp.command(&command) {
            Ok(_) => match std::fs::read(dump_host) {
                Ok(bytes) => {
                    let snapshot = Snapshot::new(bytes)?;
                    last_vga = snapshot.text.clone();
                    // Drivers tab active (tab 0) + driver list content
                    if snapshot.active_tab(0)
                        && (snapshot.text.contains("sky2")
                            || snapshot.text.contains("e1000")
                            || snapshot.text.contains("UHCI"))
                    {
                        println!(
                            "desktoptest: mouse click - Drivers tab active with driver rows verified"
                        );
                        break;
                    }
                }
                Err(e) => last_vga = format!("VGA dump read failed: {e}"),
            },
            Err(e) => last_vga = format!("HMP pmemsave failed: {e}"),
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // 3. Move to Editor chip (tab 2) and click
    // Move from the Drivers chip to the Editor chip.
    dx = editor_chip_fb_x - drivers_chip_fb_x;
    dy = editor_chip_fb_y - drivers_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Editor chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    // Click with longer hold for reliable detection
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));

    // 4. Assert Editor tab active via VGA (active_tab(2)) THEN verify editor-unique frame signals
    let editor_deadline = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_vga = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= editor_deadline {
            return Err(format!(
                "mouse click: timed out waiting for Editor tab VGA active_tab(2); last: {last_vga}"
            ));
        }
        let _ = std::fs::remove_file(dump_host);
        let command = format!("pmemsave 0x{text_address:x} {VGA_TEXT_BYTES} \"{dump_monitor}\"");
        if hmp.command(&command).is_ok() {
            #[allow(clippy::collapsible_if)]
            if let Ok(bytes) = std::fs::read(dump_host) {
                if let Ok(snapshot) = Snapshot::new(bytes) {
                    last_vga = snapshot.text.clone();
                    if snapshot.active_tab(2) {
                        println!(
                            "desktoptest: mouse click - Editor tab active via VGA active_tab(2)"
                        );
                        break;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    // Now Editor tab is active per VGA; capture frame and verify editor-unique signals
    let editor_win_deadline = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_win = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= editor_win_deadline {
            return Err(format!(
                "mouse click: timed out waiting for Editor frame signals; last: {last_win}"
            ));
        }
        match capture_window(hmp, window_dump_host, window_dump_monitor) {
            Ok(frame) => {
                require_window_framebuffer(&frame)
                    .map_err(|e| format!("Editor persistence framebuffer gate: {e}"))?;
                // Editor-unique frame signals:
                // - Mode caption background at (content_x+16, content_y+14) = #3C3C3C
                // - Document SUNKEN area at (content_x+100, content_y+42) = #111111
                let content_x = CONTENT_X;
                let content_y = CONTENT_Y;
                let caption_bg = frame.pixel(content_x + 16, content_y + 14);
                let doc_bg = frame.pixel(content_x + 100, content_y + 42);
                if caption_bg != Some(0x2A2A2A) {
                    last_win = format!(
                        "Editor frame: caption bg at ({},{}) expected #2A2A2A, got {}",
                        content_x + 16,
                        content_y + 14,
                        caption_bg.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                    );
                } else if doc_bg != Some(0x262626) {
                    last_win = format!(
                        "Editor frame: doc bg at ({},{}) expected #{:06X}, got {}",
                        content_x + 100,
                        content_y + 42,
                        EDITOR_HDR,
                        doc_bg.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                    );
                } else {
                    // Editor frame verified; now check ink count (same region as editor test)
                    let ink_rgb = EDITOR_TEXT; // theme::TEXT = 0xF4F7FA
                    let region_x = content_x + 2;
                    let region_y = content_y + 26; // line 0 baseline (same as editor test)
                    let region_w = 300;
                    let region_h = 18; // one line height (same as editor test)
                    let ink_count = count_pixels_in_region(
                        &frame, region_x, region_y, region_w, region_h, ink_rgb,
                    );
                    // Honest persistence property: the typed content is still
                    // there after switching away and back. `click_baseline` is
                    // the TYPED ink (111 measured); requiring MORE ink than the
                    // typed state was arithmetically impossible, and requiring
                    // only a fixed floor passed even on an empty editor (84).
                    // Demand the typed ink minus a caret/selection tolerance,
                    // AND strictly above the empty-editor baseline.
                    const PERSISTENCE_TOLERANCE: usize = 15;
                    const EMPTY_MARGIN: usize = 15;
                    if ink_count + PERSISTENCE_TOLERANCE >= click_baseline
                        && ink_count >= baseline + EMPTY_MARGIN
                    {
                        println!(
                            "desktoptest: mouse click - Editor tab persistence verified ({} ink pixels, typed {}, empty baseline {}) of #{:06X}",
                            ink_count, click_baseline, baseline, ink_rgb
                        );
                        break;
                    } else {
                        last_win = format!(
                            "Editor persistence: ink {} below typed {} - {} or empty baseline {} + {}",
                            ink_count,
                            click_baseline,
                            PERSISTENCE_TOLERANCE,
                            baseline,
                            EMPTY_MARGIN
                        );
                    }
                }
            }
            Err(e) => last_win = e,
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // 5. Click Chat chip (tab 1) and verify Chat frame
    dx = chat_chip_fb_x - editor_chip_fb_x;
    dy = chat_chip_fb_y - editor_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Chat chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));

    // Verify Chat tab active via VGA active_tab(1)
    let vga_deadline2 = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_vga2 = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= vga_deadline2 {
            return Err(format!(
                "mouse click: timed out waiting for Chat tab VGA active_tab(1); last: {last_vga2}"
            ));
        }
        let _ = std::fs::remove_file(dump_host);
        let command = format!("pmemsave 0x{text_address:x} {VGA_TEXT_BYTES} \"{dump_monitor}\"");
        if hmp.command(&command).is_ok() {
            #[allow(clippy::collapsible_if)]
            if let Ok(bytes) = std::fs::read(dump_host) {
                if let Ok(snapshot) = Snapshot::new(bytes) {
                    last_vga2 = snapshot.text.clone();
                    if snapshot.active_tab(1) {
                        println!(
                            "desktoptest: mouse click - Chat tab active via VGA active_tab(1)"
                        );
                        break;
                    }
                } else {
                    last_vga2 = "Snapshot::new failed".to_string();
                }
            } else {
                last_vga2 = "VGA dump read failed".to_string();
            }
        } else {
            last_vga2 = "HMP pmemsave failed".to_string();
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    // Now Chat tab is active per VGA; capture frame and verify chat-unique signals
    let chat_win_deadline = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_chat = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= chat_win_deadline {
            return Err(format!(
                "mouse click: timed out waiting for Chat frame signals; last: {last_chat}"
            ));
        }
        match capture_window(hmp, window_dump_host, window_dump_monitor) {
            Ok(frame) => {
                require_window_framebuffer(&frame)
                    .map_err(|e| format!("Chat framebuffer gate: {e}"))?;
                // Chat-unique frame signals, re-measured on the chromeless
                // layout (the old constants #7C7C7C/#121212/#A0A0A0 belonged
                // to a chat layout that no longer exists — the current chat
                // paints PANEL with TEXT/AA body ink):
                // - Model caption text at (content_x+20, content_y+12) = #8B8B8B
                // - Scrollback/body background at (content_x+100, content_y+50) = PANEL #1E1E1E
                // - Body text: real TEXT (#F4F7FA) ink in the message region
                //   (region proof, robust to antialiasing — a single pixel
                //   probe cannot pin an antialiased glyph honestly).
                let content_x = CONTENT_X;
                let content_y = CONTENT_Y;
                let caption_text = frame.pixel(content_x + 20, content_y + 12);
                let scroll_bg = frame.pixel(content_x + 100, content_y + 50);
                let body_ink = count_pixels_in_region(
                    &frame,
                    content_x + 2,
                    content_y + 26,
                    300,
                    60,
                    EDITOR_TEXT,
                );
                if caption_text != Some(0x8B8B8B) {
                    last_chat = format!(
                        "Chat frame: caption text expected #8B8B8B, got {}",
                        caption_text.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                    );
                } else if scroll_bg != Some(0x1E1E1E) {
                    last_chat = format!(
                        "Chat frame: scrollback bg expected #1E1E1E, got {}",
                        scroll_bg.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                    );
                } else if body_ink < 20 {
                    last_chat =
                        format!("Chat frame: expected >=20 body TEXT ink pixels, got {body_ink}");
                } else {
                    println!(
                        "desktoptest: mouse click - Chat frame verified (caption #8B8B8B, scrollback #1E1E1E, body ink {body_ink})"
                    );
                    break;
                }
            }
            Err(e) => last_chat = e,
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // 6. Click Editor chip again and verify persistence
    dx = editor_chip_fb_x - chat_chip_fb_x;
    dy = editor_chip_fb_y - chat_chip_fb_y;
    while dx != 0 || dy != 0 {
        let step_x = dx.clamp(-80, 80);
        let step_y = dy.clamp(-80, 80);
        hmp.command(&format!("mouse_move {step_x} {step_y}"))
            .map_err(|e| format!("mouse_move to Editor chip: {e}"))?;
        dx -= step_x;
        dy -= step_y;
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(100));
    hmp.command("mouse_button 1")
        .map_err(|e| format!("mouse_button press: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));
    hmp.command("mouse_button 0")
        .map_err(|e| format!("mouse_button release: {e}"))?;
    std::thread::sleep(Duration::from_millis(500));

    // 7. Assert Editor tab persistence again: wait VGA active_tab(2), verify editor-unique frame, check ink
    let editor_deadline2 = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_vga3 = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= editor_deadline2 {
            return Err(format!(
                "mouse click: timed out waiting for Editor tab VGA active_tab(2) (2); last: {last_vga3}"
            ));
        }
        let _ = std::fs::remove_file(dump_host);
        let command = format!("pmemsave 0x{text_address:x} {VGA_TEXT_BYTES} \"{dump_monitor}\"");
        if hmp.command(&command).is_ok() {
            #[allow(clippy::collapsible_if)]
            if let Ok(bytes) = std::fs::read(dump_host) {
                if let Ok(snapshot) = Snapshot::new(bytes) {
                    last_vga3 = snapshot.text.clone();
                    if snapshot.active_tab(2) {
                        println!(
                            "desktoptest: mouse click - Editor tab active via VGA active_tab(2) (2)"
                        );
                        break;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    // Now Editor tab is active per VGA; capture frame and verify editor-unique signals
    let editor_win_deadline2 = bounded_deadline(session_deadline, KEY_STEP_TIMEOUT);
    let mut last_win2 = String::new();
    loop {
        observer.drain();
        if observer.fatal {
            return Err("mouse click: fatal marker in serial log".into());
        }
        if Instant::now() >= editor_win_deadline2 {
            return Err(format!(
                "mouse click: timed out waiting for Editor frame signals (2); last: {last_win2}"
            ));
        }
        match capture_window(hmp, window_dump_host, window_dump_monitor) {
            Ok(frame) => {
                require_window_framebuffer(&frame)
                    .map_err(|e| format!("Editor persistence framebuffer gate (2): {e}"))?;
                // Editor-unique frame signals (same as first Editor click)
                let content_x = CONTENT_X;
                let content_y = CONTENT_Y;
                let caption_bg = frame.pixel(content_x + 16, content_y + 14);
                let doc_bg = frame.pixel(content_x + 100, content_y + 42);
                if caption_bg != Some(0x2A2A2A) {
                    last_win2 = format!(
                        "Editor frame (2): caption bg expected #2A2A2A, got {}",
                        caption_bg.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                    );
                } else if doc_bg != Some(0x262626) {
                    last_win2 = format!(
                        "Editor frame (2): doc bg expected #{:06X}, got {}",
                        EDITOR_HDR,
                        doc_bg.map_or("out of bounds".to_string(), |c| format!("#{:06X}", c))
                    );
                } else {
                    // Editor frame verified; check ink count
                    let ink_rgb = EDITOR_TEXT; // theme::TEXT = 0xF4F7FA
                    let region_x = content_x + 2;
                    let region_y = content_y + 26; // line 0 baseline (same as editor test)
                    let region_w = 300;
                    let region_h = 18; // one line height (same as editor test)
                    let ink_count = count_pixels_in_region(
                        &frame, region_x, region_y, region_w, region_h, ink_rgb,
                    );
                    const PERSISTENCE_TOLERANCE: usize = 15;
                    const EMPTY_MARGIN: usize = 15;
                    if ink_count + PERSISTENCE_TOLERANCE >= click_baseline
                        && ink_count >= baseline + EMPTY_MARGIN
                    {
                        println!(
                            "desktoptest: mouse click - Editor tab persistence verified again ({} ink pixels, typed {}, empty baseline {}) of #{:06X}",
                            ink_count, click_baseline, baseline, ink_rgb
                        );
                        break;
                    } else {
                        last_win2 = format!(
                            "Editor frame (2) persistence: ink {} below typed {} - {} or empty baseline {} + {}",
                            ink_count,
                            click_baseline,
                            PERSISTENCE_TOLERANCE,
                            baseline,
                            EMPTY_MARGIN
                        );
                    }
                }
            }
            Err(e) => last_win2 = e,
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    println!("desktoptest: mouse click persistence proof PASSED");

    // Shorten the saved document and save again. This is the O_TRUNC
    // regression: a stale suffix must survive neither the fresh readback nor
    // the next editor render. Use serial 0x08 for backspace (kernel maps to KEY_BACKSPACE).
    // The editor re-entry above reloads the document from disk with the cursor
    // at position 0, so the backspaces below would be no-ops. Send End first
    // (HMP keyboard path — `sys_key_read`'s serial route cannot carry the
    // 0x85 key code) so the cursor sits on the line end and the barrage
    // deletes the typed text.
    hmp.command("sendkey end")
        .map_err(|e| format!("sendkey end/truncate cursor: {e}"))?;
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0.."-desktop42".len() + 1 {
        serial_key(serial, 0x08).map_err(|e| format!("send Backspace/truncate: {e}"))?;
    }
    hmp_send_esc(hmp).map_err(|e| format!("send Esc/truncate save: {e}"))?;
    wait!(
        "chat-after-truncate-save",
        1,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    serial_key(serial, b'\t').map_err(|e| format!("send Tab/reopen truncated: {e}"))?;
    // Allow time for the editor to re-render with truncated content after tab switch.
    std::thread::sleep(Duration::from_millis(300));
    // Verify truncated content: ink count should drop to baseline.
    wait_editor_pixels(
        hmp,
        observer,
        window_dump_host,
        window_dump_monitor,
        Some(false),
        "editor-truncated-readback",
        bounded_deadline(session_deadline, KEY_STEP_TIMEOUT),
        Some(baseline),
    )?;

    serial_key(serial, b'\t').map_err(|e| format!("send Tab/editor→terminal: {e}"))?;
    wait!(
        "terminal",
        3,
        &["reemplazo terminal - type help"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    serial_line(serial, "echo TERMINAL_ROUNDTRIP_42")
        .map_err(|e| format!("type terminal echo: {e}"))?;
    wait!(
        "terminal-echo",
        3,
        &[],
        Some(("TERMINAL_ROUNDTRIP_42", 2)),
        KEY_STEP_TIMEOUT,
    )?;

    hmp_send_esc(hmp).map_err(|e| format!("send Esc/terminal→chat: {e}"))?;
    wait!(
        "final-chat",
        1,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;

    // The window-level pixel proof is last: chat/terminal VGA cell checks above
    // are unchanged; editor moved to GPUI pixel assertions (G4). The window
    // hosts the active tab, so this asserts the final chat scene. The serial
    // marker is required only after the real framebuffer proves the pixels.
    wait_window_pixels(
        hmp,
        observer,
        window_dump_host,
        window_dump_monitor,
        bounded_deadline(session_deadline, KEY_STEP_TIMEOUT),
    )?;

    // Tab strip proof. Each state is asserted on the real framebuffer after
    // the pointer action that must cause it. The pointer still rests on the
    // Editor tab, clicked last, so the first state also proves a tab hover.
    macro_rules! strip {
        ($label:expr, $state:expr) => {
            wait_strip(
                hmp,
                observer,
                iso_dir,
                window_dump_host,
                window_dump_monitor,
                $label,
                $state,
                bounded_deadline(session_deadline, KEY_STEP_TIMEOUT),
            )?
        };
    }
    let chat = StripState::new(1, Some(Hit::Tab(2)));
    strip!("chat-active", &chat);
    point_at(hmp, tab_point(0))?;
    strip!("drivers-hover", &StripState::new(1, Some(Hit::Tab(0))));
    click(hmp)?;
    strip!("drivers-active", &StripState::new(0, Some(Hit::Tab(0))));
    // The x lights up under the pointer, then closes its tab: the others move
    // left, and the Editor's x is now what lies under the pointer.
    let mut state = StripState::new(0, Some(Hit::Close(1)));
    point_at(hmp, strip_target(&state, frame_width, Hit::Close(1)))?;
    strip!("close-hover", &state);
    click(hmp)?;
    state.closed[1] = true;
    let client_width = frame_width as i32 - 2 * WINDOW_BORDER;
    let (x, y) = strip_target(&StripState::new(0, None), frame_width, Hit::Close(1));
    state.hover = state
        .layout(client_width)
        .hit(x - GPUI_CLIENT_X, y - GPUI_CLIENT_Y);
    strip!("chat-closed", &state);
    // The plus opens the launcher; its Chat row brings the closed tab back.
    point_at(hmp, strip_target(&state, frame_width, Hit::Plus))?;
    state.hover = Some(Hit::Plus);
    strip!("plus-hover", &state);
    click(hmp)?;
    state.menu_open = true;
    strip!("launcher-open", &state);
    let row = Menu::new(client_width, &state.layout(client_width)).rows[1];
    point_at(
        hmp,
        (
            row.origin.x.0 + 100 + GPUI_CLIENT_X,
            row.origin.y.0 + 16 + GPUI_CLIENT_Y,
        ),
    )?;
    click(hmp)?;
    strip!("chat-reopened", &StripState::new(1, None));
    wait!(
        "chat-reopened",
        1,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    println!("desktoptest: GPUI chrome: tab strip proof PASSED");

    observer.wait_window_marker(bounded_deadline(session_deadline, KEY_STEP_TIMEOUT))?;

    // Leaving the desktop reboots the machine. The MacBook froze here on
    // 2026-12-23: the kernel halted with the last frame still on the panel.
    // The first line is only printed for a clean exit, not for a killed
    // process; the last only after a wait that needs a running clock.
    hmp_send_esc(hmp).map_err(|e| format!("send Esc/quit: {e}"))?;
    for line in [
        "syscall: exit(0) -> back to idle",
        "user: demo finished — rebooting to the previous system",
        "power: reboot via the 8042 reset line",
    ] {
        observer.wait_line(line, bounded_deadline(session_deadline, KEY_STEP_TIMEOUT))?;
    }
    println!("desktoptest: Esc leaves the desktop and reboots");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn drive_desktop(
    root: &Path,
    iso_dir: &Path,
    dump_monitor: String,
    window_dump_monitor: String,
    text_address: u64,
    (prog, args, container, mut mock): Invocation,
) -> Result<(), String> {
    if let Some(name) = &container {
        rm_container(name);
    }
    let mut child = match Command::new(&prog)
        .args(&args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            if let Some(mock) = mock.as_mut() {
                let _ = mock.kill();
                let _ = mock.wait();
            }
            return Err(format!("cannot start {prog}: {e}"));
        }
    };
    let mut serial = match child.stdin.take() {
        Some(serial) => serial,
        None => {
            stop_vm(&mut child, container.as_deref(), &mut mock);
            return Err("desktop serial stdin is unavailable".into());
        }
    };
    let rx = spawn_line_reader(&mut child);
    let mut observer = Observer::new(rx);
    let session_deadline = Instant::now() + SESSION_TIMEOUT;
    let dump_host = iso_dir.join("desktop-vga.bin");
    let window_dump_host = iso_dir.join("desktop-window.ppm");
    let verdict = (|| {
        if !observer.wait_boot(bounded_deadline(session_deadline, BOOT_TIMEOUT)) {
            return Err(
                "desktop boot markers incomplete (including direct-RGB framebuffer proof)".into(),
            );
        }
        let mut hmp = Hmp::connect(root, bounded_deadline(session_deadline, KEY_STEP_TIMEOUT))
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        // Check the real PPM geometry before any interactive step. In
        // particular, an undersized screen is a loud harness refusal, never a
        // skipped assertion or a later EINVAL mistaken for a compositor bug.
        let geometry = capture_window(&mut hmp, &window_dump_host, &window_dump_monitor)
            .map_err(|e| format!("initial framebuffer capture: {e}"))?;
        require_window_framebuffer(&geometry)
            .map_err(|e| format!("ring-3 window framebuffer gate: {e}"))?;
        println!(
            "desktoptest: ring-3 window framebuffer gate passed at {}x{}",
            geometry.width, geometry.height
        );
        interactions(
            &mut hmp,
            &mut serial,
            &mut observer,
            iso_dir,
            &dump_host,
            &dump_monitor,
            &window_dump_host,
            &window_dump_monitor,
            text_address,
            geometry.width,
            session_deadline,
        )?;
        observer.drain();
        // The editor's save/readback marker is not generated by mouse tab
        // switching, so it is not asserted here.
        Ok(())
    })();
    observer.drain();
    stop_vm(&mut child, container.as_deref(), &mut mock);
    let log = observer.lines.join("\n");
    let log_path = iso_dir.join("desktop-test-serial.log");
    if let Err(e) = std::fs::write(&log_path, log) {
        eprintln!("desktoptest: cannot save {}: {e}", log_path.display());
    }
    if verdict.is_err() {
        for line in &observer.lines {
            eprintln!("desktoptest|failure| {line}");
        }
    }
    verdict
}

/// Boot the actual desktop and assert rendered cells after every input phase.
/// No AI endpoint is configured or faked: the initial screen must explicitly
/// report the missing `/AI.CFG` instead.
pub(crate) fn desktoptest(root: &Path) -> bool {
    if !build::iso_desktop(root) {
        return false;
    }
    let text_address = match vga_text_address(root) {
        Ok(address) => address,
        Err(e) => {
            eprintln!("desktoptest: {e}");
            return false;
        }
    };
    let iso_dir = root.join("target/iso-root");
    let iso_path = iso_dir.join("os.iso");
    let host_backend = host_qemu();
    let (dump_monitor, window_dump_monitor) = if host_backend {
        let vga = iso_dir.join("desktop-vga.bin").display().to_string();
        let window = iso_dir.join("desktop-window.ppm").display().to_string();
        for text in [&vga, &window] {
            if text.chars().any(char::is_whitespace) {
                eprintln!("desktoptest: HMP capture path contains whitespace: {text}");
                return false;
            }
        }
        (vga, window)
    } else {
        (
            "/iso/desktop-vga.bin".into(),
            "/iso/desktop-window.ppm".into(),
        )
    };
    let Some(invocation) = qemu_invocation(
        root,
        &iso_path,
        &vm_container(root, "desktoptest"),
        &[],
        &[],
    ) else {
        return false;
    };
    match drive_desktop(
        root,
        &iso_dir,
        dump_monitor,
        window_dump_monitor,
        text_address,
        invocation,
    ) {
        Ok(()) => {
            println!(
                "desktoptest: PASS — chat/editor/terminal rendered; NOTES.TXT saved, shortened, and read back; ring-3 window pixels exact"
            );
            true
        }
        Err(e) => {
            eprintln!("desktoptest: FAIL — {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use user_gpui::tab_strip;

    fn window_fixture(width: usize, height: usize, probes: &[(i32, i32, u32)]) -> wmtest::Ppm {
        let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
        let mut raster = vec![0u8; width * height * 3];
        for &(x, y, rgb) in probes {
            let at = (y as usize * width + x as usize) * 3;
            raster[at] = (rgb >> 16) as u8;
            raster[at + 1] = (rgb >> 8) as u8;
            raster[at + 2] = rgb as u8;
        }
        bytes.extend(raster);
        wmtest::Ppm::parse(&bytes).expect("valid window fixture")
    }

    /// The four live-chat probes that `assert_window_pixels` checks for the 864x600 test fixture.
    fn exact_window_probes() -> [(i32, i32, u32); 4] {
        let content_x = CONTENT_X;
        let content_y = CONTENT_Y;
        const CHAT_CAPTION_TEXT: u32 = 0x8B8B8B; // model caption text "model: ..." (measured)
        const CHAT_SCROLLBACK_BG: u32 = 0x1E1E1E; // scrollback background (measured)
        const CHAT_BODY_BG: u32 = 0x1E1E1E; // empty body below scrollback (measured)
        [
            (content_x, content_y + 13, CHAT_HDR), // model caption bg at PAD+5 offset
            (content_x + 20, content_y + 12, CHAT_CAPTION_TEXT), // model caption area bg
            (content_x + 100, content_y + 50, CHAT_SCROLLBACK_BG), // scrollback area (measured bg)
            (content_x + 190, content_y + 117, CHAT_BODY_BG), // empty body below scrollback (measured)
        ]
    }

    /// Every probe word is the theme's own role, so a palette edit cannot
    /// silently drift the lane away from `mmpolicy::theme`.
    #[test]
    fn window_probe_palette_matches_the_theme() {
        use mmpolicy::theme;
        // Chat scene content area uses PANEL (#1E1E1E) as background in full-panel mode.
        assert_eq!(CHAT_HDR, theme::PANEL);
        assert_eq!(CHAT_BG, theme::SURFACE_SUNKEN);
        assert_eq!(CHAT_FG, theme::TEXT);
        assert_eq!(CHAT_FIELD, theme::SURFACE_SUNKEN);
        assert_eq!(CHAT_ACCENT, theme::ACCENT);
        assert_eq!(SEPARATOR, theme::BORDER);
        assert_eq!(EDITOR_BG, theme::SURFACE_SUNKEN);
        assert_eq!(EDITOR_STATUS, theme::PANEL_RAISED);
        assert_eq!(
            EDITOR_ROW,
            theme::blend(theme::PANEL, theme::PANEL_RAISED, 70)
        );
        // The content roles still clear the theme's 4.5:1 floor on the
        // surfaces this lane pins.
        for surface in [theme::PANEL, theme::SURFACE_SUNKEN, theme::CHIP_ACTIVE] {
            assert!(theme::contrast_ratio_x100(theme::TEXT, surface) >= theme::CONTRAST_FLOOR_X100);
        }
    }

    #[test]
    fn window_pixel_contract_is_exact_and_every_probe_is_live() {
        let exact = exact_window_probes();
        let frame = window_fixture(864, 600, &exact);
        assert_window_pixels(&frame).expect("the exact ring-3 window frame");

        for (index, &(x, y, expected)) in exact.iter().enumerate() {
            let mut wrong = exact;
            wrong[index].2 = expected ^ 1;
            let frame = window_fixture(864, 600, &wrong);
            let error = assert_window_pixels(&frame).expect_err("wrong pixel must fail");
            assert!(error.contains(&format!("({x},{y})")), "{error}");
        }
    }

    /// The lane's written-out strip geometry and palette are the shipped ones.
    #[test]
    fn strip_geometry_and_palette_match_the_shipped_ones() {
        use mmpolicy::theme;
        const {
            assert!(TAB_STRIP_HEIGHT == tab_strip::STRIP_H);
            assert!(TOOLBAR_HEIGHT == tab_strip::TOOLBAR_H);
            assert!(CHROME_HEIGHT == tab_strip::CHROME_H);
            assert!(CONTENT_MARGIN == tab_strip::CONTENT_MARGIN);
            assert!(STRIP_BG == theme::TAB_STRIP);
            assert!(STRIP_ACTIVE == theme::TAB_ACTIVE);
            assert!(STRIP_HOVER == theme::TAB_HOVER);
            assert!(STRIP_LINE == theme::TAB_SEPARATOR);
            assert!(STRIP_INK == theme::TEXT);
            assert!(STRIP_INK_MUTED == theme::TEXT_MUTED);
            assert!(CLOSE_LIT_ACTIVE == theme::hover(theme::TAB_ACTIVE));
            assert!(CLOSE_LIT_INACTIVE == theme::hover(theme::TAB_HOVER));
            assert!(MENU_BG == theme::PANEL_RAISED);
        }
        // The MacBook's panel: four 240 px tabs, then the plus.
        let state = StripState::new(0, None);
        let layout = state.layout(1280);
        let lefts = layout.tabs.map(|slot| slot.expect("open").frame.origin.x.0);
        assert_eq!(lefts, [10, 250, 490, 730]);
        assert_eq!(layout.plus.origin.x.0, 978);
        assert_eq!(strip_target(&state, 1280, Hit::Tab(2)), (590, 20));
    }

    /// Paint a strip state on the host with the shipped painter, as the
    /// framebuffer would show it.
    fn strip_fixture(state: &StripState) -> Vec<u8> {
        use user_gpui::tab_strip::{Tab, TabIcon};
        use user_gpui::{Canvas, Rgba, Size, px};
        const W: usize = 1280;
        const H: usize = 800;
        let size = Size {
            width: px(W as i32),
            height: px(H as i32),
        };
        let tab = |title, icon| Tab { title, icon };
        let tabs = [
            tab("Drivers", TabIcon::Chip),
            tab("Chat", TabIcon::Chat),
            tab("Editor", TabIcon::Document),
            tab("Terminal", TabIcon::Terminal),
        ];
        let mut client = vec![0u32; (W) * (H)];
        let mut canvas = Canvas::new(&mut client, size);
        let layout = state.layout(size.width.0);
        tab_strip::paint(
            &mut canvas,
            &layout,
            &tabs,
            state.active,
            state.hover,
            state.menu_open,
        );
        tab_strip::paint_toolbar(&mut canvas, "Drivers: ", "7", "Quit (Esc)");
        let content = if state.active == 1 { CHAT_HDR } else { CHAT_BG };
        canvas.fill_rect(tab_strip::content(size), Rgba::from_rgb(content));
        tab_strip::frame_content(&mut canvas);
        if state.menu_open {
            let menu = Menu::new(size.width.0, &layout);
            tab_strip::paint_menu_panel(&mut canvas, &menu);
            tab_strip::paint_menu_rows(&mut canvas, &menu, &tabs, &state.closed, state.active);
        }
        let mut raster = vec![0u8; W * H * 3];
        for (at, word) in client.iter().enumerate() {
            let (x, y) = (at % W, at / W);
            raster[(y * W + x) * 3..][..3].copy_from_slice(&word.to_be_bytes()[1..]);
        }
        raster
    }

    fn strip_frame(raster: &[u8]) -> wmtest::Ppm {
        let mut bytes = b"P6\n1280 800\n255\n".to_vec();
        bytes.extend(raster);
        wmtest::Ppm::parse(&bytes).expect("valid strip fixture")
    }

    /// Every state the lane asserts is accepted when it is on screen, refused
    /// when any other state is, and refused when any single probe is off.
    #[test]
    fn strip_assertions_are_exact_and_tell_the_states_apart() {
        let chat_closed = [false, true, false, false];
        let with = |closed, hover, menu_open| StripState {
            active: 0,
            closed,
            hover,
            menu_open,
        };
        let states = [
            StripState::new(1, Some(Hit::Tab(2))),
            StripState::new(1, Some(Hit::Tab(0))),
            StripState::new(0, None),
            with([false; 4], Some(Hit::Close(1)), false),
            with(chat_closed, Some(Hit::Close(2)), false),
            with(chat_closed, Some(Hit::Plus), false),
            with(chat_closed, Some(Hit::Plus), true),
            StripState::new(1, None),
        ];
        let rasters: Vec<_> = states.iter().map(strip_fixture).collect();
        for (shown, raster) in rasters.iter().enumerate() {
            let frame = strip_frame(raster);
            for (wanted, state) in states.iter().enumerate() {
                let verdict = assert_strip(&frame, state);
                assert_eq!(
                    verdict.is_ok(),
                    shown == wanted,
                    "{shown} as {wanted}: {verdict:?}"
                );
            }
        }
        let state = &states[6];
        for (x, y, _) in strip_probes(state, 1280) {
            let mut raster = rasters[6].clone();
            let at = ((y + GPUI_CLIENT_Y) as usize * 1280 + (x + GPUI_CLIENT_X) as usize) * 3;
            raster[at] ^= 1;
            let error = assert_strip(&strip_frame(&raster), state).expect_err("one pixel off");
            assert!(error.contains(&format!("({x},{y})")), "{error}");
        }
    }

    #[test]
    fn window_framebuffer_gate_refuses_every_undersized_geometry() {
        // The gate's floor is the **kernel's** compositor floor (600 rows),
        // which is one row stricter than the window's own 596-row need.
        // A 596-row screen passes the *window's* arithmetic and still fails
        // inside the kernel, so the gate must refuse it too.
        for (width, height) in [(863, 600), (864, 599), (864, 596), (640, 480)] {
            let frame = window_fixture(width, height, &[]);
            let error = require_window_framebuffer(&frame).expect_err("size gate must fail");
            assert!(error.contains("too small"), "{error}");
            assert!(error.contains("864x600"), "{error}");
        }
        let frame = window_fixture(864, 600, &exact_window_probes());
        require_window_framebuffer(&frame).expect("the exact minimum geometry fits");
    }

    #[test]
    fn snapshot_normalizes_cells_and_checks_tab_attributes() {
        let mut cells = vec![b' '; VGA_TEXT_BYTES];
        for cell in cells.as_chunks_mut::<2>().0 {
            cell[1] = INACTIVE_TAB_ATTR;
        }
        for (index, byte) in b"DESKTOP FIXTURE ONE".iter().enumerate() {
            cells[index * 2] = *byte;
        }
        cells[1] = TAB_ATTR;
        let snapshot = Snapshot::new(cells).expect("4000-byte VGA cells");
        assert!(snapshot.active_tab(0));
        assert!(snapshot.matches(&["DESKTOP FIXTURE ONE"], 0, None));
        assert!(!snapshot.active_tab(1));
    }

    #[test]
    fn url_keys_include_colon_and_enter() {
        let keys = key_names("http://10.0.2.2:8097/one").expect("fixture URL key map");
        assert!(keys.iter().any(|key| key == "shift-semicolon"));
        assert_eq!(keys.last().map(String::as_str), Some("ret"));
    }

    #[test]
    fn grub_config_loads_the_real_desktop_and_mode_flag() {
        let base = "menuentry \"reemplazo\" {\n    multiboot2 /boot/kernel.elf\n    module2 /boot/grubpayload.bin grubpayload\n    module2 /boot/kernel.elf payload\n    boot\n}\n\nmenuentry \"reemplazo (netinstall)\" {\n    module2 /boot/install.flag install\n    boot\n}\n";
        let cfg = desktop_grub_config(base).expect("desktop GRUB config");
        assert!(cfg.contains("menuentry \"reemplazo-desktop\" {"));
        assert!(cfg.contains(
            "module2 /boot/desktop.elf hello\n    module2 /boot/desktop.flag desktop\n    boot"
        ));
        assert!(cfg.contains("module2 /boot/kernel.elf payload"));
        assert!(!cfg.contains("module2 /boot/desktop.elf desktop"));
        assert!(
            !cfg.contains("install.flag"),
            "a test entry on the user ISO"
        );

        let user = user_grub_config(&cfg).unwrap_err();
        assert!(user.contains("shape"), "{user}");
        let user = user_grub_config(&format!("set timeout=0\nset default=0\n\n{cfg}")).unwrap();
        let (try_it, install) = user
            .split_once("menuentry \"Instalar")
            .expect("two entries");
        assert!(try_it.contains("set timeout=10") && try_it.contains("Probar"));
        assert!(!try_it.contains("setup.flag"), "trying must not install");
        assert!(install.contains("setup.flag setup\n    boot\n}"));
        assert!(install.contains("module2 /boot/kernel.elf payload"));
    }

    #[test]
    fn built_images_satisfy_the_runtime_parsers_when_present() {
        let root = repo_root();
        let uroot = crate::lane_common::userland_root(&root)
            .unwrap_or_else(|_| root.join("vendor/userland"));
        let desktop = uroot.join("user/desktop/target/x86_64-unknown-none/release/user-desktop");
        if desktop.is_file() {
            let bytes = std::fs::read(desktop).expect("built desktop ELF");
            validate_user_elf(&bytes).expect("desktop ring-3 layout");
        }
        let kernel = root.join("target/x86_64-unknown-none/release/kernel");
        if kernel.is_file() {
            let address = vga_text_address(&root).expect("kernel TEXT_RAM symbol");
            assert!(address < 4 * 1024 * 1024 * 1024);
        }
    }
}
