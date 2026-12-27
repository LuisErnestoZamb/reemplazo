//! Console shell: a line-edited REPL on **two input sources — COM1
//! serial and the PS/2 keyboard — feeding one line discipline**, with
//! the minimal builtins the OS needs today (AGENTS.md: minimal builtins
//! only — grown on demand, not a BusyBox/GNU clone).
//!
//! Why both sources: serial (`-serial stdio`) works everywhere we run —
//! headless QEMU in the smoke harness and `cargo xtask run` typing —
//! while the keyboard milestone adds QEMU's i8042 path (`crate::keyboard`,
//! polled: the MacBook's built-in keyboard is USB HID and needs the UHCI
//! milestone). Both deliver plain bytes into [`LineDiscipline::feed`],
//! so echo, editing and execution behave identically whichever source
//! a keystroke arrives on.
//!
//! Line discipline: printable ASCII is echoed, backspace edits, CR or
//! LF executes, input is bounded by [`LINE_CAP`] — overflow rings the
//! bell and drops the byte, never truncates-and-executes. The one
//! source-specific rule is the CRLF pairing (see [`Source`]): serial
//! terminals send Enter as CR+LF (or CR alone) and one Enter must
//! execute exactly once, while the keyboard decoder emits exactly one
//! byte per keypress. Commands are whitespace-split with no quoting yet
//! (documented limit). Every builtin fails soft: a typo or an
//! unreachable host prints a line and returns to the prompt; only an
//! explicit `halt` stops the machine.
//!
//! ## Guided installer builtins
//!
//! `disks` lists the detected drives with their wipe-marker state;
//! `install <device> yes` / `netinstall <device> yes` run the guided
//! installer (docs/installer.md §7.1) against a **wipe-marked** disk
//! only — device line first, explicit `yes` second, the marker check
//! always (see [`guided_cmd`]; `crate::install` holds the flow both
//! share with the boot proofs).

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::install::{self, Payloads};
use crate::netstack::{LinkState, Stack};
use crate::{ata, clock, keyboard, memory, pit, serial};

/// Absolute reset deadline for the unattended hardware shell, in
/// `clock::now_ms()`. Zero disables it (QEMU and every boot proof).
static WATCHDOG_DEADLINE: AtomicU64 = AtomicU64::new(0);

/// Arm the hardware shell's self-healing reset. Called only by the
/// dedicated GRUB entry; a machine left at a prompt returns to Debian
/// through the one-shot instead of needing the power button.
pub fn arm_watchdog(ms: u64) {
    WATCHDOG_DEADLINE.store(crate::clock::now_ms().saturating_add(ms), Ordering::Relaxed);
}
use alloc::string::String;
use alloc::vec::Vec;
use smoltcp::wire::Ipv4Address;

/// Bytes accepted per input line; the rest is refused with a bell.
/// A4 raised this from 128 to 512 so one typed line can carry a key up
/// to the config's 512-byte bound (`ai key <token>`); no marker or
/// builtin depends on the old cap.
const LINE_CAP: usize = 512;

const PROMPT: &str = "reemplazo> ";

/// Which wire a byte arrived on. The line discipline is shared, but the
/// CRLF pairing rule belongs to serial only: `skip_lf` must swallow the
/// LF that follows a serial CR, and must never swallow (or be cleared
/// by) an independent keyboard keystroke — otherwise a keyboard Enter
/// typed between a serial CR and its LF would be lost.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Serial,
    Keyboard,
}

/// Shared line-editing state for both input sources.
struct LineDiscipline<'a> {
    line: [u8; LINE_CAP],
    len: usize,
    /// Swallow the LF that follows a CR (terminals send CR, LF, or the
    /// CRLF pair — one Enter must execute exactly once).
    skip_lf: bool,
    /// The installer's captured ISO modules (`grubpayload` + `payload`),
    /// needed by the `install`/`netinstall` builtins. Captured before
    /// the heap existed (`install::capture_modules`) and read-only from
    /// here on.
    payloads: &'a Payloads,
}

