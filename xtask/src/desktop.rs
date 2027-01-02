//! Build-time and HMP support for the real ring-3 desktop ISO.

use super::*;

use mmpolicy::latency::Breach;

pub(crate) mod downloads;
mod drive;
pub(crate) mod driver_load;
mod hotplug;
pub(crate) mod installed;
pub(crate) mod lowmem;
pub(crate) mod many;
#[cfg(test)]
mod painted;
mod pointer;
pub(crate) mod remote;
mod screen;
mod stalls;
mod system;
pub(crate) mod temporary;
pub(crate) mod trial;
pub(crate) mod video;
use std::process::ChildStdin;
use user_gpui::tab_strip::{Hit, Layout, Menu};

/// One `LAT_BREACH` line of the kernel, and how many there were by then. Every
/// breach has its line. A number that cannot be read is the largest there is.
fn latency_breach<'a>(line: &'a str, kind: &str) -> Option<(Breach<&'a str>, u64)> {
    let rest = line.strip_prefix("LAT_BREACH ")?.strip_prefix(kind)?;
    let us = rest.strip_prefix('=')?.split_once("us ");
    let number = |text: Option<&str>| text.and_then(|t| t.parse().ok()).unwrap_or(u64::MAX);
    let breach = Breach {
        us: number(us.map(|(us, _)| us)),
        cause: us
            .and_then(|(_, rest)| rest.strip_prefix("cause=")?.split(' ').next())
            .unwrap_or(""),
    };
    let times = number(line.rsplit_once("times=").map(|(_, times)| times));
    Some((breach, times))
}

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
    let entry = entry
        .replacen(title, "menuentry \"Probar reemplazo sin instalar\" {", 1)
        .replacen(
            "    boot\n",
            "    module2 /boot/desktop.flag account\n    boot\n",
            1,
        );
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
const BOOT_TIMEOUT: Duration = Duration::from_secs(80);
const KEY_STEP_TIMEOUT: Duration = Duration::from_secs(30);
const MONITOR_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const WINDOW_MARKER: &str = "DESKTOP_WINDOW_OK";

/// Framebuffer geometry (from kernel's compositor requirements).
const WINDOW_FRAMEBUFFER_WIDTH: usize = 864;
const WINDOW_FRAMEBUFFER_HEIGHT: usize = 600;

/// The lane's HMP channel.
pub(crate) struct Hmp {
    stream: TcpStream,
}

impl Hmp {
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

struct Observer {
    /// The machine's serial input, for a lane that types there.
    serial: Option<ChildStdin>,
    rx: mpsc::Receiver<String>,
    lines: Vec<String>,
    graphics: bool,
    window_marker: bool,
    fatal: bool,
}

impl Observer {
    fn new(rx: mpsc::Receiver<String>) -> Self {
        Self {
            serial: None,
            rx,
            lines: Vec::new(),
            graphics: false,
            window_marker: false,
            fatal: false,
        }
    }

    fn record(&mut self, line: String) {
        println!("desktop| {line}");
        self.graphics |= line.starts_with("fb:") && line.contains("x32");
        self.window_marker |= line.trim_end() == WINDOW_MARKER;
        self.fatal |= line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC");
        self.lines.push(line);
    }

    /// Type a byte on the serial console. `key_read` maps LF to Enter.
    fn type_byte(&mut self, byte: u8) -> Result<(), String> {
        let serial = self.serial.as_mut().ok_or("no serial input")?;
        serial
            .write_all(&[byte])
            .and_then(|()| serial.flush())
            .map_err(|e| format!("type {byte:#x}: {e}"))
    }

