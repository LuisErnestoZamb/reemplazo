//! Build-time and HMP support for the real ring-3 desktop ISO.

use super::*;
use std::process::ChildStdin;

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
const SESSION_TIMEOUT: Duration = Duration::from_secs(110);
const BOOT_TIMEOUT: Duration = Duration::from_secs(40);
const KEY_STEP_TIMEOUT: Duration = Duration::from_secs(15);
const NETWORK_STEP_TIMEOUT: Duration = Duration::from_secs(30);
const MONITOR_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const TAB_ATTR: u8 = 0x70;
const INACTIVE_TAB_ATTR: u8 = 0x1f;
const TAB_STARTS: [usize; 4] = [0, 9, 20, 33];

struct Hmp {
    stream: TcpStream,
}

impl Hmp {
    fn connect(root: &Path, deadline: Instant) -> std::io::Result<Self> {
        let addr = ("127.0.0.1", monitor_port(root));
        loop {
            match TcpStream::connect(addr) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
                    stream.set_write_timeout(Some(MONITOR_COMMAND_TIMEOUT))?;
                    let mut this = Self { stream };
                    this.read_prompt(deadline)?;
                    return Ok(this);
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

    fn command(&mut self, command: &str) -> std::io::Result<String> {
        self.stream.write_all(command.as_bytes())?;
        self.stream.write_all(b"\n")?;
        self.stream.flush()?;
        self.read_prompt(Instant::now() + MONITOR_COMMAND_TIMEOUT)
    }

    fn key(&mut self, key: &str) -> std::io::Result<()> {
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
    fatal: bool,
}

impl Observer {
    fn new(rx: mpsc::Receiver<String>) -> Self {
        Self {
            rx,
            lines: Vec::new(),
            graphics: false,
            saved: false,
            fatal: false,
        }
    }

    fn record(&mut self, line: String) {
        println!("desktoptest| {line}");
        self.graphics |= line.starts_with("fb:") && line.contains("x32");
        self.saved |= line.contains("desktop: saved /NOTES.TXT readback=ok");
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
    text_address: u64,
    session_deadline: Instant,
) -> Result<(), String> {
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

    wait!(
        "initial-chat",
        0,
        &["opencode-like ring-3 chat", "sin endpoint - crea /AI.CFG"],
        None,
        KEY_STEP_TIMEOUT,
    )?;

    serial_key(serial, b'\t').map_err(|e| format!("send Tab/chat→editor: {e}"))?;
    wait!(
        "editor",
        1,
        &["reemplazo user editor"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    hmp.key("end").map_err(|e| format!("send End: {e}"))?;
    serial_line(serial, "-desktop42").map_err(|e| format!("type editor text: {e}"))?;
    wait!(
        "editor-typed",
        1,
        &["reemplazo user editor-desktop42"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    serial_key(serial, 0x1b).map_err(|e| format!("send Esc/save: {e}"))?;
    wait!(
        "chat-after-save",
        0,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    observer.drain();
    if !observer.saved {
        return Err("editor save did not report a byte-exact fresh-open readback".into());
    }

    serial_key(serial, b'\t').map_err(|e| format!("send Tab/chat→editor: {e}"))?;
    wait!(
        "editor-readback-note",
        1,
        &[
            "reemplazo user editor-desktop42",
            "guardado y releido /NOTES.TXT",
        ],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    // Shorten the saved document and save again. This is the O_TRUNC
    // regression: a stale suffix must survive neither the fresh readback nor
    // the next editor render.
    for _ in 0.."-desktop42".len() {
        serial_key(serial, 0x08).map_err(|e| format!("send Backspace/truncate: {e}"))?;
    }
    serial_key(serial, 0x1b).map_err(|e| format!("send Esc/truncate save: {e}"))?;
    wait!(
        "chat-after-truncate-save",
        0,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    serial_key(serial, b'\t').map_err(|e| format!("send Tab/reopen truncated: {e}"))?;
    let truncated = wait!(
        "editor-truncated-readback",
        1,
        &["reemplazo user editor", "guardado y releido /NOTES.TXT"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    if truncated.text.contains("-desktop42") {
        return Err("O_TRUNC left the old suffix in the saved file".into());
    }

    serial_key(serial, b'\t').map_err(|e| format!("send Tab/editor→terminal: {e}"))?;
    wait!(
        "terminal",
        2,
        &["reemplazo terminal - type help"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    serial_line(serial, "echo TERMINAL_ROUNDTRIP_42")
        .map_err(|e| format!("type terminal echo: {e}"))?;
    wait!(
        "terminal-echo",
        2,
        &[],
        Some(("TERMINAL_ROUNDTRIP_42", 2)),
        KEY_STEP_TIMEOUT,
    )?;

    serial_key(serial, b'\t').map_err(|e| format!("send Tab/terminal→browser: {e}"))?;
    wait!(
        "browser-initial",
        3,
        &["Browser real HTTP(S)"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    serial_line(serial, "http://10.0.2.2:8097/one")
        .map_err(|e| format!("type fixture URL: {e}"))?;
    wait!(
        "browser-one",
        3,
        &[
            "DESKTOP FIXTURE ONE",
            "ONE_BODY_ROUNDTRIP",
            "http://10.0.2.2:8097/one",
            "http://10.0.2.2:8097/two",
        ],
        None,
        NETWORK_STEP_TIMEOUT,
    )?;
    serial_key(serial, b'\t').map_err(|e| format!("send Tab/select link: {e}"))?;
    serial_key(serial, b'\n').map_err(|e| format!("send Enter/follow link: {e}"))?;
    wait!(
        "browser-two",
        3,
        &[
            "DESKTOP FIXTURE TWO",
            "TWO_BODY_ROUNDTRIP",
            "http://10.0.2.2:8097/two",
        ],
        None,
        NETWORK_STEP_TIMEOUT,
    )?;
    serial_key(serial, 0x1b).map_err(|e| format!("send Esc/history back: {e}"))?;
    wait!(
        "browser-back-one",
        3,
        &["DESKTOP FIXTURE ONE", "ONE_BODY_ROUNDTRIP"],
        None,
        NETWORK_STEP_TIMEOUT,
    )?;
    serial_key(serial, 0x1b).map_err(|e| format!("send Esc/browser→chat: {e}"))?;
    wait!(
        "final-chat",
        0,
        &["opencode-like ring-3 chat"],
        None,
        KEY_STEP_TIMEOUT,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn drive_desktop(
    root: &Path,
    iso_dir: &Path,
    dump_monitor: String,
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
    let verdict = (|| {
        if !observer.wait_boot(bounded_deadline(session_deadline, BOOT_TIMEOUT)) {
            return Err(
                "desktop boot markers incomplete (including direct-RGB framebuffer proof)".into(),
            );
        }
        let mut hmp = Hmp::connect(root, bounded_deadline(session_deadline, KEY_STEP_TIMEOUT))
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        interactions(
            &mut hmp,
            &mut serial,
            &mut observer,
            iso_dir,
            &dump_host,
            &dump_monitor,
            text_address,
            session_deadline,
        )?;
        observer.drain();
        if !observer.saved {
            return Err("missing saved-file readback log evidence".into());
        }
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

fn verify_fixture_requests(iso_dir: &Path) -> Result<(), String> {
    let path = iso_dir.join("desktop-requests.log");
    let bytes = std::fs::read(&path).map_err(|e| {
        format!(
            "cannot read browser request evidence {}: {e}",
            path.display()
        )
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|e| format!("browser request evidence is not ASCII/UTF-8: {e}"))?;
    let requests: Vec<&str> = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| line.starts_with("GET "))
        .collect();
    let expected = [
        "GET /one HTTP/1.1",
        "GET /two HTTP/1.1",
        "GET /one HTTP/1.1",
    ];
    if requests != expected {
        return Err(format!(
            "browser request sequence was {requests:?}, want {expected:?}"
        ));
    }
    println!("desktoptest: HTTP request evidence /one → /two → /one passed");
    Ok(())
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
    let dump_monitor = if host_backend {
        let path = iso_dir.join("desktop-vga.bin");
        let text = path.display().to_string();
        if text.chars().any(char::is_whitespace) {
            eprintln!("desktoptest: HMP pmemsave path contains whitespace: {text}");
            return false;
        }
        text
    } else {
        "/iso/desktop-vga.bin".into()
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
    // The per-run request log is host-side proof that the rendered pages came
    // from the intended paths, not merely from the responder's sequence.
    let _ = std::fs::remove_file(iso_dir.join("desktop-requests.log"));
    match drive_desktop(root, &iso_dir, dump_monitor, text_address, invocation)
        .and_then(|()| verify_fixture_requests(&iso_dir))
    {
        Ok(()) => {
            println!(
                "desktoptest: PASS — chat/editor/terminal/browser rendered; NOTES.TXT saved and read back; /one → /two → /one fetched"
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
        let base = "menuentry \"reemplazo\" {\n    multiboot2 /boot/kernel.elf\n    module2 /boot/grubpayload.bin grubpayload\n    module2 /boot/kernel.elf payload\n    boot\n}\n";
        let cfg = desktop_grub_config(base).expect("desktop GRUB config");
        assert!(cfg.contains("menuentry \"reemplazo-desktop\" {"));
        assert!(cfg.contains(
            "module2 /boot/desktop.elf hello\n    module2 /boot/desktop.flag desktop\n    boot"
        ));
        assert!(cfg.contains("module2 /boot/kernel.elf payload"));
        assert!(!cfg.contains("module2 /boot/desktop.elf desktop"));
    }

    #[test]
    fn built_images_satisfy_the_runtime_parsers_when_present() {
        let root = repo_root();
        let desktop = root.join("user/desktop/target/x86_64-unknown-none/release/user-desktop");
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