impl<'a> LineDiscipline<'a> {
    const fn new(payloads: &'a Payloads) -> Self {
        Self {
            line: [0u8; LINE_CAP],
            len: 0,
            skip_lf: false,
            payloads,
        }
    }

    /// Feed one byte from either source through the line discipline:
    /// echo, edit, or execute. This is the single byte-handling path —
    /// serial and keyboard behave identically apart from the CRLF rule
    /// in [`Source`].
    fn feed(&mut self, byte: u8, src: Source, stack: &mut Stack) {
        let from_serial = src == Source::Serial;
        match byte {
            b'\r' => {
                // The keyboard decoder never emits CR (Enter → '\n'), so
                // this branch is serial's; execute either way.
                if from_serial {
                    self.skip_lf = true;
                }
                self.submit(stack);
            }
            b'\n' => {
                if from_serial && self.skip_lf {
                    self.skip_lf = false; // the LF half of a CRLF pair
                } else {
                    self.submit(stack);
                }
            }
            0x08 | 0x7F => {
                if from_serial {
                    self.skip_lf = false;
                }
                if self.len > 0 {
                    self.len -= 1;
                    // Erase the echoed character: backspace, space, backspace.
                    serial_print!("\x08 \x08");
                }
            }
            byte if byte.is_ascii_graphic() || byte == b' ' => {
                if from_serial {
                    self.skip_lf = false;
                }
                if self.len < LINE_CAP {
                    self.line[self.len] = byte;
                    self.len += 1;
                    serial_print!("{}", char::from(byte));
                } else {
                    serial_print!("\x07"); // bell: refuse, never truncate
                }
            }
            _ => {} // other control bytes (incl. Ctrl-C) are ignored
        }
    }

    /// Run the current line as a command, then re-prompt.
    fn submit(&mut self, stack: &mut Stack) {
        serial_print!("\n");
        execute(
            stack,
            self.payloads,
            core::str::from_utf8(&self.line[..self.len]).unwrap_or(""),
        );
        self.len = 0;
        serial_print!("{PROMPT}");
    }
}

/// Run the shell forever — the kernel's idle state until a scheduler
/// exists. Brings up the polled PS/2 keyboard first (`keyboard::init`
/// fails soft where there is no i8042 — the MacBook), prints
/// `SHELL_OK` (the smoke test's shell marker) and then serves
/// prompts from **both** input sources until `halt`.
///
/// `payloads` are the installer's captured ISO modules: the guided
/// `install`/`netinstall` builtins need GRUB's boot code and the
/// kernel image from them, and the shell is their only consumer after
/// boot (see `install::capture_modules`).
pub fn run(stack: &mut Stack, payloads: &Payloads) -> ! {
    run_inner(stack, payloads, true)
}

/// Interactive shell for the hardware bring-up entry: same prompt,
/// builtins and VGA mirror, but **without** handing the CPU to the
/// staged user ELF. `boot_proof()` calls `enter_user`, which never
/// returns (the process exits into `idle_resume` and reboots), so a
/// boot with a `hello.elf` module could not otherwise stay at a prompt.
pub fn run_bare(stack: &mut Stack, payloads: &Payloads) -> ! {
    run_inner(stack, payloads, false)
}

fn run_inner(stack: &mut Stack, payloads: &Payloads, launch_user: bool) -> ! {
    // M1: a human is watching now — mirror the console to pixels.
    crate::fb::enable_mirror();
    keyboard::init();
    serial_println!("SHELL_OK"); // machine-checked by `cargo xtask smoke`
    if launch_user {
        // U1: prove the staged user ELF parses and maps into a user page
        // table. Prints ELF_OK only when the module is present, so the
        // diskless/single-purpose smokes keep their original marker chains.
        crate::userland::boot_proof(true);
    }
    serial_print!("{PROMPT}");

    let mut disc = LineDiscipline::new(payloads);
    loop {
        // Serial first (it is where the console lives), keyboard as the
        // second feeder into the same line discipline.
        let incoming = serial::SerialPort::COM1
            .read_byte()
            .map(|b| (b, Source::Serial))
            .or_else(|| {
                keyboard::next_char()
                    .filter(|c| c.is_ascii())
                    .map(|c| (c as u8, Source::Keyboard))
            });
        let Some((byte, src)) = incoming else {
            idle();
            continue;
        };
        disc.feed(byte, src, stack);
    }
}

