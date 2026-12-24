//! Interactive QEMU validation for the native kernel window compositor.
//!
//! Every UI transition is produced by real HMP mouse/keyboard input and judged
//! from a fresh `screendump` PPM. No guest-side test hooks or synthetic events.

use super::*;

use mmpolicy::theme;

const BOOT_TIMEOUT: Duration = Duration::from_secs(45);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const SHELL_TIMEOUT: Duration = Duration::from_secs(15);
const SESSION_TIMEOUT: Duration = Duration::from_secs(120);
const MONITOR_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// The target's CPU model and core count: the one lane where the kernel finds a
/// second core to put to sleep.
const CPU_ARGS: [&str; 4] = ["-cpu", "core2duo", "-smp", "2"];

const BOOT_MARKERS: [&str; 13] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "core2: asleep",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "hw: wm mode",
    "mouse: i8042 AUX ready",
    "WM_OK",
];

const DESKTOP: u32 = 0x17324A;
const DESKTOP_RUN: u32 = 0x21445F;
const BORDER_COLOR: u32 = theme::BORDER; // 0x333333
const TITLE_ACTIVE: u32 = 0x2266AA;
const TITLE_INACTIVE: u32 = 0x465565;
const TERMINAL_BG: u32 = theme::SURFACE_SUNKEN; // 0x111111
const TERMINAL_FG: u32 = 0xB7E3C0;
const CURSOR_BLACK: u32 = 0x000000;
const CURSOR_WHITE: u32 = 0xFFFFFF;

/// Generate the one-entry WM configuration without changing the source ISO's
/// ordinary entry. The module argument, not the payload filename, is the flag.
pub(crate) fn wm_grub_config(base: &str) -> Result<String, String> {
    if !base.contains("menuentry \"reemplazo\" {") || !base.contains("    boot\n") {
        return Err("base grub.cfg no longer has the expected reemplazo entry".into());
    }
    let cfg = base.replacen(
        "menuentry \"reemplazo\" {",
        "menuentry \"reemplazo-wm\" {",
        1,
    );
    Ok(cfg.replacen("    boot\n", "    module2 /boot/wm.flag wm\n    boot\n", 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Geometry {
    width: usize,
    height: usize,
    cursor: (i32, i32),
}

fn parse_geometry(line: &str) -> Option<Geometry> {
    let mut fields = line.split_whitespace();
    if fields.next()? != "wm:" {
        return None;
    }
    let (width, height) = fields.next()?.split_once('x')?;
    let cursor_start = line.find("cursor=(")? + "cursor=(".len();
    let cursor_tail = &line[cursor_start..];
    let cursor_end = cursor_tail.find(')')?;
    let cursor = cursor_tail[..cursor_end].split_once(',')?;
    Some(Geometry {
        width: width.parse().ok()?,
        height: height.parse().ok()?,
        cursor: (cursor.0.trim().parse().ok()?, cursor.1.trim().parse().ok()?),
    })
}

struct Observer {
    rx: mpsc::Receiver<String>,
    lines: Vec<String>,
    geometry: Option<Geometry>,
    fatal: bool,
    exited: bool,
}

impl Observer {
    fn new(rx: mpsc::Receiver<String>) -> Self {
        Self {
            rx,
            lines: Vec::new(),
            geometry: None,
            fatal: false,
            exited: false,
        }
    }

    fn record(&mut self, line: String) {
        println!("wmtest| {line}");
        if line.starts_with("wm: ") && line.contains("pitch=") {
            self.geometry = parse_geometry(&line);
        }
        self.fatal |= line.contains("FATAL")
            || line.contains("EXC:")
            || line.contains("PANIC")
            || line.contains("wm: proof refused/failed");
        self.exited |= line.contains("wm: returned");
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
        next == BOOT_MARKERS.len() && self.geometry.is_some() && !self.fatal
    }

    fn wait_escape(&mut self, deadline: Instant) -> Result<(), String> {
        const RETURNED: &str = "wm: returned (Escape), queued drops=0, packet drops=0";
        let mut stage = 0usize;
        while stage < 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(line) = self.rx.recv_timeout(remaining) else {
                return Err("timed out waiting for Escape return and SHELL_OK".into());
            };
            if line.contains("wm: returned") && !line.contains(RETURNED) {
                self.record(line);
                return Err("WM returned for the wrong reason or dropped real input".into());
            }
            if stage == 0 && line.contains(RETURNED) {
                stage = 1;
            } else if stage == 1 && line.contains("SHELL_OK") {
                stage = 2;
            }
            self.record(line);
            if self.fatal {
                return Err("fatal kernel marker during Escape return".into());
            }
        }
        self.drain();
        Ok(())
    }

    fn wait_exact_line(&mut self, expected: &str, deadline: Instant) -> Result<(), String> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(line) = self.rx.recv_timeout(remaining) else {
                return Err(format!(
                    "timed out waiting for exact shell output {expected:?}"
                ));
            };
            let matched = line.trim_end() == expected;
            self.record(line);
            if matched {
                self.drain();
                return Ok(());
            }
            if self.fatal {
                return Err("fatal kernel marker at the returned shell".into());
            }
        }
    }
}