    /// Wait for a line after the first `mark` that starts with `wanted`.
    fn wait_after(
        &mut self,
        mark: usize,
        wanted: &str,
        deadline: Instant,
    ) -> Result<String, String> {
        let mut next = mark;
        loop {
            while let Some(line) = self.lines.get(next) {
                if line.starts_with(wanted) {
                    return Ok(line.trim_end().into());
                }
                next += 1;
            }
            if self.fatal {
                return Err(format!("fatal serial output while waiting for {wanted:?}"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.record(line),
                Err(_) => return Err(format!("no serial line {wanted:?}")),
            }
        }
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

    /// The kernel's report of how long it left somebody waiting, up to now. It
    /// comes every few seconds. Any breach of a bound is an error.
    fn check_latency(&mut self, label: &str) -> Result<(), String> {
        const REPORT: Duration = Duration::from_secs(30);
        self.drain();
        let mark = self.lines.len();
        let deadline = Instant::now() + REPORT;
        while !self.lines[mark..].iter().any(|l| l.starts_with("LAT_MAX ")) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => self.record(line),
                Err(_) => return Err("the kernel did not report its latency".into()),
            }
        }
        let worst = self.lines.iter().rfind(|l| l.starts_with("LAT_MAX "));
        let worst = worst.map_or("", |line| line.trim_end());
        println!("{label}: {worst}");
        self.breaches()
    }

    /// Any wait over its bound is an error.
    fn breaches(&self) -> Result<(), String> {
        for kind in ["irq", "sched", "input"] {
            let lines = self.lines.iter().map(|line| line.trim_end());
            let (breaches, times): (Vec<_>, Vec<_>) =
                lines.filter_map(|line| latency_breach(line, kind)).unzip();
            if let Some(times) = times.into_iter().max() {
                return Err(format!(
                    "somebody waited too long, {times} times ({kind}): {breaches:?}"
                ));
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
}

/// [`capture_window`] for the lanes that measure latency. QEMU writes the file
/// with its devices locked, which the machine would count as a stall of its own
/// (`LAT_MAX`); stopped, its clocks stand still. Stopping throws away the network
/// packets that QEMU holds for the machine, so the other lanes do not.
fn capture_stopped(
    hmp: &mut Hmp,
    dump_host: &Path,
    dump_monitor: &str,
) -> Result<wmtest::Ppm, String> {
    let command = |hmp: &mut Hmp, line: &str| {
        hmp.command(line)
            .map(drop)
            .map_err(|e| format!("HMP {line} failed: {e}"))
    };
    command(hmp, "stop")?;
    let frame = capture_window(hmp, dump_host, dump_monitor);
    command(hmp, "cont")?;
    frame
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

/// `desktoptest`: the desktop and its programs on an image without a disk
/// (issue #42).
pub(crate) fn desktoptest(root: &Path) -> bool {
    crate::qemu::count_instructions();
    if !build::iso_desktop(root) {
        return false;
    }
    let started = |label: &'static str,
                   programs: &'static [&'static str],
                   steps: &dyn Fn(&mut drive::Desk<'_>) -> Result<(), String>| {
        let iso_dir = root.join("target/iso-root");
        let container = vm_container(root, label);
        let iso = iso_dir.join("os.iso");
        let mut invocation =
            qemu_invocation(root, &iso, &container, &[], &[]).ok_or("cannot prepare QEMU")?;
        if label == many::LABEL {
            many::less_memory(&mut invocation.1, many::MEMORY)?;
        }
        if label == system::LABEL {
            system::may_restart(&mut invocation.1)?;
        }
        if label == hotplug::LABEL {
            hotplug::only_usb(&mut invocation.1)?;
        }
        let port = monitor_port(root);
        let drive = |observer: &mut Observer, monitor_dir: &str| {
            if !observer.wait_boot(Instant::now() + BOOT_TIMEOUT) {
                return Err(
                    "boot markers incomplete (including the direct-RGB framebuffer proof)".into(),
                );
            }
            let bench = drive::Bench {
                port,
                iso_dir: &iso_dir,
                monitor_dir,
                label,
                programs,
                tolerance: 0,
            };
            steps(&mut drive::Desk::start(bench, observer)?)
        };
        video::boot(root, &iso_dir, label, true, invocation, drive).map(drop)
    };
    // A QEMU of the host has nobody to listen for it.
    let server = (!crate::qemu::host_qemu()).then(|| vm_container(root, "desktoptest"));
    let first = |desk: &mut drive::Desk<'_>| interactions(desk, server.as_deref());
    if let Err(e) = started("desktoptest", &LANE_PROGRAMS, &first) {
        eprintln!("desktoptest: FAIL — {e}");
        return false;
    }
    if let Err(e) = started(system::LABEL, &LANE_PROGRAMS, &system::power_off) {
        eprintln!("desktoptest: FAIL — {}: {e}", system::LABEL);
        return false;
    }
    if let Err(e) = started(hotplug::LABEL, &LANE_PROGRAMS, &hotplug::interactions) {
        eprintln!("desktoptest: FAIL — {}: {e}", hotplug::LABEL);
        return false;
    }
    println!("desktoptest: one program after another: passed; now as many as the memory can hold");
    let names = many::names();
    if !build::iso_desktop_with_copies(root, names) {
        return false;
    }
    if let Err(e) = started(many::LABEL, names, &many::interactions) {
        eprintln!("desktoptest: FAIL — {}: {e}", many::LABEL);
        return false;
    }
    println!(
        "desktoptest: PASS — nothing starts by itself; programs open, switch, save, crash and close alone, and give all their memory back; tabs change places with the keys and the pointer; the settings are a tab and speak three languages, the kernel's log is on the screen, and the computer goes off after a yes"
    );
    true
}

/// What the menu lists on the lanes' images, and on the one for people. The
/// desktop leaves DRIVERS out of it, which every image has, so the lanes' have
/// that program a second time, as DEVICES.
const LANE_PROGRAMS: [&str; 2] = ["Devices", "Testapp"];
const USER_PROGRAMS: [&str; 0] = [];
/// With DRIVERS.
const LANE_IMAGE_PROGRAMS: usize = LANE_PROGRAMS.len() + 1;
const USER_IMAGE_PROGRAMS: usize = USER_PROGRAMS.len() + 1;
/// The row and the tab of that program.
const DRIVERS: usize = 0;
const TESTAPP: usize = 1;
/// The first line of a new file of TESTAPP.
const NOTES_LINE: &str = "reemplazo user editor";
/// And of one that TESTAPP made shorter.
const SHORT_LINE: &str = "reemplazo";
const SAVED: &str = "testapp: saved /APP/TESTAPP/NOTES.TXT readback=ok";
const SHORTENED: &str = "testapp: shortened /APP/TESTAPP/NOTES.TXT readback=ok";
/// A key of TESTAPP that writes its file whole, always with the same text.
#[derive(Clone, Copy)]
struct Save {
    key: &'static str,
    /// What it writes, without the line feed at the end.
    notes: &'static str,
    done: &'static str,
}

/// Each proves something only when the file had the text of the other: a save that
/// was lost would leave what is expected.
const LONGER: Save = Save {
    key: "ret",
    notes: NOTES_LINE,
    done: SAVED,
};
/// It also has to cut the file (`O_TRUNC`).
const SHORTER: Save = Save {
    key: "left",
    notes: SHORT_LINE,
    done: SHORTENED,
};
const TEMPORARY: &str = "testapp: files are only in memory";
const RENAMED: &str = "testapp: renamed /APP/TESTAPP/HELLO.TXT to /DOC/README.TXT";
const SILENT: &str = "Testapp did not respond and was closed.";
const CRASHED: &str = "Testapp failed and was closed.";
/// How often each program is opened and closed, and the menu.
const ROUNDS: usize = 8;
const MENUS: usize = 300;

/// `server` is the container, where somebody can listen.
fn interactions(desk: &mut drive::Desk<'_>, server: Option<&str>) -> Result<(), String> {
    // Nothing starts by itself while nobody touches the machine.
    let line = desk.line(0, "USER_RUN_OK pid=")?;
    let desktop_pid: u32 = line
        .trim_start_matches("USER_RUN_OK pid=")
        .split(' ')
        .next()
        .and_then(|pid| pid.parse().ok())
        .ok_or("the kernel did not name the desktop's process")?;
    let listed = format!("apps: {LANE_IMAGE_PROGRAMS} programs in the boot module");
    desk.line(0, &listed)?;
    std::thread::sleep(Duration::from_secs(5));
    desk.nothing_started()?;
    desk.home()?;
    // Esc on the home screen does nothing; the desktop has no way out.
    desk.key("esc")?;
    std::thread::sleep(Duration::from_secs(1));
    desk.look("home-after-esc")?;
    pointer::leaves_no_trail(desk)?;

    // The menu lists the programs, without DRIVERS, and starts none; Esc
    // closes it.
    desk.open_menu("menu")?;
    desk.key("esc")?;
    desk.shown.menu = None;
    desk.look("menu-closed")?;
    desk.nothing_started()?;

    desk.open_menu("menu-again")?;
    desk.open_row(DRIVERS)?;
    desk.drivers("drivers")?;
    // A process number says how many processes came before it.
    let first = desk.close_tab(0)?;
    if first.pid != desktop_pid + 1 {
        return Err(format!(
            "the first program is process {} and the desktop {desktop_pid}: something ran in between",
            first.pid
        ));
    }
    desk.look("home-again")?;

    // Two programs, each in its tab. This image has no disk, and the person
    // has to know.
    desk.open_menu("menu-home")?;
    desk.open_row(DRIVERS)?;
    desk.open_menu("menu-one-open")?;
    desk.open_row(TESTAPP)?;
    desk.testapp("testapp", NOTES_LINE, Some(""))?;
    desk.line(0, "files: no disk to keep them on, they are temporary")?;

    // Keys reach the program, and letters change nothing: the copy is as long
    // as the text was. A hidden program keeps what it had.
    desk.observer.type_byte(b'x')?;
    desk.clipboard("clipboard", NOTES_LINE)?;
    let mark = desk.mark();
    desk.key("ctrl-x")?;
    let cut = drive::clipboard_line("Cortado", NOTES_LINE);
    desk.line(mark, &cut)?;
    desk.testapp("cut", "", Some(&cut))?;
    desk.click_tab(DRIVERS)?;
    desk.drivers("switched-to-drivers")?;
    desk.observer.type_byte(b'\t')?;
    desk.next_tab();
    desk.testapp("kept-while-hidden", "", Some(&cut))?;
    desk.key("tab")?;
    desk.next_tab();
    desk.drivers("next-tab-goes-round")?;
    desk.click_tab(TESTAPP)?;
    desk.testapp("back-to-testapp", "", Some(&cut))?;
    // Esc is the program's, and this one does nothing with it.
    desk.key("esc")?;
    std::thread::sleep(Duration::from_secs(1));
    desk.testapp("esc-in-testapp", "", Some(&cut))?;

    // Saved longer and then shorter: the old end must not stay in the file.
    // Another process reads it.
    let mark = desk.mark();
    desk.observer.type_byte(b'\n')?;
    desk.line(mark, SAVED)?;
    desk.line(mark, TEMPORARY)?;
    desk.testapp("saved", NOTES_LINE, Some(SAVED))?;
    desk.save("shorter", SHORTER)?;
    let reopen = |desk: &mut drive::Desk<'_>, step: &str, notes: &str| {
        desk.close_tab(TESTAPP)?;
        desk.drivers(&format!("drivers-before-{step}"))?;
        desk.open_menu(&format!("menu-before-{step}"))?;
        desk.open_row(TESTAPP)?;
        desk.testapp(step, notes, Some(""))
    };
    reopen(desk, "read-again", SHORT_LINE)?;

    // What one process copied another pastes, and the file stays as it is.
    let mark = desk.mark();
    desk.key("ctrl-v")?;
    let pasted = drive::clipboard_line("Pegado", NOTES_LINE);
    desk.line(mark, &pasted)?;
    desk.testapp("pasted-from-another", NOTES_LINE, Some(&pasted))?;
    reopen(desk, "paste-is-not-saved", SHORT_LINE)?;

    // The longer text gets to the next process too.
    desk.save("longer", LONGER)?;
    reopen(desk, "longer-again", NOTES_LINE)?;
    desk.save("shorter-again", SHORTER)?;
    // Closing the tab at the left leaves the active one alone.
    desk.close_tab(DRIVERS)?;
    desk.park()?;
    desk.testapp("left-tab-closed", SHORT_LINE, Some(SHORTENED))?;
    desk.close_tab(0)?;
    desk.look("last-tab-closed")?;

    // The same program again and again: its memory comes back whole.
    let mut free = [0; 2];
    for row in [DRIVERS, TESTAPP] {
        let mut rounds = Vec::new();
        for _ in 0..ROUNDS {
            desk.open_digit(row)?;
            rounds.push(desk.close_tab(0)?);
        }
        println!("desktoptest: {}: {rounds:?}", LANE_PROGRAMS[row]);
        let same = |r: &drive::Returned| (r.freed, r.free) == (rounds[1].freed, rounds[1].free);
        if !rounds[1..].iter().all(same) {
            return Err(format!("the free memory changes: {rounds:?}"));
        }
        free[row] = rounds[1].free;
    }
    if free[DRIVERS] != free[TESTAPP] {
        return Err(format!(
            "the programs leave different free memory: {free:?}"
        ));
    }
    desk.look("home-after-rounds")?;

    // Keys while the mouse moves: none is lost and none changes its place.
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("shortened-file", SHORT_LINE, Some(""))?;
    desk.clipboard_while("keys-while-moving", SHORT_LINE, 7, |desk| {
        (0..12).try_for_each(|step| {
            let sign = if step < 6 { -1 } else { 1 };
            desk.nudge(9 * sign, 7 * sign)
        })
    })?;
    desk.park()?;
    desk.look("parked-after-moving")?;

    // The menu above a program, more often than the addresses for new surfaces
    // would last (about 24 times), and it still works.
    desk.exercise_menu(MENUS)?;
    desk.open_menu("menu-after-many")?;
    desk.open_row(DRIVERS)?;
    desk.drivers("drivers-after-many")?;

    // A crash closes that tab and nothing else, and gives the memory back too.
    desk.click_tab(0)?;
    crash(desk)?;
    desk.drivers("crash-leaves-drivers")?;
    desk.close_tab(0)?;
    desk.look("home-after-crash")?;
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("opens-after-crash", SHORT_LINE, Some(""))?;
    let returned = crash(desk)?;
    if returned.free != free[TESTAPP] {
        return Err(format!(
            "after a crash {} frames are free, not {}",
            returned.free, free[TESTAPP]
        ));
    }
    desk.look("home-with-notice")?;

    let ended = busy_program(desk)?;
    let returned = desk.close_tab(0)?;
    if returned.free != free[DRIVERS] {
        return Err(format!(
            "after a busy program {} frames are free, not {}",
            returned.free, free[DRIVERS]
        ));
    }
    desk.look("home-after-busy")?;
    let returned = stalls::sleeping_program(desk)?;
    if returned.free != free[TESTAPP] {
        return Err(format!(
            "after a sleeping program {} frames are free, not {}",
            returned.free, free[TESTAPP]
        ));
    }
    desk.look("home-after-sleep")?;
    let returned = stalls::all_its_memory(desk)?;
    if returned.free != free[TESTAPP] {
        return Err(format!(
            "after a program took its memory {} frames are free, not {}",
            returned.free, free[TESTAPP]
        ));
    }
    desk.look("home-after-memory")?;
    let returned = stalls::waiting_threads(desk, SHORT_LINE)?;
    if returned.free != free[TESTAPP] {
        return Err(format!(
            "after waiting threads {} frames are free, not {}",
            returned.free, free[TESTAPP]
        ));
    }
    desk.look("home-after-threads")?;
    let returned = stalls::everybody_computes(desk, SHORT_LINE, server)?;
    if returned.free != free[TESTAPP] {
        return Err(format!(
            "after everybody computed {} frames are free, not {}",
            returned.free, free[TESTAPP]
        ));
    }
    desk.look("home-after-computing")?;
    let returned = own_files_only(desk, SHORT_LINE)?;
    if returned.free != free[TESTAPP] {
        return Err(format!(
            "after the questions {} frames are free, not {}",
            returned.free, free[TESTAPP]
        ));
    }
    desk.look("home-after-questions")?;

    desk.observer.drain();
    let count = |wanted: &str| {
        let lines = desk.observer.lines.iter();
        lines.filter(|line| line.contains(wanted)).count()
    };
    // Two crashes and one busy program were asked for, and nothing else.
    for (line, times) in [
        ("USER_FAULT: ", 2),
        ("did not answer", usize::from(ended)),
        ("did not end", 0),
        ("cannot open", 0),
        ("dropped", 0),
    ] {
        if count(line) != times {
            return Err(format!("{line:?} is {} times in the log", count(line)));
        }
    }
    desk.observer.check_latency("desktoptest")
}

/// TESTAPP can use its own files alone, and the documents only while it runs and
/// after the person says yes in the desktop's question. From the home screen and
/// back to it.
fn own_files_only(desk: &mut drive::Desk<'_>, notes: &str) -> Result<drive::Returned, String> {
    let refused = |desk: &mut drive::Desk<'_>, doc: i32| {
        desk.says(
            "shift-9",
            &format!(
                "testapp: outside read=-13 doc={doc} create=-13 unlink=-13 rename=-13 \
                 spawn=-13 roots=-13"
            ),
        )
    };
    let up_refused = format!("{RENAMED} errno=-13");
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("own-files", notes, Some(""))?;
    refused(desk, -13)?;
    desk.says("up", &up_refused)?;
    // There is no folder for the downloads on this volume.
    desk.says("shift-0", "testapp: folder errno=-14")?;

    desk.ask_for_documents("asks")?;
    desk.says("ret", "testapp: folder errno=-13")?;
    desk.testapp("after-no", notes, Some("testapp: folder errno=-13"))?;
    refused(desk, -13)?;

    // What cannot be allowed yet does nothing, and neither do letters.
    desk.ask_for_documents("asks-again")?;
    let mark = desk.mark();
    desk.press_button(drive::Button::Always)?;
    desk.observer.type_byte(b'1')?;
    desk.park()?;
    desk.question("still-asks", drive::Button::No)?;
    if desk.has_line(mark, "testapp: folder") {
        return Err("the question was answered without the person".into());
    }
    desk.press_button(drive::Button::Once)?;
    desk.line(mark, "testapp: folder /DOC errno=0")?;
    desk.park()?;
    desk.testapp("after-yes", notes, Some("testapp: folder /DOC errno=0"))?;
    refused(desk, 0)?;
    desk.says("up", RENAMED)?;
    desk.close_tab(0)?;

    // The yes was for that time.
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("own-files-again", notes, Some(""))?;
    refused(desk, -13)?;
    desk.says("up", &up_refused)?;
    desk.close_tab(0)
}

/// While TESTAPP computes for thirty seconds and answers nobody, the pointer
/// moves, the menu opens and so does the tab of another program. From the home
/// screen to a tab with DRIVERS alone. The answer is whether the shell ended
/// TESTAPP: it does if two seconds go by without an answer, and how much was
/// left of the thirty depends on the host.
fn busy_program(desk: &mut drive::Desk<'_>) -> Result<bool, String> {
    desk.open_digit(TESTAPP)?;
    desk.point_plus()?;
    desk.look("before-busy")?;
    let mark = desk.mark();
    desk.key("pgdn")?;
    desk.line(mark, "testapp: cpu loop start")?;
    desk.travel((0, 200))?;
    desk.look("busy-pointer-away")?;
    desk.travel((0, -200))?;
    desk.click_plus()?;
    desk.look("busy-menu")?;
    desk.press_row_nearby("busy-new-tab", DRIVERS)?;
    if desk.has_line(mark, "testapp: cpu loop end") {
        return Err("the program was no longer busy: this proves nothing".into());
    }
    desk.line(mark, "desktop: opened DEVICES")?;
    desk.park()?;
    let ended = desk.has_line(mark, "desktop: TESTAPP did not answer");
    println!("desktoptest: the busy program was ended: {ended}");
    if ended {
        desk.returned(mark)?;
        desk.silent(0, SILENT);
        desk.drivers("after-busy")?;
    } else {
        desk.line(mark, "testapp: cpu loop end")?;
        desk.drivers("after-busy")?;
        desk.close_tab(0)?;
    }
    Ok(ended)
}

/// Make TESTAPP, in the active tab, write to address 0.
fn crash(desk: &mut drive::Desk<'_>) -> Result<drive::Returned, String> {
    let mark = desk.mark();
    desk.key("delete")?;
    for line in [
        "testapp: page fault now",
        "USER_FAULT: ",
        "desktop: TESTAPP crashed",
    ] {
        desk.line(mark, line)?;
    }
    desk.crashed(CRASHED);
    desk.returned(mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_latency_line_is_read_as_the_kernel_writes_it() {
        let line = "LAT_BREACH irq=75900us cause=41 bound=20000us times=2";
        let (breach, times) = latency_breach(line, "irq").expect("a breach");
        assert_eq!((breach.us, breach.cause, times), (75_900, "41", 2));
        assert!(latency_breach(line, "sched").is_none());
        assert!(latency_breach("LAT_MAX irq=1us", "irq").is_none());
        let (cut, times) = latency_breach("LAT_BREACH irq=75", "irq").expect("a breach");
        assert_eq!((cut.us, cut.cause, times), (u64::MAX, "", u64::MAX));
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
        assert!(try_it.contains("desktop.flag account\n    boot\n}"));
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
