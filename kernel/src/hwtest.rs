//! Hardware bring-up mode — the real-machine path with no serial port.
//!
//! When the bootloader passes a multiboot2 module with the command
//! line `sshd` (layout: 64 bytes = host-key seed ‖ authorized key,
//! see [`crate::keyfile::module_config`]), the kernel skips the smoke
//! chain and instead:
//!
//! 1. keeps the NIC the generic probe found (`sky2` on the MacBook),
//! 2. assigns a **static** address on the wired LAN (the smoke's
//!    slirp constants do not apply to real hardware),
//! 3. runs the ring-3 sshd (`crate::sshd`, module `sshd3`), so an operator
//!    can reach the machine over the network,
//! 4. serves **netlog** on :2224: every serial print since the first
//!    line of boot, streamed over TCP (`crate::netlog`) — the
//!    diagnosis channel for everything sshd cannot show.
//!
//! Failures self-heal: no NIC → [`no_nic`] reboots after a grace
//! period; a service that ends or never starts → `crate::sshd::run` reboots;
//! ten minutes without a remote command → [`watchdog_tick`] reboots from the
//! timer, whatever the service is doing. The loader's one-shot entry
//! (`grub-reboot`) then returns the machine to its previous system,
//! so an attempt cannot strand it. If even the reboot does not take,
//! the physical power button is the documented last resort.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::keyfile::ServerConfig;
use crate::netstack::Stack;

/// Static address for the bring-up run: same /24 as the development
/// network the machine lives on, on a host number far from the
/// operator's own. DHCP is deliberately not used: the address must be
/// known without reading the screen.
pub const ADDR: [u8; 4] = [192, 168, 1, 79];
/// Default gateway of that network; its router also answers DNS (both as
/// Debian's DHCP lease on the MacBook reports them, 2026-12-23).
pub const GW: [u8; 4] = [192, 168, 1, 254];
/// Prefix length of the bring-up network.
pub const PREFIX: u8 = 24;

/// Grace period before rebooting when the NIC never came up.
const NO_NIC_GRACE_MS: u64 = 90_000;
/// The machine reboots after this long without an authenticated remote
/// command (`echo` never reaches the kernel, so it does not count).
const SERVE_BUDGET_MS: u64 = 600_000; // 10 minutes
/// Minimum spacing between probe lines.
const PROBE_PERIOD_MS: u64 = 30_000;
/// When the watchdog reboots, in `clock::now_ms`; zero outside this mode.
static DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
/// When the next probe line is due.
static NEXT_PROBE_MS: AtomicU64 = AtomicU64::new(0);
/// Stack buffer for the sky2 stats line; sky2-wire's tests pin the
/// worst-case line under 320 bytes, so 320 never truncates.
const PROBE_STATS_BUF: usize = 320;

/// Bring the mode up and hand the CPU to the service. Never returns: it either
/// keeps serving connections or the machine reboots.
pub fn run(stack: &mut Stack, cfg: &ServerConfig) -> ! {
    let now = crate::clock::now_ms();
    NEXT_PROBE_MS.store(now + PROBE_PERIOD_MS, Ordering::Relaxed);
    start_watchdog();
    // The MacBook2,1 has no serial port: the panel is the only local output.
    // The pixel mirror is normally off during boot proofs; enable it here so
    // the boot log (and these hwtest lines) are painted to the framebuffer.
    // If the framebuffer path is broken (e.g. WB-cached aperture), the MTRR/PAT
    // diagnostics already logged to netlog will explain why; gfxpayload=text in
    // the GRUB entry is the guaranteed-visible fallback (keeps 0xB8000 text).
    crate::fb::enable_mirror();
    crate::vga::idle_flush();
    serial_println!("hw: bring-up mode (sshd module present)");
    stack.set_static_ipv4_at(ADDR, PREFIX, GW);
    // QEMU's `hostfwd` targets the slirp guest address (10.0.2.15),
    // which is not our LAN address: claim it as a secondary so the
    // in-QEMU repro harness reaches the same sshd. Harmless on the
    // real LAN — nothing routes to it there.
    stack.add_ipv4(net::SLIRP_GUEST_IP, 24);
    // netlog (serial over TCP, :2224): the observability channel this
    // mode exists for — the ring captured from the first print on,
    // served to one client (history first, then the live tail). Only
    // this bring-up path ever arms it; normal boots never listen.
    if stack.netlog_listen(crate::netlog::PORT) {
        serial_println!(
            "hw: netlog on :{} (serial over TCP) — history + live tail",
            crate::netlog::PORT
        );
    } else {
        serial_println!("hw: netlog could not listen on :{}", crate::netlog::PORT);
    }
    serial_println!(
        "hw: sshd on 192.168.1.79:{} (sky2) — waiting for a client",
        crate::sshd::LISTEN_PORT
    );
    crate::sshd::run(stack, Some(cfg))
}