pub(crate) struct Ppm {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pixels: Vec<u32>,
}

impl Ppm {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, String> {
        fn token<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
            loop {
                while bytes.get(*at).is_some_and(u8::is_ascii_whitespace) {
                    *at += 1;
                }
                if bytes.get(*at) == Some(&b'#') {
                    while bytes.get(*at).is_some_and(|byte| *byte != b'\n') {
                        *at += 1;
                    }
                } else {
                    break;
                }
            }
            let start = *at;
            while bytes
                .get(*at)
                .is_some_and(|byte| !byte.is_ascii_whitespace() && *byte != b'#')
            {
                *at += 1;
            }
            (*at > start).then(|| &bytes[start..*at])
        }
        fn number(token: Option<&[u8]>) -> Result<usize, String> {
            let token = token.ok_or("missing PPM header field")?;
            core::str::from_utf8(token)
                .map_err(|e| e.to_string())?
                .parse()
                .map_err(|e: core::num::ParseIntError| e.to_string())
        }

        let mut at = 0usize;
        if token(bytes, &mut at) != Some(b"P6") {
            return Err("screendump is not a binary P6 PPM".into());
        }
        let width = number(token(bytes, &mut at))?;
        let height = number(token(bytes, &mut at))?;
        if number(token(bytes, &mut at))? != 255 {
            return Err("PPM maxval is not 255".into());
        }
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(format!("implausible PPM geometry {width}x{height}"));
        }
        // Consume the header delimiter, not arbitrary whitespace: the first
        // binary pixel is allowed to have a whitespace-valued channel.
        match bytes.get(at) {
            Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => at += 2,
            Some(byte) if byte.is_ascii_whitespace() => at += 1,
            _ => return Err("missing PPM raster delimiter".into()),
        }
        let expected = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(3))
            .ok_or("PPM raster length overflow")?;
        if bytes.len() - at != expected {
            return Err(format!(
                "PPM raster is {} bytes, want {expected}",
                bytes.len() - at
            ));
        }
        let pixels = bytes[at..]
            .as_chunks::<3>()
            .0
            .iter()
            .map(|rgb| (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2]))
            .collect();
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub(crate) fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        self.pixels
            .get(y as usize * self.width + x as usize)
            .copied()
    }
}

const CURSOR_OUTLINE: [u16; 18] = [
    0b1000_0000_0000,
    0b1100_0000_0000,
    0b1110_0000_0000,
    0b1111_0000_0000,
    0b1111_1000_0000,
    0b1111_1100_0000,
    0b1111_1110_0000,
    0b1111_1111_0000,
    0b1111_1111_1000,
    0b1111_1111_1100,
    0b1111_1111_1110,
    0b1111_1100_0000,
    0b1110_1110_0000,
    0b1100_1110_0000,
    0b1000_0111_0000,
    0b0000_0111_0000,
    0b0000_0011_0000,
    0,
];
const CURSOR_FILL: [u16; 18] = [
    0,
    0b1000_0000_0000,
    0b1100_0000_0000,
    0b1110_0000_0000,
    0b1111_0000_0000,
    0b1111_1000_0000,
    0b1111_1100_0000,
    0b1111_1110_0000,
    0b1111_1111_0000,
    0b1111_1111_1000,
    0b1111_1100_0000,
    0b1111_1000_0000,
    0b1100_1100_0000,
    0b1000_0110_0000,
    0b0000_0110_0000,
    0b0000_0010_0000,
    0,
    0,
];