/// One trip through the shell's idle state, called when **both** input
/// sources just reported empty.
///
/// The loop above is itself the pre-sleep drain: it reads the UART and
/// the keyboard (PS/2 + the USB pump) until neither has a byte, so by
/// the time we get here the UART's 16-byte FIFO is empty — nothing
/// pending is left behind *before* we sleep. Then:
///
/// - **`hlt` with RFLAGS.IF set** parks the CPU until the next
///   interrupt. The PIT ticks at [`pit::HZ`] (100 Hz), so a sleep lasts
///   at most ~10 ms and the next keystroke/byte is picked up on the
///   wake-up (both sources are polled, never IRQ-driven — IRQ1/IRQ4
///   stay masked, `crate::keyboard`/`crate::serial` module docs).
/// - **IF clear → `spin_loop`, never `hlt`:** with maskable interrupts
///   disabled nothing would ever wake us, so the guard reads RFLAGS
///   first (that is the whole point of the guard).
///
/// Documented FIFO risk (the note AGENTS.md's optional-idle item asks
/// for): a byte arriving *during* the sleep waits for the tick, and 16
/// bytes at 38400 baud is only ~4 ms of line time — shorter than one
/// 10 ms tick. A sender faster than that (a full-rate paste to a real
/// UART with no flow control) can overrun the FIFO while we sleep;
/// QEMU's chardev back-pressures instead of dropping (so `cargo xtask
/// run` loses nothing), and human typing is orders of magnitude slower
/// than 3840 B/s either way. Interrupt-driven RX is the documented
/// serial milestone that removes the window completely.
fn idle() {
    // Unattended hardware mode: a prompt with no reply must still return
    // to the loader's one-shot instead of stranding the machine.
    let deadline = WATCHDOG_DEADLINE.load(Ordering::Relaxed);
    if deadline != 0 && crate::clock::now_ms() >= deadline {
        // Prove the watchdog actually fired (vs. the machine hanging
        // before it could): a record on the persistent log.
        crate::logdisk::log(0xA9, b"watchdog fired");
        crate::power::reboot();
    }
    // M1: leave the mirror exact before halting the CPU for a spin.
    crate::vga::idle_flush();
    // Counted as idle time, so the clock can go down at the prompt too.
    crate::power::idle();
}

/// Split one input line into a command and its argument text and run
/// the builtin. Never panics: unknown commands and bad arguments only
/// print a hint.
/// The `fan` builtin (Issue #10), out of line from [`execute`]'s big match:
/// it is a cold, operator-driven command and the SMC paths must never
/// inflate the shell's inlining footprint.
#[inline(never)]
fn fan_command(rest: &str) {
    if rest.is_empty() {
        let st = crate::thermal::fan_status();
        let rpm = match st.rpm {
            Some(r) => alloc::format!("{r} rpm"),
            None => String::from("--"),
        };
        let target = match st.target_rpm {
            Some(t) => alloc::format!("{t} rpm"),
            None => String::from("--"),
        };
        let mode = match st.manual {
            Some(true) => "MANUAL",
            Some(false) => "auto",
            None => "unknown",
        };
        let range = match st.range {
            Some((min, max)) => alloc::format!(", range {min}-{max}"),
            None => alloc::string::String::new(),
        };
        let raw_mode = match st.manual_bits {
            Some(bits) => alloc::format!("{bits:#06x}"),
            None => String::from("--"),
        };
        let celsius = |value: Option<u8>| match value {
            Some(c) => alloc::format!("{c}C"),
            None => String::from("--"),
        };
        serial_println!(
            "fan: {rpm}, target {target}, mode {raw_mode} ({mode}){range}, dts {}, TC0D {}",
            celsius(st.dts_c),
            celsius(st.cpu_key_c)
        );
    } else if rest == "auto" {
        crate::thermal::fan_set_auto();
    } else {
        match rest.parse::<u16>() {
            Ok(rpm) => {
                crate::thermal::set_fan_target_rpm(rpm);
            }
            Err(_) => serial_println!("usage: fan | fan <rpm> | fan auto"),
        }
    }
}

