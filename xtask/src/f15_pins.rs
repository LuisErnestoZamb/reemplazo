//! Host-side source projections for the F1.5 polish feature (D-49).
//!
//! The kernel is never host-tested (D-11), so — exactly like `ual6_pins` —
//! these tests inspect the shipped source rather than a model of it. They
//! are structural guards: they pin **where** the two measured fixes are
//! wired, not that the wiring is correct. The runtime proof is the QEMU
//! lanes (`cargo xtask tabshell`) and, for the real defect, the operator's
//! hardware re-boot (D-49 §3).
//!
//! The projection strips `//` line comments (F1.5's files have no `//`
//! inside string literals on the pinned lines) so a comment cannot satisfy a
//! needle. It is deliberately narrower than `ual6_pins`'s full sanitizer:
//! this feature's invariants are orderings and call sites, not fail-closed
//! statement shapes.

#[cfg(test)]
mod tests {
    use crate::repo_root;

    /// Read a source file, stripping `//` line comments (keeps block
    /// comments; none of the pinned needles live inside one).
    fn code(relative: &str) -> String {
        let text = std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"));
        text.lines()
            .map(|line| match line.find("//") {
                Some(at) => &line[..at],
                None => line,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn index_of(haystack: &str, needle: &str, label: &str) -> usize {
        haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{label}: missing `{needle}`"))
    }

    /// Increment 1: the yield-park policy is pure and host-tested in
    /// `mmpolicy`, and `sys_yield` consults it *and* the only park primitive
    /// the ring-3 path may use (`idle_syscall`, `sti; hlt; cli`).
    #[test]
    fn sys_yield_parks_through_the_ring3_safe_primitive() {
        let policy = code("mmpolicy/src/lib.rs");
        assert!(policy.contains("pub const fn should_park_yield"));

        let syscall = code("kernel/src/userland/syscall.rs");
        let start = index_of(&syscall, "fn sys_yield(", "syscall.rs");
        let body = &syscall[start..];
        let end = body.find("\n}\n").unwrap_or(body.len());
        let body = &body[..end];
        assert!(body.contains("mmpolicy::should_park_yield"));
        assert!(body.contains("crate::power::idle_syscall()"));
        // The HLT is never taken inside the scheduler's IrqGuard: the park
        // call site must be in `sys_yield`, not in `schedule`.
        let sched = code("kernel/src/userland/sched.rs");
        let schedule = index_of(&sched, "pub fn schedule(", "sched.rs");
        let schedule_body = &sched[schedule..];
        let schedule_end = schedule_body.find("\n}\n").unwrap_or(schedule_body.len());
        assert!(
            !schedule_body[..schedule_end].contains("idle_syscall"),
            "the HLT must not move into schedule()'s IrqGuard"
        );
    }

    /// Increment 1 (wakeup audit): IRQ0 is accounted **before** the
    /// scheduler hook runs, so a park is always woken within one tick.
    #[test]
    fn irq0_accounts_the_tick_before_the_scheduler_hook() {
        let idt = code("kernel/src/idt.rs");
        let arm = index_of(&idt, "32 => {", "idt.rs IRQ0 arm");
        let arm_body = &idt[arm..];
        let tick = index_of(arm_body, "crate::pit::tick()", "IRQ0 arm");
        let on_tick = index_of(arm_body, "crate::pit::on_tick(frame)", "IRQ0 arm");
        assert!(
            tick < on_tick,
            "the tick must be accounted before on_tick can park a process"
        );
    }

    /// Increment 2: the shell's loop waits on the parking event service and
    /// still yields to a runnable app; the wait precedes the handoff.
    #[test]
    fn shell_waits_on_the_event_service_then_yields() {
        let shell = code("user/tabshell/src/shell.rs");
        let run = index_of(&shell, "pub fn run() -> !", "shell.rs");
        let loop_body = &shell[run..];
        let wait = index_of(loop_body, "sys::gfx_wait_event(", "shell.rs run loop");
        // `await_ack` also yields earlier in the file, so scope the handoff
        // search to *after* the parking wait inside the run loop.
        assert!(
            loop_body[wait..].contains("sys::yield_now()"),
            "the run loop must yield to a runnable app after the parking wait"
        );
        assert!(loop_body.contains("EventRecord::from_bytes"));
    }

    /// Increment 3: the tab-shell branch initialises the pointer before the
    /// ring-3 handoff, and the event pump polls the USB pointer into the
    /// compositor's motion-only API.
    #[test]
    fn tabshell_initialises_the_pointer_and_the_pump_feeds_the_cursor() {
        let main = code("kernel/src/main.rs");
        let tabshell = index_of(&main, "hw: tabshell mode", "main.rs");
        let branch = &main[tabshell..];
        let mouse = index_of(branch, "mouse::init()", "tabshell branch");
        let boot = index_of(branch, "crate::userland::boot_proof()", "tabshell branch");
        assert!(mouse < boot, "the pointer must be up before ring 3 starts");

        let pump = code("kernel/src/userland/gfx_event.rs");
        assert!(pump.contains("crate::usb::poll_pointer()"));
        assert!(pump.contains("crate::mouse::poll()"));
        assert!(pump.contains("pointer_move("));

        let compositor = code("kernel/src/gfx/compositor.rs");
        assert!(compositor.contains("pub fn pointer_move("));

        let usb = code("kernel/src/usb.rs");
        assert!(usb.contains("find_boot_mouse("));
        assert!(usb.contains("pub fn poll_pointer("));
        assert!(usb.contains("pub fn pointer_available("));
    }

    /// The USB pointer is fail-soft: the driver's runtime failure latches the
    /// pipe dead and must not halt, and a pointer probe failure is logged.
    #[test]
    fn the_usb_pointer_degrades_instead_of_halting() {
        let usb = code("kernel/src/usb.rs");
        let start = index_of(&usb, "pub fn poll_pointer(", "usb.rs");
        let body = &usb[start..];
        let end = body.find("\n}\n").unwrap_or(body.len());
        assert!(
            !body[..end].contains("halt()") && !body[..end].contains("fatal("),
            "a pointer runtime failure must latch the pipe dead, never halt"
        );
        assert!(body[..end].contains("dead = true"));
    }
}