/// Start the ten minutes. The boot calls it as soon as it knows the mode, so
/// a failure before [`run`] also ends in a reboot.
pub fn start_watchdog() {
    let deadline = crate::clock::now_ms() + SERVE_BUDGET_MS;
    DEADLINE_MS.store(deadline, Ordering::Relaxed);
}

/// An authenticated command is about to run: restart the ten minutes.
pub fn extend_watchdog() {
    if DEADLINE_MS.load(Ordering::Relaxed) != 0 {
        start_watchdog();
    }
}

/// Reboot once the deadline passed. Called on every IRQ0, so it does not
/// depend on the service: a hung or silent one cannot strand the machine. A
/// kernel that stops is [`reboot_instead_of_halt`]'s case.
///
/// It may interrupt a ring-0 remote command, but only one that has run for ten
/// minutes, and every disk operation the reboot's log flush could collide with
/// is bounded to far less.
pub fn watchdog_tick() {
    let deadline = DEADLINE_MS.load(Ordering::Relaxed);
    if deadline == 0 || crate::clock::now_ms() < deadline {
        return;
    }
    DEADLINE_MS.store(0, Ordering::Relaxed);
    serial_println!(
        "hw: no remote command in {} s; rebooting so the loader returns to the previous system",
        SERVE_BUDGET_MS / 1000
    );
    crate::power::reboot();
}

/// The kernel is about to park for good, where no timer can help. In this mode
/// nobody is at the machine, so reboot instead, after a time to read the
/// screen. Returns at once in every other mode, and on a second failure.
pub fn reboot_instead_of_halt() {
    if DEADLINE_MS.swap(0, Ordering::Relaxed) != 0 {
        serial_println!("hw: the kernel stopped; rebooting in 10 s");
        crate::power::wait_ms(10_000);
        crate::power::reboot();
    }
}

/// The mode's heartbeat, at most one group of lines per [`PROBE_PERIOD_MS`]:
/// the D-53 frame counters, the sky2 TX size-class counters and the SMC fan
/// tachometer (issues #1 and #10). The netlog on :2224 carries them. Called
/// from the service's `sock_accept` poll.
pub fn probe(stack: &mut Stack) {
    if DEADLINE_MS.load(Ordering::Relaxed) == 0 {
        return;
    }
    let now = crate::clock::now_ms();
    if now < NEXT_PROBE_MS.load(Ordering::Relaxed) {
        return;
    }
    NEXT_PROBE_MS.store(now + PROBE_PERIOD_MS, Ordering::Relaxed);
    let (tx, rx, errs) = crate::netstack::frame_counters();
    serial_println!("hw: probe: tx={tx} rx={rx} tx_err={errs}");
    let mut line = [0u8; PROBE_STATS_BUF];
    if let Some(n) = stack.dev.tx_stats_line(&mut line) {
        match core::str::from_utf8(&line[..n]) {
            Ok(text) => serial_println!("{text}"),
            Err(_) => serial_println!("sky2: tx stats not printable (bug)"),
        }
    }
    // How much of the time the CPU sleeps, and how fast and hot it is: a loud
    // fan with a sleeping, slow CPU has another cause than a busy one.
    let (idle, _, _, _) = crate::idle::window();
    let mhz = crate::pstate::status().cur_mhz.unwrap_or(0);
    let celsius = crate::thermal::sample().temp_c.unwrap_or(0);
    serial_println!("hw: idle={idle}% cpu={mhz}MHz temp={celsius}C");
    match crate::thermal::current_fan_rpm() {
        Some(rpm) => {
            serial_println!("thermal: fan {rpm} rpm");
            crate::thermal::report_smc();
        }
        None => serial_println!("thermal: fan -- (SMC silent or latched off)"),
    }
}

/// No NIC at all: wait a grace period (in case the link training is
/// slow), then reboot. `-> !` keeps the caller honest.
pub fn no_nic() -> ! {
    crate::fb::enable_mirror();
    crate::vga::idle_flush();
    serial_println!(
        "hw: no NIC came up (sky2 silent) — rebooting in {} s",
        NO_NIC_GRACE_MS / 1000
    );
    crate::power::wait_ms(NO_NIC_GRACE_MS);
    crate::power::reboot()
}
