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
        let root = crate::repo_root();
        std::fs::read_to_string(root.join(relative))
            .or_else(|_| {
                let uroot = crate::lane_common::userland_root(&root)?;
                std::fs::read_to_string(uroot.join(relative)).map_err(|e| e.to_string())
            })
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

    /// The fan fix's mechanism: a pointer report must flush **only** the
    /// pointer. `present_cursor` degrades to a full present whenever anything
    /// else is pending (so no scene change is ever dropped), and the shell's
    /// mouse arm must no longer re-present the whole scene per record.
    #[test]
    fn a_pointer_report_presents_only_the_pointer() {
        let compositor = code("kernel/src/gfx/compositor.rs");
        let gate = block_after(&compositor, "fn only_the_cursor_moved(", "compositor.rs");
        for pending in ["!self.dirty", "!self.full_damage", "erase_matches_draw()"] {
            assert!(
                gate.contains(pending),
                "present_cursor must degrade to a full present unless {pending}"
            );
        }
        let present = block_after(&compositor, "pub fn present_cursor(", "compositor.rs");
        assert!(present.contains("if !self.only_the_cursor_moved()"));
        // The timer tick has no time for a full present, so it refuses.
        let now = block_after(&compositor, "pub fn present_cursor_now(", "compositor.rs");
        assert!(now.contains("self.damage.is_empty() && self.only_the_cursor_moved()"));
        assert!(!now.contains("self.present()"));
        let redraw = block_after(&compositor, "fn redraw_cursor(", "compositor.rs");
        assert!(
            redraw.contains("self.flush()"),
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
        let body = block_after(&compositor, "fn redraw_cursor(", "compositor.rs");
        let restore = index_of(body, "self.restore_cursor_backdrop()", "redraw_cursor");
        let capture = index_of(body, "self.capture_cursor_backdrop()", "redraw_cursor");
        let draw = index_of(body, "self.draw_cursor()", "redraw_cursor");
        assert!(
            restore < capture && capture < draw,
            "redraw_cursor must erase, then capture, then draw ({restore} < {capture} < {draw})"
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
        let work = block_after(&idt, "fn timer_work(", "idt.rs");
        assert!(
            work.contains("crate::services::tick_timer()"),
            "the IRQ0 arm must run the bounded services slice"
        );
        let timer_at = index_of(timer_arm, "crate::tick_stack::run(timer_work)", "idt.rs");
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
        let held = index_of(irq_step, "crate::netstack::in_use()", "services.rs");
        assert!(
            held < index_of(irq_step, "network_step(", "services.rs"),
            "the timer keeps off a stack that a system call is using"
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
            yield_step.contains("due(&LAST_TICK)") && yield_step.contains("network_step("),
            "the yield slice keeps its own gate"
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
            arm.contains("crate::status_bar::enable()"),
            "the combined mode arms the bar"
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
            bar.contains("crate::sshd::service_up()"),
            "the bar reports the live service, not what the boot intended"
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

    /// D-58: the two data streams (`netlog` :2224, the one-shot
    /// `screenshot` :2226) are reached from the **timer path** — IRQ0 →
    /// `services::tick_timer` → `network_step` → `Stack::poll` → both pumps.
    ///
    /// The parked shell's only wakeup is IRQ0 (D-54), so a stream that is
    /// only pumped by a boot-phase loop or an sshd session step dies the
    /// moment the machine sits at the prompt. This is the ownership the
    /// operator's hardware session needed; the chain is pinned so a future
    /// `Stack::poll` refactor cannot silently drop either pump.
    #[test]
    fn the_data_streams_are_reached_from_the_timer_path() {
        let idt = code("kernel/src/idt.rs");
        let timer_irq = block_after(&idt, "32 => {", "idt.rs");
        let work = block_after(&idt, "fn timer_work(", "idt.rs");
        assert!(
            timer_irq.contains("run(timer_work)") && work.contains("crate::services::tick_timer()"),
            "IRQ0 must run the bounded services slice"
        );

        let services = code("kernel/src/services.rs");
        let timer = block_after(&services, "pub fn tick_timer(", "services.rs");
        assert!(
            timer.contains("network_step("),
            "the timer slice must take the bounded network step"
        );
        let step = block_after(&services, "fn network_step(", "services.rs");
        assert!(
            step.contains("stack.poll()"),
            "the network step must poll the one stack"
        );

        let netstack = code("kernel/src/netstack.rs");
        let poll = block_after(&netstack, "pub fn poll(", "netstack.rs");
        assert!(
            poll.contains("crate::netlog::pump(self)"),
            "Stack::poll must pump the netlog stream (:2224)"
        );
        assert!(
            poll.contains("crate::screenshot::pump(self)"),
            "Stack::poll must pump the one-shot screenshot stream (:2226)"
        );
    }

    /// D-58: the exec only **records** the screenshot arm. In the combined
    /// mode the listener is put into `Listen` by the pump (the timer slice),
    /// so the accept and every row batch are the timer path's work; the exec
    /// runs inside an sshd session step and never accepts a connection.
    ///
    /// The listener still arms directly in a boot without the services pump (a
    /// key volume, `hwtest`): there the service's own socket calls poll the
    /// stack. Both call sites live in the screenshot module, which owns the
    /// whole lifecycle.
    #[test]
    fn the_screenshot_listener_is_armed_by_the_pump_in_combined_mode() {
        let shot = code("kernel/src/screenshot.rs");
        let arm = block_after(&shot, "pub fn arm(", "screenshot.rs");
        assert!(
            arm.contains("crate::services::timer_pump_armed()"),
            "the exec must ask whether the timer pump owns the stream"
        );
        assert!(
            arm.contains("LISTENED.store(false"),
            "the combined-mode arm must defer the listen to the pump"
        );
        assert!(
            arm.contains("screenshot_listen(PORT"),
            "a boot without the pump still arms the listener from the exec"
        );
        assert!(
            arm.contains("PHASE_ARMED"),
            "the arm must enter the armed phase"
        );

        let pump = block_after(&shot, "pub fn pump(", "screenshot.rs");
        assert!(
            pump.contains("screenshot_listen(PORT"),
            "the pump must arm the deferred listener on the timer slice"
        );
        assert!(
            pump.contains("PHASE_ARMED && !LISTENED.swap"),
            "the deferred listen must happen exactly once per arm"
        );
        let disarm = block_after(&shot, "fn disarm(", "screenshot.rs");
        assert!(
            disarm.contains("LISTENED.store(false"),
            "a disarm must clear the deferred-listen latch"
        );
    }

    /// D-58: the netlog stream's source is the **in-memory** serial ring
    /// (`netlog::push`, hooked from `SerialPort::write_str`), never the UART.
    /// The real MacBook has no COM1, so a tap that read the UART FIFO would
    /// stream nothing at all — this pins the ring as the source and keeps a
    /// future "simplification" from moving the tap back to the port.
    #[test]
    fn the_netlog_tap_is_the_in_memory_ring() {
        let serial = code("kernel/src/serial.rs");
        let write = block_after(&serial, "fn write_str(", "serial.rs");
        assert!(
            write.contains("crate::netlog::push(s.as_bytes())"),
            "every serial print must reach the ring (the panic path too)"
        );

        let log = code("kernel/src/netlog.rs");
        assert!(
            log.contains("static mut RING: Ring"),
            "the ring must stay an in-memory static"
        );
        let read = block_after(&log, "fn read_from(", "netlog.rs");
        assert!(
            read.contains("ring.written") && read.contains("&ring.buf["),
            "read_from must copy from the ring buffer, not a device"
        );
        let pump = block_after(&log, "pub fn pump(", "netlog.rs");
        assert!(
            pump.contains("read_from("),
            "the pump's data source must be the ring"
        );
        assert!(
            pump.contains("send_slice("),
            "the pump must write to the TCP socket"
        );
        assert!(
            !log.contains("SerialPort") && !log.contains("read_byte"),
            "the netlog must never read the UART: the target has none"
        );
    }

    /// Issue #1 (141bbe2): the netlog pump must enqueue the **whole** read
    /// chunk — `send_slice(&chunk[..copied])` — never a capped slice. The
    /// 1c6bfa4 MSS cap (`copied.min(MAX_TX_CHUNK)`) survived the suite because
    /// the pump pin above only greps `send_slice(`; a re-introduced cap would
    /// silently truncate every chunk again. The class line must also classify
    /// what the socket **accepted** (`sent`), never the read size: a partial
    /// or zero enqueue would otherwise print a class for bytes the wire never
    /// saw, so a zero enqueue skips the line entirely.
    #[test]
    fn the_netlog_pump_sends_the_whole_chunk() {
        let log = code("kernel/src/netlog.rs");
        assert!(
            !log.contains("MAX_TX_CHUNK"),
            "the removed MAX_TX_CHUNK cap must not come back"
        );
        let pump = block_after(&log, "pub fn pump(", "netlog.rs");
        assert!(
            pump.contains("send_slice(&chunk[..copied])"),
            "the data send must take the full read chunk"
        );
        assert!(
            !pump.contains(".min("),
            "no MSS/chunk cap may shorten the netlog send (issue #1)"
        );
        assert!(
            pump.contains("tx_class_index(sent)") && !pump.contains("tx_class_index(copied)"),
            "the tx class must classify the enqueued bytes (`sent`)"
        );
        assert!(
            pump.contains("if sent == 0"),
            "a zero enqueue must skip the chunk line (nothing went out)"
        );
    }

    /// D-58: a listener with **no** socket timeout (the netlog: a quiet
    /// established client must live) loses smoltcp's only timer-driven abort,
    /// so an abandoned handshake would pin its 4-tuple for the rest of the
    /// boot and every later SYN would match no socket. The pump must bound
    /// exactly that state, and the bound is the host-tested policy.
    #[test]
    fn the_netlog_half_open_handshake_is_bounded() {
        let log = code("kernel/src/netlog.rs");
        let pump = block_after(&log, "pub fn pump(", "netlog.rs");
        assert!(
            pump.contains("tcp::State::SynReceived"),
            "the pump must name the half-open state it bounds"
        );
        assert!(
            pump.contains("mmpolicy::HALF_OPEN_DEADLINE_MS")
                && pump.contains("mmpolicy::half_open_expired("),
            "the half-open bound must come from the host-tested policy"
        );
        assert!(
            pump.contains("netlog_syn_deadline") && pump.contains("rearm(stack, handle)"),
            "an expired half-open must release and re-arm the listener"
        );

        let netstack = code("kernel/src/netstack.rs");
        assert!(
            netstack.contains("pub netlog_syn_deadline: u64"),
            "the deadline is per-session state on the stack"
        );
        let listen = block_after(&netstack, "pub fn netlog_listen(", "netstack.rs");
        assert!(
            !listen.contains("set_timeout"),
            "the service must keep its no-idle-timeout contract (quiet clients live)"
        );
        assert!(
            listen.contains("netlog_syn_deadline = 0"),
            "arming the listener must clear a stale half-open deadline"
        );
    }

    /// D-58 NETLOG PIN: The rearm function must restore the socket to Listen
    /// state from any terminal state. The invariant: after calling rearm(),
    /// the netlog socket is listening on PORT for new connections.
    ///
    /// smoltcp 0.14 semantics: is_open() is false for Closed and TimeWait only;
    /// abort() = set_state(Closed); listen() from TimeWait succeeds.
    /// The original guard `is_open()` already handles CloseWait/FinWait (is_open=true),
    /// and TimeWait listens directly. This pins the documented contract.
    #[test]
    fn the_netlog_rearm_succeeds_from_terminal_states() {
        let log = code("kernel/src/netlog.rs");
        let rearm = block_after(&log, "fn rearm(", "netlog.rs");

        // The invariant: abort if open, then listen - succeeds from any state
        // Check for the is_open() guard which is correct per smoltcp semantics
        assert!(
            rearm.contains("sock.is_open()"),
            "rearm must check is_open() to handle all non-Closed states per smoltcp 0.14"
        );

        // Abort when open
        assert!(
            rearm.contains("sock.abort()"),
            "rearm must abort sockets where is_open() is true"
        );

        // Always call listen after (or without) abort
        assert!(
            rearm.contains("sock.listen(PORT)"),
            "rearm must call listen to transition to Listen state"
        );
    }

    /// D-58 VGA PIN: sync_vga must keep the RAM text path for Unparsable
    /// framebuffer tags. The invariant: Unparsable/Unknown/Indexed framebuffer
    /// kinds initialize a RAM text buffer (0xb8000 or TEXT_RAM) and proceed to
    /// VGA_OK verification, preventing a black screen.
    ///
    /// This pins the contract: the boot banner must be readable in the text
    /// buffer regardless of whether the pixel mirror succeeds.
    #[test]
    fn the_vga_sync_keeps_text_console_for_unparsable_framebuffer() {
        let main = code("kernel/src/main.rs");
        let sync_vga = block_after(&main, "fn sync_vga(", "sync_vga");

        // Unparsable must NOT disable VGA - must keep RAM text path
        assert!(
            !sync_vga.contains("Unparsable => {\n                vga::disable()"),
            "Unparsable must not disable VGA; it must keep the RAM text path"
        );

        // All non-Text framebuffer kinds should initialize RAM console
        assert!(
            sync_vga.contains(
                "FramebufferKind::Unparsable | FramebufferKind::Unknown | FramebufferKind::Indexed"
            ),
            "Unparsable, Unknown, and Indexed should all use the RAM text path"
        );

        // The RAM path must initialize RAM console
        assert!(
            sync_vga.contains("vga::init_ram()"),
            "the RAM text path must initialize RAM console"
        );

        // The RAM path must attempt pixel mirroring (which may fail, but RAM stays)
        assert!(
            sync_vga.contains("fb::init(info, &desc)"),
            "the RAM text path must attempt pixel mirroring"
        );
    }

    /// Defect B (MacBook2,1 black panel) — the operator-visibility half. The
    /// dispatch must never reach `vga::disable()` at all (every non-Text kind
    /// falls back to the RAM text path), both graphics fallbacks must restate
    /// the early banner (written to 0xb8000 before the tag was read — dead
    /// memory under VBE), and the bring-up mode must enable the pixel mirror
    /// so the boot log is painted to the panel. A keyboard-less machine whose
    /// panel is black is unusable for an operator standing in front of it.
    #[test]
    fn the_display_paths_always_leave_visible_evidence() {
        let main = code("kernel/src/main.rs");
        let sync_vga = block_after(&main, "fn sync_vga(", "sync_vga");
        assert!(
            !sync_vga.contains("vga::disable()"),
            "sync_vga must never disable the console: an unparsable tag falls back to the RAM text path"
        );
        // The banner restate is a string literal: the projection blanks
        // literals, so this reads the shipped bytes. Both graphics fallbacks
        // (the Unparsable family and DirectRgb) must restate it.
        let raw_main = raw("kernel/src/main.rs");
        let span = raw_main
            .split_once("fn sync_vga(")
            .and_then(|(_, rest)| rest.split_once("fn report_boot_info("))
            .map(|(body, _)| body)
            .expect("main.rs: sync_vga span");
        assert!(
            span.matches("reemplazo kernel: long mode").count() >= 2,
            "both graphics fallbacks (Unparsable-family and DirectRgb) must restate the early banner"
        );

        let hw = code("kernel/src/hwtest.rs");
        let run_body = block_after(&hw, "pub fn run(", "hwtest.rs");
        assert!(
            run_body.contains("fb::enable_mirror()") && run_body.contains("vga::idle_flush()"),
            "bring-up mode must enable the pixel mirror and flush it before its first line: the panel is the only local output"
        );
        let no_nic_body = block_after(&hw, "pub fn no_nic(", "hwtest.rs");
        assert!(
            no_nic_body.contains("fb::enable_mirror()"),
            "the no-NIC path must also paint (its reboot countdown goes to the panel)"
        );
    }
    /// D-30 / db30b27 delta-review pin: the kernel IPC handle must encode the
    /// PID generation (not slot-only) and both decode and owner checks must use
    /// it. This covers the kernel side (encode in handle(), extract in decode(),
    /// owner-generation comparisons in send/open_current/release_pid). The
    /// userlib encode mirror is pinned separately by befb990 (xtask/src/abi.rs).
    ///
    /// Kills the mutation: revert kernel/src/userland/ipc.rs handle() to
    /// `IPC_TAG | u64::from(slot_decoded)` (drop the generation shift) — the
    /// host suite otherwise stays green because kernel cfg(test) never runs and
    /// the abi pin covers only the userlib mirror.
    #[test]
    fn the_kernel_ipc_handle_carries_generation() {
        let ipc = code("kernel/src/userland/ipc.rs");
        let handle = block_after(&ipc, "pub fn handle(pid: u32) -> u64 {", "ipc.rs");
        assert!(
            handle.contains("u64::from(generation) << 32"),
            "handle() must encode the generation in the high 32 bits (slot-only mutation survivor)"
        );

        let decode = block_after(
            &ipc,
            "fn decode(handle: u64) -> Option<(usize, u32)> {",
            "ipc.rs",
        );
        assert!(
            decode.contains("let generation = (handle >> 32) as u32;"),
            "decode() must extract the generation from the high 32 bits"
        );

        let send = block_after(
            &ipc,
            "fn sys_send(target: u64, buf: u64, len: u64) -> i64 {",
            "ipc.rs",
        );
        assert!(
            send.contains("owner_generation.load(Ordering::Relaxed) != generation"),
            "sys_send must reject a stale handle whose generation does not own the open inbox"
        );
        assert!(
            send.contains("encode_pid(slot as u32, generation)")
                && send.contains("process_is_live(pid)"),
            "sys_send must only open a closed inbox for a live PID with this generation"
        );

        let release = block_after(&ipc, "pub fn release_pid(pid: u32) {", "ipc.rs");
        assert!(
            release.contains("owner == generation"),
            "release_pid must only clear an inbox owned by the terminating generation"
        );
    }
}
