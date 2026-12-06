//! D-53 source projections: the idle fix and the network observability.
//!
//! The fan finding's fix lives in the kernel's pointer present path and in the
//! shell's input loop; the observability lives in `netstack`, the idle meter
//! and the periodic line. The host cannot execute any of it (D-11), and the
//! QEMU lane can prove the *line* but not the failure modes it exists for (a
//! saturated pointer present, a DHCP socket that keeps retransmitting after
//! give-up). These pins guard the wiring those lanes cannot see.
//!
//! They share `f15_pins`' comment- and literal-aware projection, so neither a
//! comment nor a literal can satisfy a structural needle — except where the
//! test explicitly reads the raw bytes to pin an emitted string.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// The raw (unprojected) source: string literals and comments are blanked
    /// by the projection, so the exact emitted line and its marker are pinned
    /// against the shipped bytes instead.
    fn raw(relative: &str) -> String {
        std::fs::read_to_string(crate::repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

    /// The fan fix's mechanism: a pointer report must flush **only** the
    /// pointer. `present_cursor` degrades to a full present whenever anything
    /// else is pending (so no scene change is ever dropped), and the shell's
    /// mouse arm must no longer re-present the whole scene per record.
    #[test]
    fn a_pointer_report_presents_only_the_pointer() {
        let compositor = code("kernel/src/gfx/compositor.rs");
        let body = block_after(&compositor, "pub fn present_cursor(", "compositor.rs");
        for gate in ["!self.cursor_bg.valid", "self.dirty", "self.full_damage"] {
            assert!(
                body.contains(gate),
                "present_cursor must degrade to a full present when {gate} is pending"
            );
        }
        assert!(
            body.contains("self.flush()"),
            "the pointer-only present must flush the damaged cursor rows"
        );

        let pump = code("kernel/src/userland/gfx_event.rs");
        let flush = block_after(&pump, "fn flush_cursor(", "gfx_event.rs");
        assert!(
            flush.contains("present_cursor()"),
            "the event pump must flush the pointer through present_cursor"
        );
        assert!(
            pump.contains("if cursor_moved {"),
            "the flush must be gated on real motion"
        );

        let shell = code("user/tabshell/src/shell.rs");
        let start = index_of(&shell, "match event.kind {", "shell.rs");
        let end = shell[start..]
            .find("sys::key_read()")
            .map(|offset| start + offset)
            .unwrap_or_else(|| {
                panic!("shell.rs: the input match no longer ends before sys::key_read()")
            });
        let mouse_arm = &shell[start..end];
        assert!(
            !mouse_arm.contains("present_bar"),
            "a mouse record must not present the whole scene (the D-53 fan)"
        );
        assert!(
            mouse_arm.contains("mouse_ok("),
            "the mouse arm must keep the MOUSE_OK marker"
        );
    }

    /// The DHCP give-up is final and observable: the timeout prints the marker
    /// once, clears the active flag **and** removes the socket, so
    /// `Stack::poll` can no longer dispatch (and retransmit) it.
    #[test]
    fn the_dhcp_giveup_is_final_and_prints_its_marker() {
        let netstack = code("kernel/src/netstack.rs");
        let body = block_after(&netstack, "pub fn lazy_dhcp_step(", "netstack.rs");
        let timeout_at = index_of(body, "lazy_dhcp_deadline", "lazy_dhcp_step");
        let giveup = &body[timeout_at..];
        assert!(
            giveup.contains("self.sockets.remove(handle)"),
            "the give-up must refund the socket; setting the flag alone left smoltcp retransmitting"
        );
        assert!(
            giveup.contains("self.lazy_dhcp_active = false"),
            "the give-up must stop the pump"
        );
        // The marker is a string literal (blanked by the projection), so the
        // exact shipped bytes are pinned instead: one give-up site, one line.
        let text = raw("kernel/src/netstack.rs");
        assert_eq!(
            text.matches("\"TABSHELL_DHCP_TIMEOUT\"").count(),
            1,
            "exactly one give-up site prints the marker"
        );
        assert!(
            text.contains("serial_println!(\"TABSHELL_DHCP_TIMEOUT\")"),
            "the silent timeout must print its marker"
        );
    }

    /// The frame counters live at the driver boundary — the one place every
    /// NIC shares — and the boot-ring line prints them with the idle percent.
    #[test]
    fn the_frame_counters_count_at_the_driver_boundaries() {
        let netstack = code("kernel/src/netstack.rs");
        let send = block_after(&netstack, "pub fn send_frame(", "netstack.rs");
        assert!(
            send.contains("TX_FRAMES.fetch_add"),
            "a sent frame must count"
        );
        assert!(
            send.contains("TX_ERRORS.fetch_add"),
            "a refused frame must count as err"
        );
        let recv = block_after(&netstack, "pub fn recv_frame(", "netstack.rs");
        assert!(
            recv.contains("RX_FRAMES.fetch_add"),
            "a received frame must count"
        );

        let idle = code("kernel/src/idle.rs");
        assert!(
            idle.contains("frame_counters()"),
            "the periodic line must carry the driver counters"
        );
        assert!(
            idle.contains("mmpolicy::IDLE_REPORT_PERIOD_MS"),
            "the line must be rate-limited by the pinned period"
        );
        assert!(
            idle.contains("mmpolicy::idle_percent("),
            "the percentage comes from the host-tested policy"
        );
        // The shipped line shape, pinned on the raw bytes (the format string is
        // a literal the projection blanks).
        let text = raw("kernel/src/idle.rs");
        assert!(
            text.contains("\"idle: {percent}% net: tx={tx} rx={rx} err={err}\""),
            "the shipped line shape changed; the lane's parser would time out"
        );
    }

    /// The meter counts real parks at both sleep sites; the idle percentage is
    /// not a guess derived from loop counters.
    #[test]
    fn the_idle_meter_counts_the_park_sites() {
        let power = code("kernel/src/power.rs");
        let syscall_park = block_after(&power, "pub(crate) unsafe fn idle_syscall(", "power.rs");
        assert!(
            syscall_park.contains("crate::idle::note_park()"),
            "the syscall park must be counted"
        );
        let idle = block_after(&power, "pub(crate) fn idle(", "power.rs");
        assert!(
            idle.contains("crate::idle::note_park()"),
            "the kernel-mode sleep must be counted too"
        );
        let events = code("kernel/src/userland/gfx_event.rs");
        assert!(
            events.contains("crate::idle::report_due_now()"),
            "the shell's wait loop is where the periodic line is sampled"
        );
    }
}