/// The `pstate` builtin (Issue #26): status-only v1 — the governor is
/// automatic (a busy tick raises, idle ticks decay), so there is no manual
/// target to set yet. It reports the live ratio the CPU acknowledges and the
/// maximum the platform declares, which is exactly what the real-hardware
/// cycle needs to read.
#[inline(never)]
fn pstate_command(rest: &str) {
    if !rest.is_empty() {
        serial_println!("usage: pstate   (status only; the governor is automatic)");
        return;
    }
    let st = crate::pstate::status();
    let mhz = |value: Option<u32>| match value {
        Some(mhz) => alloc::format!("{mhz}MHz"),
        None => String::from("--"),
    };
    if st.eist {
        let governor = if st.governed {
            if st.high { "max" } else { "low" }
        } else {
            "not needed"
        };
        serial_println!(
            "pstate: EIST on, cur={} max={} (family {} model {}), governor={governor}",
            mhz(st.cur_mhz),
            mhz(st.max_mhz),
            st.family,
            st.model
        );
    } else {
        serial_println!(
            "pstate: EIST off (family {} model {}) - the boot line carries the reason",
            st.family,
            st.model
        );
    }
}

pub(crate) fn execute(stack: &mut Stack, payloads: &Payloads, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let (cmd, rest) = match line.split_once(' ') {
        Some((cmd, rest)) => (cmd, rest.trim_start()),
        None => (line, ""),
    };
    match cmd {
        "help" => serial_println!(
            "commands:\n\
             system:\n\
             \x20 help                        this list\n\
             \x20 about                       what this system is\n\
             \x20 uptime                      time since boot\n\
             \x20 meminfo                     free physical memory\n\
             \x20 clear                       clear the screen\n\
             \x20 echo <text>                 print text\n\
             network:\n\
             \x20 netinfo                     DHCP lease + NIC/link state\n\
             \x20 ping <a.b.c.d>              ICMP echo roundtrip\n\
             \x20 resolve <host>              DNS A lookup\n\
             \x20 ssh-auth <hex|path>         ssh publickey auth to github.com\n\
             disk & install:\n\
             \x20 disks                       list disks: id, model, size, wipe-marker state\n\
             \x20 disks check <id> [write]    read speed and errors; write: try the log region\n\
             \x20 install <dev> yes           guided install onto a wipe-marked disk\n\
             \x20 netinstall <dev> yes        same, payload fetched over the network\n\
             \x20 netinstall-real <dev> yes   same, payload from api.github.com (HTTPS)\n\
             apps & demos:\n\
             \x20 apps                        application launcher (top bar)\n\
             \x20 tui                         full-screen TUI demo (Esc quits)\n\
             \x20 edit                        in-memory text editor (Esc quits)\n\
             \x20 ai <message>                chat: mock, or the configured endpoint over TLS\n\
             \x20 ai stream <msg>             streaming SSE demo against the in-container mock\n\
             \x20 ai apply                    insert a chat completion into the editor\n\
             \x20 ai endpoint <url>           https endpoint (RAM only)\n\
             \x20 ai model <name>             model name (RAM only)\n\
             \x20 ai key <token>              API key (RAM only, never printed)\n\
             \x20 ai config                   show the chat config (key never shown)\n\
             thermal:\n\
             \x20 fan                         SMC fan status (fan <rpm> | fan auto)\n\
             \x20 pstate                      EIST P-state status (cur/max MHz)\n\
             power:\n\
             \x20 reboot                      restart (back to the loader's next entry)\n\
             \x20 halt                        park the CPU\n\
             remote (ssh):\n\
             \x20 sh <builtin>                run a builtin over ssh (help, meminfo, disks...)"
        ),
        "echo" => serial_println!("{rest}"),
        // Remote-free recovery: at an unattended prompt the operator can
        // always leave for the loader's next entry (the one-shot cycle
        // returns to Debian) without waiting out the watchdog.
        "reboot" => crate::power::reboot(),
        "clear" => serial_print!("\x1b[2J\x1b[H"),
        "about" => serial_println!(
            "reemplazo — from-scratch Rust OS for the 2007 MacBook2,1 (see README.md)"
        ),
        "uptime" => {
            let ticks = pit::ticks();
            let secs = ticks / pit::HZ;
            let frac = (ticks % pit::HZ) * 100 / pit::HZ;
            serial_println!(
                "uptime: {secs}.{frac:02} s ({ticks} ticks @ {} Hz)",
                pit::HZ
            );
        }
        "meminfo" => {
            let free = memory::free_count();
            serial_println!("meminfo: {free} frames free ({} KiB)", free * 4);
        }
        "netinfo" => {
            match stack.iface.ip_addrs().first() {
                Some(addr) => serial_println!("netinfo: {addr}"),
                None => serial_println!("netinfo: no address configured"),
            }
            match stack.lease {
                Some(lease) => {
                    let dns0 = lease.dns.first().copied();
                    match (lease.router, dns0) {
                        (Some(router), Some(dns)) => serial_println!(
                            "          router {router} dns {dns} ({} server(s))",
                            lease.dns_count
                        ),
                        (Some(router), None) => {
                            serial_println!("          router {router} (no dns servers)")
                        }
                        (None, Some(dns)) => serial_println!(
                            "          no router, dns {dns} ({} server(s))",
                            lease.dns_count
                        ),
                        (None, None) => serial_println!("          no router, no dns servers"),
                    }
                }
                None => serial_println!("          (static addressing, no lease)"),
            }
            // Which NIC is up and (for the sky2) what its PHY says —
            // the on-hardware observability hook for the MacBook boot
            // (kernel/src/sky2.rs module docs).
            let kind = stack.dev.kind();
            match stack.dev.link() {
                LinkState::Up {
                    speed_mbps,
                    full_duplex,
                } => {
                    let dup = if full_duplex { "full" } else { "half" };
                    serial_println!(
                        "          nic {kind}: link up, {speed_mbps} Mbps {dup} duplex"
                    );
                }
                LinkState::Down => serial_println!("          nic {kind}: link down"),
                LinkState::Unknown => serial_println!("          nic {kind}: link not tracked"),
            }
            if let Some(dropped) = stack.dev.rx_dropped()
                && dropped > 0
            {
                serial_println!("          nic {kind}: {dropped} rx frames dropped");
            }
        }
        // Fan probe/control (Issue #10, the v1 manual policy): `fan` reads
        // the SMC state, `fan <rpm>` sets a manual target, `fan auto`
        // returns the fan to the SMC's own controller. Loud and fail-closed:
        // a refused target prints why, a failed control write latches the
        // SMC off for the boot (thermal.rs latch semantics).
        "fan" => fan_command(rest),
        // P-state status (Issue #26): status-only v1 — the governor is
        // automatic (busy ticks raise, idle ticks decay), so there is no
        // manual target to set yet.
        "pstate" => pstate_command(rest),
        "ping" => match net::parse_ipv4(rest) {
            Some(octets) => {
                let ip = Ipv4Address::new(octets[0], octets[1], octets[2], octets[3]);
                stack.ping(ip);
            }
            None => serial_println!("usage: ping <a.b.c.d>"),
        },
        "resolve" => {
            if rest.is_empty() {
                serial_println!("usage: resolve <host>");
            } else {
                match stack.resolve(rest) {
                    Some(ip) => {
                        serial_println!("{rest} -> {ip}")
                    }
                    None => serial_println!("resolve: no answer for {rest}"),
                }
            }
        }
        // Guided installer (docs/installer.md §7.1): a read-only
        // inventory, then the two write paths — same flow, same
        // fail-closed rules (see `guided_cmd`).
        "disks" => match rest.strip_prefix("check") {
            Some(rest) => check_disk(rest),
            None => list_disks(),
        },
        "install" => guided_cmd(stack, payloads, "install", rest),
        "netinstall" => guided_cmd(stack, payloads, "netinstall", rest),
        "netinstall-real" => guided_cmd(stack, payloads, "netinstall-real", rest),
        "apps" => crate::apps::launcher::run(stack, payloads),
        "tui" => crate::apps::tui::run(),
        "edit" => crate::apps::editor::run(),
        // A5: `ai apply` is the editor-integration builtin (quote the
        // retained document → mock exchange → insert at its cursor);
        // anything else after `ai` is a chat message, exactly as before.
        "ai" if rest == "apply" => crate::apps::ai::apply_cmd(stack),
        "ai" => crate::apps::ai::chat_cmd(stack, rest),
        // S3 manual verification path: `ssh-auth <64-hex-seed>` or
        // `ssh-auth /KEY.BIN` on a mounted FAT volume (keyfile.rs
        // parses the argument, fail-soft; ssh.rs runs the same
        // publickey exchange the boot phase uses, without markers).
        "ssh-auth" => {
            // `keyfile` prints why on every refusal (usage, no disk,
            // bad file) — nothing to add here.
            if let Some(seed) = crate::keyfile::seed(rest) {
                crate::ssh::auth_cmd(stack, seed);
            }
        }
        "halt" => {
            serial_println!("halting.");
            crate::halt();
        }
        other => serial_println!("unknown command: {other} (try `help`)"),
    }
}

