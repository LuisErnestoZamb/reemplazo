//! Combined-mode services for the tab-shell boot (packet 46 §2 increments 2–3).
//!
//! When the same boot carries the `tabshell` flag **and** the 64-byte `sshd`
//! module, the tab shell becomes the operator's remote console: a
//! deterministic static address, the existing sshd (`:2222`) and netlog
//! (`:2224`) listeners, a **lazy** DHCP proof, and the one-shot screenshot
//! port (`:2226`, armed only by an authenticated exec). A bounded service
//! pump keeps them alive from the ring-3 **park path** — one stack step at
//! most once per PIT tick, so the shell never busy-polls the network and no
//! network work ever runs in an IRQ handler.
//!
//! # Why `sys_yield` and why at its top
//!
//! The shell calls `gfx_wait_event`/`yield_now` every loop iteration
//! (`user/tabshell/src/shell.rs`), so a yield is the natural 100 Hz service
//! cadence. The hook must run on the caller's **own, fully switched-in**
//! context: after `sched::yield_current` installs a peer's CR3/`current_pid`,
//! this kernel RSP is still the caller's — the half-switched window the park
//! rule forbids (layer-A F1, packet §8 F3). Running the pump at the very top
//! of `sys_yield`, before the switch decision, is the placement that can
//! never observe that window.
//!
//! # Failure policy
//!
//! Every service failure here is one serial line, never a halt: a NIC that
//! came up but cannot carry a frame must not take the keyboard-only shell
//! down. The one exception is structural and lives in `sky2::init` (a
//! present-but-broken probe still `fatal`s before the branch) — packet §4
//! rule 1, a named finding for the next slice. Transmit errors during the
//! pump are **log-and-drop** (`netstack::set_soft_tx`), because the pump's
//! first frame is the first TX ever on the real chip.

use crate::keyfile::ServerConfig;
use crate::netstack::Stack;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Raw pointer to the kernel-owned stack, stored as an integer exactly like
/// `userland::net::register` (no `&mut` outlives the call).
static STACK_PTR: AtomicU64 = AtomicU64::new(0);
/// One-shot latch: the pump does nothing at all in every other boot.
static ARMED: AtomicBool = AtomicBool::new(false);
/// Last PIT tick the pump ran on (`service_due`'s left-hand side).
static LAST_TICK: AtomicU64 = AtomicU64::new(0);

/// The server configuration, copied out of the captured module at arm time.
struct ConfigSlot(core::cell::UnsafeCell<Option<ServerConfig>>);

// SAFETY: written once by `arm` before `ARMED` flips (single core,
// interrupts off inside this boot phase), read only by `tick` on the same
// core with the `int 0x80` gate's IF=0. No concurrent access exists.
unsafe impl Sync for ConfigSlot {}

static CONFIG: ConfigSlot = ConfigSlot(core::cell::UnsafeCell::new(None));

/// Arm the combined mode: deterministic addressing, the inherited listeners,
/// the lazy DHCP attempt and the pump. Called once from `main.rs`'s tabshell
/// branch, before `boot_proof` enters ring 3. Every failure is one line.
pub(crate) fn arm(stack: &mut Stack, cfg: ServerConfig) {
    // The userland network ABI stays registered even though the shell makes
    // no network call: the pool then names this same stack, so a later app
    // cannot observe a half-configured boundary.
    crate::userland::net::register(stack);
    // The `hwtest` bring-up constants: the same /24 the real machine lives
    // on, reachable from the first tick (packet §7 decision 1 — the shell
    // paints immediately, the network is in the background).
    stack.set_static_ipv4_at(
        crate::hwtest::ADDR,
        crate::hwtest::PREFIX,
        crate::hwtest::GW,
    );
    // QEMU's `hostfwd` targets slirp's guest address; harmless on a real LAN.
    stack.add_ipv4(net::SLIRP_GUEST_IP, 24);
    if crate::sshd::listen(stack) {
        serial_println!(
            "hw: tabshell: sshd listening on :{}",
            crate::sshd::LISTEN_PORT
        );
    } else {
        serial_println!(
            "hw: tabshell: sshd could not listen on :{}",
            crate::sshd::LISTEN_PORT
        );
    }
    if stack.netlog_listen(crate::netlog::PORT) {
        serial_println!(
            "hw: tabshell: netlog on :{} (serial over TCP)",
            crate::netlog::PORT
        );
    } else {
        serial_println!(
            "hw: tabshell: netlog could not listen on :{}",
            crate::netlog::PORT
        );
    }
    // The lazy DHCP attempt is armed here but performs **no** I/O: the first
    // DISCOVER leaves on the first pump tick, from the shell's park path —
    // the first real sky2 frames this machine sends.
    stack.enable_lazy_dhcp();
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
    // SAFETY: single-use static; `arm` runs once on the boot core before any
    // `tick` can see `ARMED` (stored last) and before ring 3 starts.
    unsafe { *CONFIG.0.get() = Some(cfg) };
    LAST_TICK.store(crate::pit::ticks(), Ordering::Relaxed);
    ARMED.store(true, Ordering::Relaxed);
    serial_println!(
        "hw: tabshell combined mode — services pump armed (DHCP + sshd + screenshot from the shell's yield)"
    );
}

/// One bounded services step, at most once per PIT tick (packet §2
/// increment 3, §8 F3). Called from the top of `sys_yield`.
pub fn tick() {
    if !ARMED.load(Ordering::Relaxed) {
        return;
    }
    let now = crate::pit::ticks();
    let last = LAST_TICK.load(Ordering::Relaxed);
    if !mmpolicy::service_due(last, now) {
        return;
    }
    LAST_TICK.store(now, Ordering::Relaxed);
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        return;
    }
    // SAFETY: `arm` stored the address of the pinned stack local that
    // outlives every user syscall. This runs on the single core inside the
    // `int 0x80` gate (IF=0), so no other `&mut Stack` can be live: the
    // pump is the only consumer while it holds the CPU, and no reference
    // outlives this call. The borrow checker cannot see that property of
    // the raw pointer (the `userland::net::with_stack` idiom).
    let stack = unsafe { &mut *(ptr as *mut Stack) };
    // Pump-only soft-TX mode (packet §8 F1): a transmit error is logged and
    // the frame dropped instead of halting, so a broken sky2 cannot freeze
    // the shell inside `sys_yield`. The window is closed immediately after
    // the stack work; every other TX path keeps the fail-closed halt.
    crate::netstack::set_soft_tx(true);
    // One stack iteration (ingress, egress, timers; netlog and the armed
    // screenshot pump are inside), then one non-blocking DHCP step. The
    // step is additive: a lease appends its address beside the static one
    // and prints `TABSHELL_DHCP_OK` once; a timeout is silent.
    stack.poll();
    stack.lazy_dhcp_step();
    // The sshd session is the one deliberate block (bounded by the existing
    // `SESSION_DEADLINE_MS`); `serve_ready` returns at once unless a client
    // completed the TCP handshake.
    // SAFETY: as above; `CONFIG` was written by `arm` before `ARMED`.
    let cfg = unsafe { (*CONFIG.0.get()).as_ref() };
    if let Some(cfg) = cfg {
        crate::sshd::serve_ready(stack, cfg);
    }
    crate::netstack::set_soft_tx(false);
}