fn cursor_at(frame: &Ppm, x: i32, y: i32) -> bool {
    for (row, (&outline, &fill)) in CURSOR_OUTLINE.iter().zip(CURSOR_FILL.iter()).enumerate() {
        for col in 0..12u32 {
            let mask = 0x800 >> col;
            let expected = if fill & mask != 0 {
                Some(CURSOR_WHITE)
            } else if outline & mask != 0 {
                Some(CURSOR_BLACK)
            } else {
                None
            };
            if expected.is_some()
                && frame.pixel(x + col as i32, y + row as i32) != expected
                && frame.pixel(x + col as i32, y + row as i32).is_some()
            {
                return false;
            }
        }
    }
    // The tip is always visible and black, including at every clamped edge.
    frame.pixel(x, y) == Some(CURSOR_BLACK)
}

fn assert_cursor(frame: &Ppm, expected: (i32, i32)) -> Result<(), String> {
    let mut found = Vec::new();
    for y in 0..frame.height as i32 {
        for x in 0..frame.width as i32 {
            if frame.pixel(x, y) == Some(CURSOR_BLACK) && cursor_at(frame, x, y) {
                found.push((x, y));
            }
        }
    }
    if found == [expected] {
        Ok(())
    } else {
        Err(format!(
            "cursor mask expected uniquely at {expected:?}, found {found:?}"
        ))
    }
}

pub(crate) fn assert_pixels(frame: &Ppm, checks: &[(i32, i32, u32)]) -> Result<(), String> {
    for &(x, y, expected) in checks {
        let actual = frame.pixel(x, y);
        if actual != Some(expected) {
            return Err(format!(
                "pixel ({x},{y}) expected #{expected:06X}, got {}",
                actual.map_or_else(|| "out of bounds".into(), |rgb| format!("#{rgb:06X}"))
            ));
        }
    }
    Ok(())
}

fn glyph(byte: u8) -> Option<[u8; 8]> {
    // The same public font8x8 0.3.1 glyph rows used by the kernel renderer.
    // Bit zero is the leftmost pixel; these are independent expected pixels,
    // not a readback of guest memory or a comparison against another capture.
    Some(match byte {
        b' ' => [0; 8],
        b'>' => [0x06, 0x0C, 0x18, 0x30, 0x18, 0x0C, 0x06, 0x00],
        b'2' => [0x1E, 0x33, 0x30, 0x1C, 0x06, 0x33, 0x3F, 0x00],
        b'4' => [0x38, 0x3C, 0x36, 0x33, 0x7F, 0x30, 0x78, 0x00],
        b'M' => [0x63, 0x77, 0x7F, 0x7F, 0x6B, 0x63, 0x63, 0x00],
        b'W' => [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
        _ => return None,
    })
}

fn assert_terminal_text(frame: &Ppm, text: &[u8]) -> Result<(), String> {
    // Terminal frame (70,70), client (72,94), prompt row four at +8/+48.
    let origin_x = 80i32;
    let origin_y = 150i32;
    for (index, byte) in text.iter().enumerate() {
        let rows = glyph(*byte).ok_or("no expected glyph for terminal assertion")?;
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..8i32 {
                let expected = if bits & (1 << col) != 0 {
                    TERMINAL_FG
                } else {
                    TERMINAL_BG
                };
                assert_pixels(
                    frame,
                    &[(
                        origin_x + index as i32 * 8 + col,
                        origin_y + row as i32,
                        expected,
                    )],
                )?;
            }
        }
    }
    Ok(())
}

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
                Err(_) if Instant::now() < deadline => {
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
        let reply = self.read_prompt(Instant::now() + MONITOR_COMMAND_TIMEOUT)?;
        let lower = reply.to_ascii_lowercase();
        if lower.contains("unknown command")
            || lower.contains("invalid parameter")
            || lower.contains("invalid argument")
            || lower.contains("error:")
        {
            return Err(std::io::Error::other(format!(
                "HMP rejected {command:?}: {reply:?}"
            )));
        }
        Ok(reply)
    }
}