// ---------------------------------------------------------------------------
// Guided installer builtins (docs/installer.md §7.1): `disks`,
// `install <device> yes`, `netinstall <device> yes`
// ---------------------------------------------------------------------------

/// What a disk's LBA0 says about the installer's two magics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Marker {
    /// The installer's *source* volume (`reemplazo-disk-v1`) — listed,
    /// read from, never written by these builtins.
    Source,
    /// The wipe marker (`reemplazo-target-v1`) — the only state an
    /// install may write without asking on the install screen (D-62).
    Target,
    /// Neither magic: a disk the installer knows nothing about.
    Unmarked,
    /// LBA0 could not be read — fail-closed, treated like "no".
    Unreadable,
}

impl Marker {
    /// The word `disks` prints for this state.
    fn as_str(self) -> &'static str {
        match self {
            Marker::Source => "source",
            Marker::Target => "target",
            Marker::Unmarked => "unmarked",
            Marker::Unreadable => "unreadable",
        }
    }
}

/// One disk of the inventory: the id the user types (see
/// [`ata::inventory`]), the block device, and what its LBA0 carries.
pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) disk: ata::Disk,
    pub(crate) marker: Marker,
}

/// Read-only inventory behind `disks` and the guided builtins: every disk of
/// [`ata::inventory`] with its marker state. Nothing here writes to a disk.
pub(crate) fn inventory() -> Vec<Entry> {
    // A quiet re-scan: the boot already printed the device list once.
    ata::inventory(&crate::pci::scan_quiet())
        .into_iter()
        .map(|(id, disk)| {
            let marker = marker_of(&disk);
            Entry { id, disk, marker }
        })
        .collect()
}

