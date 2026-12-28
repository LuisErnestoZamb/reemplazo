//! Network work that goes on while the desktop runs: the timer steps the stack
//! ([`keep_moving`]), and a boot that brings the keys and the service has
//! remote access ([`start_beside_desktop`]).
//!
//! Every failure here is one line and never a halt: the desktop works without
//! a network. A card that stops sending is switched off
//! (`netstack::set_soft_tx`).

use crate::keyfile::ServerConfig;
use crate::netstack::Stack;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The kernel's stack, as an integer: no `&mut` outlives a call.
static STACK_PTR: AtomicU64 = AtomicU64::new(0);
/// See [`start_beside_desktop`].
static BESIDE_DESKTOP: AtomicBool = AtomicBool::new(false);
/// Steps that the timer took.
static TIMER_STEPS: AtomicU64 = AtomicU64::new(0);
static TIMER_MARKER: AtomicBool = AtomicBool::new(false);
/// `SERVICES_TIMER_OK` comes after this many of them, about two seconds.
const TIMER_MARKER_AT: u64 = 200;

/// Remote access to a machine with the desktop, for whoever brings it up: the
/// SSH service in ring 3, and its one-shot screenshot port. Only a boot that
/// carries both the keys (`sshd`) and the service (`sshd3`) has them, and
/// `iso-user` refuses such an image. Called before the sign-in, so that a
/// machine that waits there can be reached.
///
/// `netlog`: also serve the serial output on [`crate::netlog::PORT`]. That
/// port asks nobody who they are, so a boot has to ask for it with its flag.
pub(crate) fn start_beside_desktop(stack: &mut Stack, cfg: &ServerConfig, netlog: bool) {
    // QEMU forwards its ports to slirp's guest address. A real machine can have
    // the same card, so the card does not tell.
    if crate::cpu::virtual_machine() {
        stack.keep_address(net::SLIRP_GUEST_IP, 24, net::SLIRP_GATEWAY);
    } else {
        stack.keep_address(
            crate::hwtest::ADDR,
            crate::hwtest::PREFIX,
            crate::hwtest::GW,
        );
    }
    if !crate::sshd::start_beside_desktop(cfg) {
        return;
    }
    if netlog && !stack.netlog_listen(crate::netlog::PORT) {
        serial_println!("netlog: cannot listen on :{}", crate::netlog::PORT);
    }
    BESIDE_DESKTOP.store(true, Ordering::Relaxed);
    keep_moving(stack);
    serial_println!("services: ssh beside the desktop, netlog {netlog}");
}

/// Does the SSH service run beside the desktop?
pub(crate) fn beside_desktop() -> bool {
    BESIDE_DESKTOP.load(Ordering::Relaxed)
}

/// From now on the timer steps the network, so that connections go on while no
/// program makes a network call. Called when the boot is done with the stack.
pub(crate) fn keep_moving(stack: &mut Stack) {
    STACK_PTR.store(stack as *mut Stack as u64, Ordering::Relaxed);
}

/// Say once that the timer moves the network, beside a remote service, and what
/// loaded drivers said. Called when a program yields: neither the timer nor an
/// interrupt may print into the middle of a line.
pub(crate) fn report_timer() {
    if beside_desktop()
        && TIMER_STEPS.load(Ordering::Relaxed) >= TIMER_MARKER_AT
        && !TIMER_MARKER.swap(true, Ordering::Relaxed)
    {
        serial_println!("SERVICES_TIMER_OK");
    }
    crate::driver_host::report();
}

/// One bounded step of the network in the timer's interrupt: what arrived, what
/// is due, and the two data streams (`netlog`, `screenshot`), which
/// `Stack::poll` moves. It never waits.
///
/// Nobody else is using the stack: a system call that lets interrupts in while
/// it has it marks it [`crate::netstack::in_use`], and everything else that
/// uses it runs with interrupts off.
pub fn tick_timer() {
    let ptr = STACK_PTR.load(Ordering::Relaxed);
    // An open TLS session keeps a borrow of the stack's parts, and its own calls
    // step the network.
    if ptr == 0 || crate::netstack::in_use() || crate::userland::net::tls_busy() {
        return;
    }
    // SAFETY: `keep_moving` stored the address of the stack that lives as long
    // as the machine runs. One processor, interrupts are off in the timer's
    // handler, and the checks above leave no other `&mut Stack` in use. None
    // outlives this call.
    let stack = unsafe { &mut *(ptr as *mut Stack) };
    crate::userland::net::abort_leftovers(stack);
    stack.poll();
    TIMER_STEPS.fetch_add(1, Ordering::Relaxed);
}