struct Harness<'a> {
    hmp: Hmp,
    observer: &'a mut Observer,
    evidence: &'a Path,
    monitor_dir: String,
    session_deadline: Instant,
}

impl Harness<'_> {
    fn deadline(&self, budget: Duration) -> Instant {
        self.session_deadline.min(Instant::now() + budget)
    }

    fn capture(&mut self, label: &str) -> Result<Ppm, String> {
        let host = self.evidence.join(format!("{label}.ppm"));
        let _ = std::fs::remove_file(&host);
        let command = format!("screendump {}/{label}.ppm", self.monitor_dir);
        self.hmp
            .command(&command)
            .map_err(|e| format!("{label}: HMP screendump failed: {e}"))?;
        let bytes = std::fs::read(&host)
            .map_err(|e| format!("{label}: cannot read {}: {e}", host.display()))?;
        Ppm::parse(&bytes).map_err(|e| format!("{label}: {e}"))
    }

    fn wait_frame<F>(&mut self, label: &str, budget: Duration, check: F) -> Result<Ppm, String>
    where
        F: Fn(&Ppm) -> Result<(), String>,
    {
        let deadline = self.deadline(budget);
        let mut last = "no captured frame".to_string();
        loop {
            self.observer.drain();
            if self.observer.fatal {
                return Err(format!("{label}: fatal kernel marker in serial log"));
            }
            if self.observer.exited {
                return Err(format!("{label}: WM returned before the requested Escape"));
            }
            if Instant::now() >= deadline {
                return Err(format!("{label}: timed out; last assertion: {last}"));
            }
            match self.capture(label) {
                Ok(frame) => match check(&frame) {
                    Ok(()) => {
                        println!("wmtest: {label}: rendered assertions passed");
                        return Ok(frame);
                    }
                    Err(e) => last = e,
                },
                Err(e) => last = e,
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        let (mut left_x, mut left_y) = (dx, dy);
        while left_x != 0 || left_y != 0 {
            let step_x = left_x.clamp(-80, 80);
            let step_y = left_y.clamp(-80, 80);
            self.hmp
                .command(&format!("mouse_move {step_x} {step_y}"))
                .map_err(|e| format!("mouse_move {step_x} {step_y}: {e}"))?;
            left_x -= step_x;
            left_y -= step_y;
            // Avoid filling the guest's 16-report queue faster than its real
            // poll loop can consume it. Large drags still exercise clamping.
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    fn button(&mut self, state: u8) -> Result<(), String> {
        self.hmp
            .command(&format!("mouse_button {state}"))
            .map_err(|e| format!("mouse_button {state}: {e}"))?;
        std::thread::sleep(Duration::from_millis(120));
        Ok(())
    }

    fn click(&mut self) -> Result<(), String> {
        self.button(1)?;
        self.button(0)
    }

    fn key(&mut self, key: &str) -> Result<(), String> {
        self.hmp
            .command(&format!("sendkey {key}"))
            .map_err(|e| format!("sendkey {key}: {e}"))?;
        // HMP returns before its default 100 ms hold/release has completed.
        std::thread::sleep(Duration::from_millis(250));
        Ok(())
    }

    fn type_line(&mut self, line: &str) -> Result<(), String> {
        for ch in line.chars() {
            let key = match ch {
                'a'..='z' | '0'..='9' => ch.to_string(),
                'A'..='Z' => format!("shift-{}", ch.to_ascii_lowercase()),
                ' ' => "spc".into(),
                '-' => "minus".into(),
                '_' => "shift-minus".into(),
                _ => return Err(format!("no HMP key mapping for {ch:?}")),
            };
            self.key(&key)?;
        }
        self.key("ret")
    }
}

fn interactions(h: &mut Harness<'_>, geometry: Geometry) -> Result<(), String> {
    let initial_cursor = geometry.cursor;
    h.wait_frame("01-initial", STEP_TIMEOUT, |frame| {
        if (frame.width, frame.height) != (geometry.width, geometry.height) {
            return Err(format!(
                "PPM {}x{} does not match serial {}x{}",
                frame.width, frame.height, geometry.width, geometry.height
            ));
        }
        assert_pixels(
            frame,
            &[
                (0, 0, DESKTOP_RUN),
                (72, 72, TITLE_ACTIVE),
                (650, 252, TITLE_INACTIVE),
                (560, 260, TERMINAL_BG),
                (650, 300, 0xE7E2D5),
                (16, geometry.height as i32 - 24, CURSOR_WHITE),
            ],
        )?;
        assert_cursor(frame, initial_cursor)?;
        assert_terminal_text(frame, b">     ")
    })?;
    println!("wmtest: assertion 1 — WM_OK scene, overlap, fonts, prompt and initial cursor");

    h.move_by(650 - initial_cursor.0, 260 - initial_cursor.1)?;
    h.wait_frame("02-cursor-moved", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, (650, 260))?;
        if frame.pixel(initial_cursor.0, initial_cursor.1) == Some(CURSOR_BLACK) {
            return Err("old cursor tip remains as a ghost".into());
        }
        assert_pixels(frame, &[(72, 72, TITLE_ACTIVE), (650, 252, TITLE_INACTIVE)])
    })?;
    println!("wmtest: assertion 2 — real relative motion moved only the software cursor");

    h.click()?;
    h.wait_frame("03-focus-raised", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, (650, 260))?;
        assert_pixels(
            frame,
            &[
                (72, 72, TITLE_INACTIVE),
                (650, 252, TITLE_ACTIVE),
                (560, 260, TITLE_ACTIVE),
            ],
        )
    })?;
    println!("wmtest: assertion 3 — click focused/raised the overlapped info window");

    // A non-clamping move at every supported QEMU framebuffer width.
    let drag_dx = if geometry.width >= 1024 { 100 } else { -100 };
    let dragged_x = 360 + drag_dx;
    let dragged_y = 310;
    h.button(1)?;
    h.move_by(drag_dx, 60)?;
    h.button(0)?;
    h.wait_frame("04-title-dragged", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, (650 + drag_dx, 320))?;
        assert_pixels(
            frame,
            &[
                (dragged_x, dragged_y, BORDER_COLOR),
                (dragged_x + 419, dragged_y, BORDER_COLOR),
                (dragged_x, dragged_y + 239, BORDER_COLOR),
                (dragged_x + 20, dragged_y + 2, TITLE_ACTIVE),
                (650, 252, DESKTOP),
            ],
        )
    })?;
    println!("wmtest: assertion 4 — title drag moved the complete window by ({drag_dx},60)");

    h.button(1)?;
    h.move_by(-1600, -1200)?;
    h.button(0)?;
    h.wait_frame("05-clamped-top-left", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, (0, 0))?;
        assert_pixels(
            frame,
            &[
                (100, 0, BORDER_COLOR),
                (0, 100, BORDER_COLOR),
                (419, 100, BORDER_COLOR),
                (100, 239, BORDER_COLOR),
                (100, 2, TITLE_ACTIVE),
                (dragged_x + 20, dragged_y + 2, TERMINAL_BG),
            ],
        )
    })?;
    println!("wmtest: assertion 5 — drag beyond top/left clamped the info frame to (0,0)");

    h.move_by(100, 10)?;
    h.button(1)?;
    h.move_by(2000, 1600)?;
    h.button(0)?;
    let max_x = geometry.width as i32 - 420;
    let max_y = geometry.height as i32 - 240;
    let edge_cursor = (geometry.width as i32 - 1, geometry.height as i32 - 1);
    h.wait_frame("06-clamped-bottom-right", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, edge_cursor)?;
        assert_pixels(
            frame,
            &[
                (max_x + 100, max_y, BORDER_COLOR),
                (max_x, max_y + 100, BORDER_COLOR),
                (geometry.width as i32 - 1, max_y + 100, BORDER_COLOR),
                (max_x + 100, geometry.height as i32 - 1, BORDER_COLOR),
                (max_x + 20, max_y + 2, TITLE_ACTIVE),
                (100, 2, DESKTOP),
            ],
        )
    })?;
    println!("wmtest: assertion 6 — drag beyond bottom/right clamped the full frame on-screen");

    h.move_by(200 - edge_cursor.0, 80 - edge_cursor.1)?;
    h.click()?;
    h.wait_frame("07-terminal-focused", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, (200, 80))?;
        assert_pixels(
            frame,
            &[
                (72, 72, TITLE_ACTIVE),
                (max_x + 20, max_y + 2, TITLE_INACTIVE),
            ],
        )?;
        assert_terminal_text(frame, b">     ")
    })?;
    for key in ["shift-w", "shift-m", "4", "2"] {
        h.key(key)?;
    }
    h.wait_frame("08-terminal-typed", STEP_TIMEOUT, |frame| {
        assert_cursor(frame, (200, 80))?;
        assert_terminal_text(frame, b"> WM42")
    })?;
    println!("wmtest: assertion 7 — PS/2 keys rendered the exact terminal text `> WM42`");

    h.key("esc")?;
    h.observer.wait_escape(h.deadline(STEP_TIMEOUT))?;
    h.type_line("echo WM_SHELL_OK")?;
    h.observer
        .wait_exact_line("WM_SHELL_OK", h.deadline(SHELL_TIMEOUT))?;
    let shell_deadline = h.deadline(STEP_TIMEOUT);
    loop {
        let shell = h.capture("09-returned-shell")?;
        let geometry_ok = (shell.width, shell.height) == (geometry.width, geometry.height);
        let text_mirror =
            shell.pixel(0, 0) != Some(DESKTOP_RUN) && shell.pixel(72, 72) != Some(TITLE_ACTIVE);
        if geometry_ok && text_mirror {
            break;
        }
        if Instant::now() >= shell_deadline {
            return Err("WM frame still visible after the shell re-enabled its text mirror".into());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    println!(
        "wmtest: assertion 8 — Escape returned with zero drops; shell prompt executed a real echo"
    );
    Ok(())
}

struct Vm {
    child: Child,
    container: Option<String>,
}

impl Drop for Vm {
    fn drop(&mut self) {
        let mut mock = None;
        stop_vm(&mut self.child, self.container.as_deref(), &mut mock);
    }
}

fn invocation(root: &Path, evidence: &Path, container: &str) -> Option<(Invocation, String)> {
    let port = monitor_port(root);
    let iso_dir = root.join("target/iso-root");
    if host_qemu() {
        let monitor = format!("tcp:127.0.0.1:{port},server,nowait");
        let iso = iso_dir.join("os.iso").display().to_string();
        let monitor_dir = evidence.display().to_string();
        if monitor_dir.chars().any(char::is_whitespace) {
            eprintln!("wmtest: evidence path contains whitespace: {monitor_dir}");
            return None;
        }
        let mut args = qemu_std_args_ex(&iso, &monitor, "stdio", None);
        args.extend(CPU_ARGS.map(String::from));
        Some((("qemu-system-x86_64".into(), args, None, None), monitor_dir))
    } else {
        let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
        let mut args = vec![
            "run".into(),
            "--rm".into(),
            "-i".into(),
            "--name".into(),
            container.into(),
            "-v".into(),
            format!("{}:/iso", iso_dir.display()),
            "-v".into(),
            format!("{}:/evidence", evidence.display()),
            "-p".into(),
            format!("127.0.0.1:{port}:{port}"),
            TOOLS_IMAGE.into(),
            "qemu-system-x86_64".into(),
        ];
        args.extend(qemu_std_args_ex("/iso/os.iso", &monitor, "stdio", None));
        args.extend(CPU_ARGS.map(String::from));
        Some((
            ("docker".into(), args, Some(container.into()), None),
            "/evidence".into(),
        ))
    }
}

fn drive(
    root: &Path,
    evidence: &Path,
    monitor_dir: String,
    (prog, args, container, _mock): Invocation,
) -> Result<(), String> {
    if let Some(name) = &container {
        rm_container(name);
    }
    let child = match Command::new(&prog)
        .args(&args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            if let Some(name) = &container {
                rm_container(name);
            }
            return Err(format!("cannot start {prog}: {e}"));
        }
    };
    let mut vm = Vm { child, container };
    let rx = spawn_line_reader(&mut vm.child);
    let mut observer = Observer::new(rx);
    let session_deadline = Instant::now() + SESSION_TIMEOUT;
    let log_path = evidence.join("serial.log");
    let verdict = (|| {
        if !observer.wait_boot(session_deadline.min(Instant::now() + BOOT_TIMEOUT)) {
            return Err(format!(
                "boot did not complete the ordered chain ending in WM_OK; geometry={:?}",
                observer.geometry
            ));
        }
        let geometry = observer.geometry.ok_or("missing WM geometry line")?;
        let hmp = Hmp::connect(root, session_deadline.min(Instant::now() + STEP_TIMEOUT))
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        let mut harness = Harness {
            hmp,
            observer: &mut observer,
            evidence,
            monitor_dir,
            session_deadline,
        };
        interactions(&mut harness, geometry)
    })();
    observer.drain();
    drop(vm);
    observer.drain();
    if let Err(e) = std::fs::write(&log_path, observer.lines.join("\n")) {
        return Err(format!("cannot write {}: {e}", log_path.display()));
    }
    println!("wmtest: serial evidence saved at {}", log_path.display());
    if verdict.is_err() {
        for line in &observer.lines {
            eprintln!("wmtest|failure| {line}");
        }
    }
    verdict
}