/// What LBA0 carries — source magic first (a disk can only be one
/// thing), then the wipe marker. A failed read is [`Marker::Unreadable`]:
/// the guided builtins refuse it instead of assuming a state.
fn marker_of(disk: &ata::Disk) -> Marker {
    let mut sector = [0u8; 512];
    if !disk.read_sectors(0, &mut sector) {
        return Marker::Unreadable;
    }
    if ata::has_magic(&sector) {
        Marker::Source
    } else if ata::has_target_magic(&sector) {
        Marker::Target
    } else {
        Marker::Unmarked
    }
}

/// The `disks` builtin: one line per detected disk, or a single line
/// when there is none. Read-only by construction (see [`inventory`]).
fn list_disks() {
    // The desktop has its disks in use: each read waits its turn there, and
    // nothing looks for them again.
    let mounted = crate::userland::storage::disks();
    for (id, disk) in mounted {
        print_disk("disks", id, disk, marker_of(disk));
    }
    if !mounted.is_empty() {
        return;
    }
    let entries = inventory();
    if entries.is_empty() {
        serial_println!("disks: no disks detected");
        return;
    }
    for entry in &entries {
        print_entry("disks", entry);
    }
}

/// `disks check <id> [write]`: how a disk works, for a machine that is far
/// away. It only reads, except that `write` also tries the end of the log
/// region ([`crate::logdisk::check_writing`]).
fn check_disk(rest: &str) {
    let mut words = rest.split_whitespace();
    let (id, writes) = match (words.next(), words.next(), words.next()) {
        (Some(id), None, None) => (id, false),
        (Some(id), Some("write"), None) => (id, true),
        _ => {
            serial_println!("usage: disks check <device> [write]");
            return;
        }
    };
    // As in `list_disks`.
    let mounted = crate::userland::storage::disks();
    let found = if mounted.is_empty() {
        ata::inventory(&crate::pci::scan_quiet())
    } else {
        Vec::new()
    };
    let Some((_, disk)) = mounted.iter().chain(&found).find(|(name, _)| name == id) else {
        serial_println!("disks: no disk {id}");
        return;
    };
    read_speed(id, disk);
    if writes {
        match crate::logdisk::check_writing(disk) {
            Ok(()) => serial_println!("disks: {id} written, read back and restored"),
            Err(why) => serial_println!("disks: {id} write check: {why}"),
        }
    }
    let ata::Disk::PciIde(ide) = disk else {
        return;
    };
    let (mode, health) = ide.state();
    let count = |count: &AtomicU32| count.load(Ordering::Relaxed);
    serial_println!(
        "disks: {id} {mode:?}, {} errors, {} retries, {} resets since the start{}",
        count(&health.errors),
        count(&health.retries),
        count(&health.resets),
        if health.is_down() { ", given up" } else { "" }
    );
    if let Some((failure, lba)) = health.last() {
        serial_println!("disks: {id} last error: {failure:02x?} at LBA {lba}");
    }
}

