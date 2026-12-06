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
        for gate in ["self.dirty", "self.full_damage", "erase_matches_draw()"] {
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

    /// D-54, the trail: the partial present must **erase before it captures**,
    /// and it must refuse the partial path unless the saved backdrop sits
    /// exactly where the pointer was drawn (`erase_matches_draw`). A capture
    /// that runs while the old pointer is still on the surface saves pointer
    /// pixels and repaints them on the next restore — a trail.
    #[test]
    fn the_pointer_backdrop_erases_before_it_captures() {
        let compositor = code("kernel/src/gfx/compositor.rs");
        let body = block_after(&compositor, "pub fn present_cursor(", "compositor.rs");
        let restore = index_of(body, "self.restore_cursor_backdrop()", "present_cursor");
        let capture = index_of(body, "self.capture_cursor_backdrop()", "present_cursor");
        let draw = index_of(body, "self.draw_cursor()", "present_cursor");
        assert!(
            restore < capture && capture < draw,
            "present_cursor must erase, then capture, then draw ({restore} < {capture} < {draw})"
        );
        assert!(
            body.contains("self.cursor_bg.drawn = None"),
            "the erase must clear the drawn footprint before the capture"
        );

        // The gate itself: the partial path is refused unless the backdrop's
        // rectangle is the drawn one.
        let helper = code("kernel/src/gfx/compositor.rs");
        let check = block_after(&helper, "fn erase_matches_draw(", "compositor.rs");
        assert!(
            check.contains("self.drawn == Some(self.rect())"),
            "the backdrop must prove it sits under the drawn pointer"
        );

        // The pointer never enters the mirror-owned band, whose rows no flush
        // writes; a pointer there could never be erased on screen.
        let moves = block_after(&compositor, "pub fn pointer_move(", "compositor.rs");
        assert!(
            moves.contains("mmpolicy::clamp_cursor_y") && moves.contains("console_band_rows()"),
            "pointer motion must clamp below the mirrored console band"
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
            idle.contains("mmpolicy::idle_window("),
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

    /// The meter's unit is the **parked tick**, not a park call (D-54): a park
    /// site sets the one-bit latch, IRQ0 consumes it and counts the tick, and
    /// the line is the parked-ticks-over-ticks window. A busy-spinning loop
    /// sets no latch, so it can no longer read as idle.
    #[test]
    fn the_idle_meter_counts_the_park_sites() {
        let power = code("kernel/src/power.rs");
        let syscall_park = block_after(&power, "pub(crate) unsafe fn idle_syscall(", "power.rs");
        assert!(
            syscall_park.contains("crate::idle::note_park()"),
            "the syscall park must arm the latch"
        );
        let idle_step = block_after(&power, "pub(crate) fn idle(", "power.rs");
        assert!(
            idle_step.contains("crate::idle::note_park()"),
            "the kernel-mode sleep must arm the latch too"
        );

        let idle = code("kernel/src/idle.rs");
        let latch = block_after(&idle, "pub(crate) fn note_park(", "idle.rs");
        assert!(
            latch.contains("PARKED_LATCH.store(true"),
            "the park site must set the per-tick latch"
        );
        let tick = block_after(&idle, "pub(crate) fn on_pit_tick(", "idle.rs");
        assert!(
            tick.contains("PARKED_LATCH.swap(false") && tick.contains("PARKED_TICKS.fetch_add"),
            "the IRQ0 tick must consume the latch and count the parked tick"
        );
        assert!(
            idle.contains("mmpolicy::idle_window("),
            "the printed percentage is the parked-tick window, not a park count"
        );
        // The timer path owns the consumption: counting it anywhere else would
        // let a tick arrive between the park and its accounting.
        let pit = code("kernel/src/pit.rs");
        let on_tick = block_after(&pit, "pub fn tick(", "pit.rs");
        assert!(
            on_tick.contains("crate::idle::on_pit_tick()"),
            "pit::tick must count the parked tick inside the IRQ"
        );

        let events = code("kernel/src/userland/gfx_event.rs");
        assert!(
            events.contains("crate::idle::report_due_now()"),
            "the shell's wait loop is where the periodic line is sampled"
        );
    }

    /// D-54: the parked shell must still pump. IRQ0 is the only wakeup a
    /// `sti; hlt` park sees, so the bounded network slice runs from the timer
    /// path — before `pit::on_tick`'s PREEMPT_USER_ONLY filter, which skips
    /// the ring-0 frame the shell parks in.
    #[test]
    fn the_timer_path_pumps_services_without_blocking() {
        let idt = code("kernel/src/idt.rs");
        let timer_arm = block_after(&idt, "32 => {", "idt.rs");
        assert!(
            timer_arm.contains("crate::services::tick_timer()"),
            "the IRQ0 arm must run the bounded services slice"
        );
        let timer_at = index_of(timer_arm, "crate::services::tick_timer()", "idt.rs");
        let seam_at = index_of(timer_arm, "crate::pit::on_tick(frame)", "idt.rs");
        assert!(
            timer_at < seam_at,
            "the pump must run before the scheduler seam (the parked frame is ring 0)"
        );

        let services = code("kernel/src/services.rs");
        let irq_step = block_after(&services, "pub fn tick_timer(", "services.rs");
        assert!(
            irq_step.contains("network_step("),
            "the timer slice must do the bounded network step"
        );
        assert!(
            irq_step.contains("serve_ready"),
            "the timer slice pumps the non-blocking sshd step (wedge fix: serve_ready never blocks)"
        );
        assert!(
            irq_step.contains("due(&LAST_TIMER_TICK)"),
            "the timer slice needs its own per-tick gate"
        );
        // The marker is a string literal (blanked by the projection), so the
        // exact shipped bytes are pinned instead: one site, one line.
        let text = raw("kernel/src/services.rs");
        assert!(
            text.contains("serial_println!(\"TABSHELL_TIMER_PUMP_OK\")"),
            "the timer slice must prove it ran (the lane's marker)"
        );
        assert_eq!(
            text.matches("\"TABSHELL_TIMER_PUMP_OK\"").count(),
            1,
            "exactly one site prints the timer-pump marker"
        );
        let yield_step = block_after(&services, "pub fn tick()", "services.rs");
        assert!(
            yield_step.contains("due(&LAST_TICK)")
                && yield_step.contains("crate::sshd::serve_ready"),
            "the yield slice keeps the sshd session and its own gate"
        );
    }

    /// D-54: the fixed status bar is ONE row outside the scrolling region,
    /// drawn from the timer path (the parked shell's only wakeup), and its
    /// serial copy is the UART alone — never the scrolling console.
    #[test]
    fn the_fixed_bar_is_drawn_from_the_timer_path() {
        let vga = code("kernel/src/vga.rs");
        let scroll = block_after(&vga, "fn scroll(", "vga.rs");
        assert!(
            scroll.contains("self.rows.saturating_sub(self.reserved_rows)"),
            "the scroll region must exclude the reserved bar row"
        );
        let reserve = block_after(&vga, "pub fn reserve_last_row(", "vga.rs");
        assert!(
            reserve.contains("console.reserved_rows = 1"),
            "enabling the bar must reserve exactly the last row"
        );
        let row = block_after(&vga, "pub fn status_row(", "vga.rs");
        assert!(
            row.contains("console.rows - 1") && row.contains("BAR_ATTR"),
            "the bar is written at the last row with the bar attribute"
        );
        assert!(
            row.contains("read_volatile") && row.contains("continue"),
            "only changed bar cells are written (a full row is ~20k framebuffer stores per redraw)"
        );

        let services = code("kernel/src/services.rs");
        let timer = block_after(&services, "pub fn tick_timer(", "services.rs");
        assert!(
            timer.contains("crate::status_bar::tick(stack)"),
            "the bar's draw belongs to the timer path (the parked shell still reports)"
        );
        let arm = block_after(&services, "pub(crate) fn arm(", "services.rs");
        assert!(
            arm.contains("crate::status_bar::enable()")
                && arm.contains("crate::status_bar::note_sshd(sshd_up)"),
            "the combined mode arms the bar with the sshd state"
        );

        let bar = code("kernel/src/status_bar.rs");
        let tick = block_after(&bar, "pub fn tick(", "status_bar.rs");
        assert!(
            tick.contains("mmpolicy::status_bar_due("),
            "the bar is rate-limited by the host-tested policy"
        );
        let draw = block_after(&bar, "fn draw(", "status_bar.rs");
        assert!(
            draw.contains("crate::vga::status_row(text)"),
            "the draw paints the reserved row"
        );
        assert!(
            draw.contains("SerialPort::COM1") && !draw.contains("serial_println!"),
            "the serial copy must be UART-only: serial_println would mirror into the scrolling console"
        );

        // The shipped bar shape, pinned on the raw bytes (the projection
        // blanks the literal): the lane parser depends on the double spaces.
        let text = raw("mmpolicy/src/lib.rs");
        assert!(
            text.contains("\"idle: {idle_percent}%  net: tx={tx} rx={rx} err={err}  dhcp: \""),
            "the shipped bar shape changed; the lane's parser would time out"
        );
    }
}