/// Boot the dedicated `reemplazo-wm` ISO and prove real pixels plus real input.
/// No disks, internet service, chat/push/payload mocks, or credentials are used.
pub(crate) fn wmtest(root: &Path) -> bool {
    let evidence = root.join("target/wmtest");
    let _ = std::fs::remove_dir_all(&evidence);
    if let Err(e) = std::fs::create_dir_all(&evidence) {
        eprintln!("wmtest: cannot create {}: {e}", evidence.display());
        return false;
    }
    let evidence = match evidence.canonicalize() {
        Ok(path) => path,
        Err(e) => {
            eprintln!("wmtest: cannot resolve evidence directory: {e}");
            return false;
        }
    };
    if !build::iso_wm(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    for (source, destination) in [
        (iso_dir.join("os.iso"), evidence.join("reemplazo-wm.iso")),
        (
            iso_dir.join("boot/grub/grub.cfg"),
            evidence.join("grub.cfg"),
        ),
    ] {
        if let Err(e) = std::fs::copy(&source, &destination) {
            eprintln!(
                "wmtest: cannot preserve {} as {}: {e}",
                source.display(),
                destination.display()
            );
            return false;
        }
    }
    let container = vm_container(root, "wmtest");
    let Some((invocation, monitor_dir)) = invocation(root, &evidence, &container) else {
        return false;
    };
    match drive(root, &evidence, monitor_dir, invocation) {
        Ok(()) => {
            println!("wmtest: PASS — WM_OK + PPM cursor/focus/drag/clamp/text + Escape/SHELL_OK");
            println!("wmtest: artifacts in {}", evidence.display());
            true
        }
        Err(e) => {
            eprintln!("wmtest: FAIL — {e}");
            eprintln!("wmtest: artifacts in {}", evidence.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wm_config_has_the_exact_module_flag() {
        let base = "set timeout=0\n\nmenuentry \"reemplazo\" {\n    multiboot2 /boot/kernel.elf\n    boot\n}\n";
        let cfg = wm_grub_config(base).expect("WM config");
        assert!(cfg.contains("menuentry \"reemplazo-wm\" {"));
        assert!(cfg.contains("    module2 /boot/wm.flag wm\n    boot\n"));
        assert!(!cfg.contains("menuentry \"reemplazo\" {"));
    }

    #[test]
    fn ppm_does_not_eat_a_whitespace_valued_first_pixel() {
        let mut bytes = b"P6\n1 1\n255\n".to_vec();
        bytes.extend([0x20, 0x32, 0x4A]);
        let ppm = Ppm::parse(&bytes).expect("one-pixel PPM");
        assert_eq!(ppm.pixel(0, 0), Some(0x20324A));
    }

    #[test]
    fn geometry_line_is_parsed_from_real_serial_shape() {
        let geometry = parse_geometry(
            "wm: 1024x768 pitch=4096 back-buffer=4096000 focus=Some(1) cursor=(512, 384)",
        )
        .expect("geometry");
        assert_eq!(
            geometry,
            Geometry {
                width: 1024,
                height: 768,
                cursor: (512, 384),
            }
        );
    }
}