fn read_speed(id: &str, disk: &ata::Disk) {
    const PIECE: u32 = 128;
    const PIECES: u32 = 32 * 2048 / PIECE;
    const LONGEST_US: u64 = 3_000_000;
    let mut buf = alloc::vec![0u8; PIECE as usize * 512];
    // The ticks stand still while a command is polled with interrupts off.
    let start = clock::counter();
    let elapsed = || clock::counts_to_us(clock::counter() - start);
    let mut read = 0;
    let pieces = PIECES.min(disk.sectors() / PIECE);
    while read < pieces && elapsed() < LONGEST_US {
        if !disk.read_sectors(read * PIECE, &mut buf) {
            serial_println!("disks: {id} does not read at LBA {}", read * PIECE);
            return;
        }
        read += 1;
    }
    let ms = (elapsed() / 1_000).max(1);
    let kib = u64::from(read) * u64::from(PIECE) / 2;
    let tenths = kib * 10_000 / 1024 / ms;
    serial_println!(
        "disks: {id} read {kib} KiB in {ms} ms, {}.{} MiB/s",
        tenths / 10,
        tenths % 10
    );
}

/// The one canonical device line — id, model, size, marker state —
/// printed for every disk `disks` lists and for the device the guided
/// builtins resolve, **before** anything may be written (AGENTS.md:
/// show the exact device and its size before acting).
fn print_entry(cmd: &str, entry: &Entry) {
    print_disk(cmd, &entry.id, &entry.disk, entry.marker);
}

fn print_disk(cmd: &str, id: &str, disk: &ata::Disk, marker: Marker) {
    let mut name_buf = [0u8; 40];
    // Model bytes come from the device (untrusted) and `serial_print!`
    // evaluates its arguments twice, so sanitize into the buffer once
    // and pass the `&str` — `ata::Drive::model_name`'s contract.
    let model = disk.model_name(&mut name_buf);
    let sectors = u64::from(disk.sectors());
    serial_println!(
        "{cmd}: {id} '{model}' {sectors} sectors ({} MiB) {}",
        sectors / 2048,
        marker.as_str(),
    );
}

