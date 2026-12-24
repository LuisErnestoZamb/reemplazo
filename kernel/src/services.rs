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
/// Last PIT tick the **yield** pump ran on (`service_due`'s left-hand side).
static LAST_TICK: AtomicU64 = AtomicU64::new(0);
/// Last PIT tick the **IRQ0** pump ran on. A separate gate, not a shared one:
/// the timer path must never consume the slot the yield path needs for the
/// blocking sshd session.
static LAST_TIMER_TICK: AtomicU64 = AtomicU64::new(0);
/// Bounded network steps taken from the IRQ0 path (the D-54 observable).
static TIMER_STEPS: AtomicU64 = AtomicU64::new(0);
/// One-shot marker latch: the timer-path proof prints once per boot.
static TIMER_MARKER: AtomicBool = AtomicBool::new(false);
/// Print `TABSHELL_TIMER_PUMP_OK` after this many IRQ0 network steps (~2 s at
/// 100 Hz): the lane's proof that the parked shell's pump really runs.
const TIMER_MARKER_AT: u64 = 200;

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
    // Register the socket syscalls (bind, listen, accept, send, recv, close)
    crate::userland::socket::register(stack);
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
    let sshd_up = crate::sshd::listen(stack);
    if sshd_up {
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
    // D-54: the fixed status bar takes the console's last row out of the
    // scrolling region and reports the fields the timer path keeps fresh.
    crate::status_bar::note_sshd(sshd_up);
    crate::status_bar::enable();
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
    if !due(&LAST_TICK) {
        return;
    }
    let Some(ptr) = stack_ptr() else {
        return;
    };
    // SAFETY: `arm` stored the address of the pinned stack local that
    // outlives every user syscall. This runs on the single core inside the
    // `int 0x80` gate (IF=0), so no other `&mut Stack` can be live: the
    // pump is the only consumer while it holds the CPU, and no reference
    // outlives this call. The borrow checker cannot see that property of
    // the raw pointer (the `userland::net::with_stack` idiom).
    let stack = unsafe { &mut *(ptr) };
    network_step(stack);
    // The sshd session is the one deliberate block (bounded by the existing
    // `SESSION_DEADLINE_MS`); `serve_ready` returns at once unless a client
    // completed the TCP handshake. Deliberately **not** in the IRQ0 slice.
    // SAFETY: as above; `CONFIG` was written by `arm` before `ARMED`.
    let cfg = unsafe { (*CONFIG.0.get()).as_ref() };
    if let Some(cfg) = cfg {
        // Pump-only soft-TX mode (packet §8 F1): a transmit error is logged
        // and the frame dropped instead of halting, so a broken sky2 cannot
        // freeze the shell inside `sys_yield`. The window is closed
        // immediately after the stack work; every other TX path keeps the
        // fail-closed halt.
        crate::netstack::set_soft_tx(true);
        crate::sshd::serve_ready(stack, cfg);
        crate::netstack::set_soft_tx(false);
    }
}

/// The **IRQ0** slice of the same pump (D-54).
///
/// # Why the timer path exists
///
/// The yield hook only fires when the shell yields. A parked shell spends its
/// time inside `gfx_wait_event` → `power::idle_syscall` (`sti; hlt; cli`), so
/// the pump ran at roughly the shell's loop rate, not the tick rate, and a
/// real LAN router (seconds to OFFER, unlike slirp's instant answer) could
/// retransmit past it — the operator's `tx=2 rx=11` with no lease.
///
/// IRQ0 is the *only* wakeup a park sees, so the bounded network slice runs
/// there too: at most one step per tick, ingress + timers + the non-blocking
/// DHCP step. It never serves an sshd session (that can block for the session
/// deadline) and never prints except its one-shot marker.
///
/// # Reentrancy with the yield hook
///
/// Both paths run with interrupts masked: the `int 0x80` gate returns from the
/// IRQ handler with IF=0, and the IRQ handler itself runs on an interrupt
/// gate. Neither can preempt the other, so the single `&mut Stack` has exactly
/// one consumer at a time. Each path has its **own** `service_due` gate, so
/// neither starves the other.
pub fn tick_timer() {
    // Checked first, so that the tick is not spent.
    if crate::netstack::in_use() {
        return;
    }
    if !due(&LAST_TIMER_TICK) {
        return;
    }
    let Some(ptr) = stack_ptr() else {
        return;
    };
    // SAFETY: identical to `tick` — same pinned stack, single core, IF=0 in
    // both call sites, no reference escapes this call.
    let stack = unsafe { &mut *(ptr) };
    network_step(stack);
    // Non-blocking sshd step (wedge fix): safe from the timer path because
    // serve_ready never spins on a clock deadline — it stores progress and
    // returns. Both pump paths advance the session.
    // SAFETY: as above; `CONFIG` was written by `arm` before `ARMED`.
    let cfg = unsafe { (*CONFIG.0.get()).as_ref() };
    if let Some(cfg) = cfg {
        crate::netstack::set_soft_tx(true);
        crate::sshd::serve_ready(stack, cfg);
        crate::netstack::set_soft_tx(false);
    }
    // D-54 amendment: the bar's draw lives on the timer path, right after the
    // step that refreshed the DHCP state. A parked shell still reports.
    crate::status_bar::tick(stack);
    let steps = TIMER_STEPS.fetch_add(1, Ordering::Relaxed) + 1;
    if steps == TIMER_MARKER_AT && !TIMER_MARKER.swap(true, Ordering::Relaxed) {
        // One line, once, from the interrupt context: the lane's proof that
        // the parked shell's pump runs on the timer path (D-54). A serial
        // write is a bounded port loop with IF=0 and no lock.
        serial_println!("TABSHELL_TIMER_PUMP_OK");
    }
}

/// The cadence gate shared by both pump paths: has **this** path already run
/// on this tick? A zero tick is "the PIT is not armed" and never fires.
fn due(last_tick: &AtomicU64) -> bool {
    if !ARMED.load(Ordering::Relaxed) {
        return false;
    }
    let now = crate::pit::ticks();
    let last = last_tick.load(Ordering::Relaxed);
    if !mmpolicy::service_due(last, now) {
        return false;
    }
    last_tick.store(now, Ordering::Relaxed);
    true
}

/// Is the combined-mode services pump armed? Modules whose work the timer
/// path owns (the screenshot listener/stream, D-58) ask this instead of
/// re-deriving the boot mode; every other boot leaves it `false`, so their
/// own poller keeps the legacy behaviour.
pub(crate) fn timer_pump_armed() -> bool {
    ARMED.load(Ordering::Relaxed)
}

fn stack_ptr() -> Option<*mut Stack> {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    if ptr == 0 {
        None
    } else {
        Some(ptr as *mut Stack)
    }
}

/// One bounded, non-blocking network step: ingress, egress, timers (netlog and
/// the armed screenshot pump are inside `poll`), then one DHCP step. Safe from
/// the IRQ0 handler because nothing here waits on a peer.
fn network_step(stack: &mut Stack) {
    // Pump-only soft-TX mode (packet §8 F1): a transmit error is logged and
    // the frame dropped instead of halting, so a broken sky2 cannot freeze the
    // shell (nor the IRQ). The step is additive: a lease appends its address
    // beside the static one and prints `TABSHELL_DHCP_OK` once; a timeout is
    // silent.
    crate::netstack::set_soft_tx(true);
    stack.poll();
    stack.lazy_dhcp_step();
    crate::netstack::set_soft_tx(false);
}
