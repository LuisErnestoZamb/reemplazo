//! Combined-mode services for the tab-shell boot (packet 46 §2 increments 2–3).
//!
//! When the same boot carries the `tabshell` flag **and** the 64-byte `sshd`
//! module, the tab shell becomes the operator's remote console: a
//! deterministic static address, the ring-3 sshd (`:2222`, a process of its
//! own next to the shell, `crate::sshd`), the netlog (`:2224`) listener, a
//! **lazy** DHCP proof, and the one-shot screenshot port (`:2226`, armed only
//! by an authenticated exec). A bounded service pump keeps the network alive
//! from the shell's yields and from the timer tick, one stack step each at most
//! once per tick, so the shell never busy-polls the network. The desktop has
//! only the timer's part ([`keep_moving`]).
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
//! down. A card that stops sending is switched off (`netstack::set_soft_tx`),
//! whoever sends: the pump or a process through its socket calls.

use crate::keyfile::ServerConfig;
use crate::netstack::Stack;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Raw pointer to the kernel-owned stack, stored as an integer exactly like
/// `userland::net::register` (no `&mut` outlives the call).
static STACK_PTR: AtomicU64 = AtomicU64::new(0);
/// One-shot latch: the pump does nothing at all in every other boot.
static ARMED: AtomicBool = AtomicBool::new(false);
/// See [`keep_moving`].
static MOVING: AtomicBool = AtomicBool::new(false);
/// Last PIT tick the **yield** pump ran on (`service_due`'s left-hand side).
static LAST_TICK: AtomicU64 = AtomicU64::new(0);
/// Last PIT tick the **IRQ0** pump ran on. A separate gate, not a shared one:
/// neither path may starve the other.
static LAST_TIMER_TICK: AtomicU64 = AtomicU64::new(0);
/// Bounded network steps taken from the IRQ0 path (the D-54 observable).
static TIMER_STEPS: AtomicU64 = AtomicU64::new(0);
/// One-shot marker latch: the timer-path proof prints once per boot.
static TIMER_MARKER: AtomicBool = AtomicBool::new(false);
/// Print `TABSHELL_TIMER_PUMP_OK` after this many IRQ0 network steps (~2 s at
/// 100 Hz): the lane's proof that the parked shell's pump really runs.
const TIMER_MARKER_AT: u64 = 200;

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
    crate::netstack::set_soft_tx();
    if crate::sshd::stage_beside_shell(&cfg) {
        serial_println!(
            "hw: tabshell: the ring-3 sshd will serve on :{}",
            crate::sshd::LISTEN_PORT
        );
    } else {
        serial_println!("hw: tabshell: no `sshd3` module — no remote access");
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
    crate::status_bar::enable();
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
    LAST_TICK.store(crate::pit::ticks(), Ordering::Relaxed);
    ARMED.store(true, Ordering::Relaxed);
    serial_println!(
        "hw: tabshell combined mode — services pump armed (DHCP + netlog + screenshot)"
    );
}

/// The desktop's part of [`arm`]: from now on the timer steps the network, so
/// that connections go on while no program makes a network call. Called just
/// before the first program, when the boot is done with the stack.
pub(crate) fn keep_moving(stack: &mut Stack) {
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
    MOVING.store(true, Ordering::Relaxed);
}

/// One bounded services step, at most once per PIT tick (packet §2
/// increment 3, §8 F3). Called from the top of `sys_yield`.
pub fn tick() {
    if crate::netstack::in_use() {
        return;
    }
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
/// DHCP step. It never prints except its one-shot marker.
///
/// # Reentrancy with the yield hook
///
/// A system call that lets interrupts in while it holds the stack (a network
/// wait, a remote command) marks it `netstack::in_use`, and this step stays
/// out. Otherwise both paths run with interrupts masked: the `int 0x80` gate
/// returns from the IRQ handler with IF=0, and the IRQ handler itself runs on
/// an interrupt gate. Neither can preempt the other, so the single `&mut Stack` has exactly
/// one consumer at a time. Each path has its **own** `service_due` gate, so
/// neither starves the other.
pub fn tick_timer() {
    // Checked first, so that the tick is not spent.
    if crate::netstack::in_use() {
        return;
    }
    if MOVING.load(Ordering::Relaxed)
        // An open session keeps a borrow of the stack's parts, and its own
        // calls step the network.
        && !crate::userland::net::tls_busy()
        && let Some(ptr) = stack_ptr()
    {
        // SAFETY: as below, and `keep_moving` stored the same pinned stack.
        let stack = unsafe { &mut *ptr };
        crate::userland::net::abort_leftovers(stack);
        stack.poll();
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
    // The step is additive: a lease appends its address beside the static one
    // and prints `TABSHELL_DHCP_OK` once; a timeout is silent.
    stack.poll();
    stack.lazy_dhcp_step();
}