/// Shared front half of `install` / `netinstall`
/// (docs/installer.md §7.1): parse `<device> [yes]`, resolve the
/// device, show its line, and refuse — **before any write** —
/// everything that is not a confirmed, wipe-marked target. Only then
/// does the real install run (`install::guided_install` or
/// `install::netinstall_run`), which shares the boot proofs' GPT →
/// format → copy → read-back → GRUB flow.
///
/// The rules, in order:
///
/// 1. at most two words — the device id and the literal `yes`; no
///    arguments print the usage line,
/// 2. the id must resolve against the read-only inventory,
/// 3. the disk must carry the `reemplazo-target-v1` wipe marker: an
///    unmarked (or unreadable) disk is refused **even with** the
///    confirmation typed out. This is the fail-closed rule that makes
///    these commands safe at all: they only ever format a disk
///    someone deliberately marked (AGENTS.md),
/// 4. the confirmation must be the literal `yes`.
///
/// Every refusal above is a line and a fresh prompt (the shell's
/// fail-soft discipline); only a *disk* failure after the writes start
/// is `FATAL:` + halt inside `install_payload`, exactly like the boot
/// proofs — a half-installed target must never look like a success.
fn guided_cmd(stack: &mut Stack, payloads: &Payloads, cmd: &str, rest: &str) {
    let mut words = rest.split_whitespace();
    let Some(id) = words.next() else {
        serial_println!("usage: {cmd} <device> yes   (list devices with `disks`)");
        return;
    };
    let confirm = words.next();
    if words.next().is_some() {
        serial_println!("usage: {cmd} <device> yes   (list devices with `disks`)");
        return;
    }

    let entries = inventory();
    let Some(entry) = entries.iter().find(|e| e.id == id) else {
        serial_println!("{cmd}: unknown device '{id}' (list devices with `disks`)");
        return;
    };
    // Show the exact device and its size first — before any check
    // decides whether it may be written.
    print_entry(cmd, entry);

    // Rule 1 (hard): only a wipe-marked disk may be formatted, with or
    // without the confirmation.
    match entry.marker {
        Marker::Target => {}
        Marker::Unreadable => {
            serial_println!("{cmd}: cannot read LBA0 of {} — refusing", entry.id);
            return;
        }
        Marker::Source => {
            serial_println!(
                "{cmd}: {} holds the installer source volume — refusing to format it",
                entry.id
            );
            return;
        }
        Marker::Unmarked => {
            serial_println!(
                "{cmd}: {} has no wipe marker ({}) — refusing to format an unmarked disk",
                entry.id,
                ata::TARGET_MARKER_TEXT
            );
            return;
        }
    }

    // Rule 2: explicit confirmation, the literal `yes`.
    if confirm != Some("yes") {
        serial_println!(
            "{cmd}: refusing without confirmation — type `{cmd} {} yes`",
            entry.id
        );
        return;
    }

    // The install itself. The offline path copies the source volume's
    // payload files when one is attached (the boot proof's set); with
    // none — the real-hardware case, DVD ISO plus an empty disk — only
    // `/KERNEL.ELF` goes to p2, which is all the boot path needs.
    let source = entries
        .iter()
        .find(|e| e.marker == Marker::Source)
        .map(|e| &e.disk);
    let result = if cmd == "netinstall" {
        install::netinstall_run(stack, &entry.disk, payloads)
    } else if cmd == "netinstall-real" {
        // Opt-in: the CI smoke keeps using the in-container mock; the
        // real source needs sky2 + DNS + TLS and a published payload.
        install::netprove_https(
            stack,
            Some(&entry.disk),
            payloads,
            install::NETINSTALL_REAL_URL,
        )
    } else {
        install::guided_install(&entry.disk, install::Permit::Marked, payloads, source)
    };
    match result {
        Ok(()) => serial_println!(
            "{cmd}: done — {} now holds GPT + FAT16 + GRUB (reboot from it)",
            entry.id
        ),
        Err(e) => serial_println!("{cmd}: {e}"),
    }
}
