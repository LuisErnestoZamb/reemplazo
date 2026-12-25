//! The fan fix's source projections: the idle P-state governor and the
//! thermal telemetry.
//!
//! The host cannot execute MSR or SMC I/O (D-11), and QEMU has neither the
//! Core2's SpeedStep nor an Apple SMC, so the lanes can only prove the bar's
//! shape with fail-soft values. These pins guard the wiring the lanes cannot
//! see: the park path never touches the MSR (the governor owns the P-state),
//! the governor sets the low FID persistently at boot and raises/lowers by the
//! host-tested decay policy, the #GP probe is resumed (and only for
//! rdmsr/wrmsr), the fault paths force the max multiplier back, and every SMC
//! wait is bounded.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// The raw (unprojected) source: string literals survive the projection
    /// only here, for pins on the exact emitted text.
    fn raw(relative: &str) -> String {
        std::fs::read_to_string(crate::repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

    /// The park path must NOT touch the MSR: the old per-wake park/restore pair
    /// restored to max on every PIT/USB wake (100+/s) so the effective
    /// frequency was ~max always. The governor manages the P-state; the idle
    /// sites only arm the meter and hlt.
    #[test]
    fn the_park_path_does_not_touch_the_msr() {
        let power = code("kernel/src/power.rs");
        let idle = block_after(&power, "pub(crate) fn idle(", "power.rs");
        let note = index_of(idle, "crate::idle::note_park()", "idle");
        let hlt = index_of(idle, "core::arch::asm!", "idle");
        assert!(
            note < hlt,
            "idle must arm the meter before hlt ({note} < {hlt})"
        );
        assert!(
            !idle.contains("crate::pstate::park()") && !idle.contains("crate::pstate::restore()"),
            "idle must not park/restore the P-state on every wake"
        );

        let syscall = block_after(&power, "pub(crate) unsafe fn idle_syscall(", "power.rs");
        let note = index_of(syscall, "crate::idle::note_park()", "idle_syscall");
        let hlt = index_of(syscall, "core::arch::asm!", "idle_syscall");
        assert!(
            note < hlt,
            "idle_syscall must arm the meter before hlt ({note} < {hlt})"
        );
        assert!(
            !syscall.contains("crate::pstate::park()")
                && !syscall.contains("crate::pstate::restore()"),
            "idle_syscall must not park/restore the P-state on every wake"
        );
    }

    /// The governor sets the low FID persistently at boot (not per-wake) and
    /// drives raise/lower from the host-tested decay policy over the boot
    /// value. No hardcoded maximum anywhere in the module.
    #[test]
    fn the_governor_clamps_persistently_and_decays_by_policy() {
        let pstate = code("kernel/src/pstate.rs");
        let init = block_after(&pstate, "pub(crate) fn init(", "pstate.rs");
        assert!(
            init.contains("BOOT_PERF_CTL.store(perf_ctl"),
            "init must record IA32_PERF_CTL exactly as read"
        );
        assert!(
            init.contains("mmpolicy::perf_ctl_low") && init.contains("LOW_FID"),
            "init computes the low P-state from the boot value (conservative clamp)"
        );
        // The 2026-12-17 diagnostic pass: the control write is a diagnostic
        // with honest limits — its target IS the boot state STATUS already
        // reports, so a latched control write proves only that the latch
        // detection saw the boot pair (the write path is not distinguished)
        // and must never be read as sweep authorization; only a genuine #GP
        // cancels the sweep, and a timeout continues with the sweep. The
        // fid-6 VID sweep runs through the host-tested seam, one bounded
        // transition per candidate. (The projection blanks literal contents,
        // so the reason strings are pinned on the raw source.)
        let control = index_of(init, "let control = mmpolicy::pstate_transition(", "init");
        let sweep = index_of(init, "mmpolicy::pstate_vid_sweep(", "init");
        assert!(
            control < sweep,
            "the control write (diagnostic only, never sweep authorization) precedes the sweep"
        );
        assert!(
            init.contains("mmpolicy::pstate_vid_sweep(") && init.contains("SWEEP_VIDS"),
            "the fid-6 VID sweep runs through the host-tested seam, one bounded transition per candidate"
        );
        let text = raw("kernel/src/pstate.rs");
        assert!(
            text.contains("this is not sweep authorization"),
            "a latched control write is reported for what it proves (the latch detection saw the boot pair), never as machinery validation"
        );
        assert!(
            text.contains("the MSR machinery is broken, vid sweep cancelled"),
            "only a genuine #GP on the control write cancels the sweep, and it says so loudly"
        );
        assert!(
            text.contains("cause undetermined; the sweep below still runs"),
            "a control-write timeout is logged as undetermined evidence and the sweep still runs"
        );
        // Cancellation lives ONLY in the #GP arms: the Timeout arm must log
        // and fall through, never return.
        let timeout_arm = block_after(
            init,
            "mmpolicy::PstateTransition::Timeout { status, ctl, .. } => match ctl {",
            "pstate.rs",
        );
        assert!(
            !timeout_arm.contains("return;"),
            "a control-write timeout does not cancel the sweep (cancellation is only for a genuine #GP)"
        );
        let text = raw("kernel/src/pstate.rs");
        assert!(
            !text.contains("readback machinery OK"),
            "the old 'readback machinery OK' overclaim must never return"
        );
        let probe = index_of(init, "read_msr(IA32_PERF_CTL)", "init");
        let enable = index_of(init, "ENABLED.store(true", "init");
        assert!(probe < enable, "the probe precedes the enable");
        assert!(
            init.contains("EIST_ENABLE"),
            "firmware-disabled EIST is refused"
        );

        let tick = block_after(&pstate, "pub(crate) fn on_tick(", "pstate.rs");
        assert!(
            tick.contains("mmpolicy::governor_decay") && tick.contains("mmpolicy::GovernorAction"),
            "the governor decision is the host-tested mmpolicy"
        );
        assert!(
            tick.contains("raise()") && tick.contains("lower()"),
            "the governor applies the decided raise/lower"
        );

        let raise = block_after(&pstate, "fn raise(", "pstate.rs");
        assert!(
            raise.contains("BOOT_PERF_CTL.load"),
            "raise writes the boot (max) value, never an assumed maximum"
        );
        let lower = block_after(&pstate, "fn lower(", "pstate.rs");
        assert!(
            lower.contains("LOW_PERF_CTL.load"),
            "lower writes the persistent low value"
        );

        // The honest busy/idle signal is wired at the PIT tick.
        let idle = code("kernel/src/idle.rs");
        let on_tick = block_after(&idle, "pub(crate) fn on_pit_tick(", "idle.rs");
        assert!(
            on_tick.contains("crate::pstate::on_tick(!parked)"),
            "the PIT tick drives the governor with the parked/busy signal"
        );
    }

    /// The #GP probe is resumed by skipping exactly the 2-byte rdmsr/wrmsr;
    /// any other ring-0 #GP stays fatal.
    #[test]
    fn the_msr_probe_fault_is_resumed_not_fatal() {
        let idt = code("kernel/src/idt.rs");
        let dispatch = block_after(&idt, "fn interrupt_dispatch(", "idt.rs");
        let probe = index_of(dispatch, "crate::pstate::on_probe_fault(frame)", "dispatch");
        let fatal = index_of(dispatch, "crate::halt()", "dispatch");
        assert!(
            probe < fatal,
            "the guarded-window fixup is checked before the fatal dump"
        );

        let pstate = code("kernel/src/pstate.rs");
        let fixup = block_after(&pstate, "pub(crate) fn on_probe_fault(", "pstate.rs");
        assert!(
            fixup.contains("PROBING"),
            "only a guarded access is resumed"
        );
        assert!(
            fixup.contains("0x0F, 0x32") && fixup.contains("0x0F, 0x30"),
            "only rdmsr/wrmsr may be skipped"
        );
        assert!(
            fixup.contains("frame.rip += 2"),
            "the 2-byte instruction is skipped"
        );
    }

    /// A panic or a halt forces the max P-state before parking.
    #[test]
    fn the_fault_paths_restore_the_boot_pstate() {
        let main = code("kernel/src/main.rs");
        let halt = block_after(&main, "pub(crate) fn halt(", "main.rs");
        assert!(
            halt.contains("crate::pstate::restore()"),
            "halt must restore before parking forever"
        );
        let panic = block_after(&main, "fn panic(", "main.rs");
        assert!(
            panic.contains("crate::pstate::restore()"),
            "the panic dump must not run at a low multiplier"
        );
    }

    /// The thermal sources are the DTS MSR fields and the applesmc fan key,
    /// and every SMC wait is bounded with one failure latching the SMC off.
    #[test]
    fn the_thermal_telemetry_is_bounded_and_honest() {
        let thermal = code("kernel/src/thermal.rs");
        assert!(
            thermal.contains("IA32_THERM_STATUS") && thermal.contains("DTS_VALID"),
            "the DTS readout checks its valid bit"
        );
        assert!(
            thermal.contains("IA32_TEMPERATURE_TARGET"),
            "the absolute temperature needs the TCC target"
        );
        assert!(
            thermal.contains("0x300") && thermal.contains("0x304"),
            "the SMC data/command ports are 0x300/0x304"
        );
        assert!(
            raw("kernel/src/thermal.rs").contains("b\"F0Ac\""),
            "the fan key is F0Ac"
        );

        let wait = block_after(&thermal, "fn wait_status(", "thermal.rs");
        assert!(
            wait.contains("Wait::up_to(WAIT_US)") && wait.contains("wait.again()"),
            "every SMC status wait is bounded (F1.5)"
        );

        let init = block_after(&thermal, "pub(crate) fn init(", "thermal.rs");
        assert!(
            init.contains("SMC_PRESENT.store(true"),
            "the SMC is enabled by its one successful probe"
        );
        let fan = block_after(&thermal, "fn fan_rpm(", "thermal.rs");
        assert!(
            fan.contains("SMC_PRESENT.store(false"),
            "one failed read latches the SMC off, never a retry loop"
        );

        // The bar is where the telemetry becomes visible.
        let bar = code("kernel/src/status_bar.rs");
        let draw = block_after(&bar, "fn draw(", "status_bar.rs");
        assert!(
            draw.contains("crate::thermal::sample()"),
            "the bar draws the thermal sample"
        );
    }

    /// Issue #31: boot hands a stale manual fan back first, then reports the
    /// SMC's own state, and never writes a fan target.
    #[test]
    fn the_boot_clears_stale_manual_and_never_writes_a_fan_target() {
        let thermal = code("kernel/src/thermal.rs");
        let init = block_after(&thermal, "pub(crate) fn init(", "thermal.rs");
        let probed = index_of(init, "SMC_PRESENT.store(true", "init");
        let hygiene = index_of(init, "clear_stale_manual()", "init");
        let report = index_of(init, "report_smc()", "init");
        assert!(
            probed < hygiene && hygiene < report,
            "the safety write runs before the optional keys are swept"
        );
        let report = block_after(&thermal, "fn report_smc(", "thermal.rs");
        assert!(
            report.contains("mmpolicy::MACBOOK2_TEMP_KEYS")
                && report.contains("RawKey::FANS_MANUAL"),
            "the boot line carries the SMC temperatures and the raw mode word"
        );
        assert!(!report.contains("write_key("), "the report is read-only");

        let hygiene = block_after(&thermal, "fn clear_stale_manual(", "thermal.rs");
        let clear_bit = "if !mmpolicy::fan_manual_enabled(before, 0) {";
        assert!(
            block_after(hygiene, clear_bit, "thermal.rs").contains("return;"),
            "an automatic fan is left alone"
        );
        assert!(
            index_of(hygiene, clear_bit, "hygiene")
                < index_of(hygiene, "clear_manual_verified()", "hygiene"),
            "the mode is checked before the write"
        );
        assert!(
            hygiene.contains("Err(reason) => latch_off(reason)"),
            "an unverified clear latches off"
        );
        for block in [init, hygiene] {
            assert!(
                !block.contains("FAN0_TARGET_KEY") && !block.contains("set_fan_target_rpm("),
                "no fan target is written at boot"
            );
        }
        let probe = block_after(&thermal, "fn probe_temp_key(", "thermal.rs");
        assert!(
            probe.contains("mmpolicy::smc_sp78_celsius(raw)") && !probe.contains("SMC_PRESENT"),
            "temperatures use the host-tested decode and never latch the SMC"
        );
    }

    /// Issue #31: the host-tested permission decides before the first write,
    /// and every return to automatic mode is read back. Each check looks
    /// inside the exact branch, so an inverted condition or a deleted refusal
    /// fails here.
    #[test]
    fn the_fan_is_never_lowered_blind_and_auto_is_verified() {
        let thermal = code("kernel/src/thermal.rs");
        let set = block_after(&thermal, "pub fn set_fan_target_rpm(", "thermal.rs");
        let guard = index_of(set, "if !mmpolicy::fan_target_permitted(", "set");
        let write = index_of(set, "write_key(", "set");
        assert!(guard < write, "the guard precedes every write");
        let refusal = block_after(set, "if !mmpolicy::fan_target_permitted(", "thermal.rs");
        assert!(
            refusal.contains("return false;") && !refusal.contains("latch_off("),
            "a blind target is refused without latching"
        );
        assert!(
            set.contains(
                "let temperature = celsius().or_else(|| probe_temp_key(mmpolicy::SMC_CPU_TEMP_KEY));"
            ) && set[guard..write].contains("temperature.is_some(),"),
            "the permission sees the DTS, then TC0D"
        );
        assert!(
            set[guard..write]
                .contains("mmpolicy::fan_manual_enabled(u16::from_be_bytes(bits), 0),"),
            "the permission sees the real mode, never an assumed one"
        );
        let armed = index_of(set, "FAN_MANUAL.store(true", "set");
        assert!(
            armed < write,
            "manual ownership is recorded before the write"
        );
        assert_eq!(
            set.matches("restore_auto();").count(),
            set.matches("latch_off(").count(),
            "every latching failure first tries to restore automatic mode"
        );

        let clear = block_after(&thermal, "fn clear_manual_verified(", "thermal.rs");
        let write = index_of(clear, "write_key(", "clear");
        let after = &clear[write..];
        let readback = index_of(
            after,
            "let after = probe_raw_key(mmpolicy::RawKey::FANS_MANUAL);",
            "clear",
        );
        let verify = "if !mmpolicy::fan_auto_verified(after) {";
        assert!(
            readback < index_of(after, verify, "clear"),
            "the mode word is read back after the write"
        );
        assert!(
            block_after(after, verify, "thermal.rs").contains("return Err("),
            "an unproven automatic mode is an error"
        );
        for owner in [
            "pub fn fan_set_auto(",
            "fn restore_auto(",
            "fn clear_stale_manual(",
        ] {
            assert!(
                block_after(&thermal, owner, "thermal.rs").contains("clear_manual_verified()"),
                "{owner} uses the verified clear"
            );
        }
        let auto = block_after(&thermal, "pub fn fan_set_auto(", "thermal.rs");
        let failed = block_after(
            auto,
            "if let Err(reason) = clear_manual_verified() {",
            "thermal.rs",
        );
        assert!(
            failed.contains("latch_off(reason);") && failed.contains("return false;"),
            "a failed clear latches off"
        );

        let tach = block_after(&thermal, "fn fan_rpm(", "thermal.rs");
        assert!(
            block_after(tach, "if FAN_MANUAL.swap(false", "thermal.rs").contains("restore_auto();"),
            "a tachometer latch never strands a manual fan"
        );
    }

    /// The shipped bar appends the thermal fields to the pinned prefix, with
    /// placeholders when a source is absent (the writer truncates, never
    /// wraps).
    #[test]
    fn the_bar_carries_temp_and_fan_after_the_pinned_prefix() {
        let text = raw("mmpolicy/src/lib.rs");
        assert!(
            text.contains("\"idle: {idle_percent}%  net: tx={tx} rx={rx} err={err}  dhcp: \""),
            "the pinned prefix changed"
        );
        for literal in [
            "\"  sshd: {}\"",
            "\"  temp: {temp}C\"",
            "\"  temp: --\"",
            "\" fan: {rpm}rpm\"",
            "\" fan: --\"",
        ] {
            assert!(
                text.contains(literal),
                "the bar is missing the thermal field {literal}"
            );
        }
    }

    /// Issue #26: the detection must recognize Merom by the host-tested
    /// vendor triple (EDX/ECX in their architectural order) and refuse any
    /// other CPU with an *honest* line — the old "not an Intel CPU" text is
    /// gone, and it is gone as an emitted literal, not just from a comment.
    #[test]
    fn the_detection_recognizes_merom_and_stops_lying() {
        let cpu = code("kernel/src/cpu.rs");
        assert!(
            cpu.contains("mmpolicy::genuine_intel(vendor_ebx, vendor_edx, vendor_ecx)"),
            "the vendor triple comes from the host-tested policy in EBX/EDX/ECX order"
        );

        let pstate = code("kernel/src/pstate.rs");
        let init = block_after(&pstate, "pub(crate) fn init(", "pstate.rs");
        // The refusal branch checks support, not "is it Intel" alone.
        let intel = index_of(init, "cpu.intel", "init");
        let supported = index_of(init, "mmpolicy::eist_supported", "init");
        assert!(
            intel < supported,
            "the vendor check precedes the family/model admission"
        );
        assert!(
            init.contains("mmpolicy::fid_is_sane"),
            "a zeroed IA32_PERF_CTL read disables EIST instead of requesting ratio 0"
        );

        let text = raw("kernel/src/pstate.rs");
        assert!(
            !text.contains("pstate: not an Intel CPU"),
            "the false 'not an Intel CPU' line must never be emitted again"
        );
        assert!(
            text.contains("\"pstate: EIST off (unsupported CPU family {} model {})\""),
            "an unsupported CPU gets the honest unsupported message"
        );
    }

    /// Issue #26: the status line reports the live ratio from IA32_PERF_STATUS
    /// and the maximum from IA32_PLATFORM_INFO (or an attributed fallback), and
    /// the shell builtin reaches it.
    #[test]
    fn the_status_reports_cur_and_max_from_the_pstate_msrs() {
        let pstate = code("kernel/src/pstate.rs");
        assert!(
            pstate.contains("IA32_PERF_STATUS") && pstate.contains("IA32_PLATFORM_INFO"),
            "the status reads the current (0x198) and maximum (0xCE) ratios"
        );
        let text = raw("kernel/src/pstate.rs");
        assert!(
            text.contains("pstate: EIST on, cur={}MHz max={max_mhz}MHz (family {} model {})"),
            "the boot line names the live and maximum clocks with the family/model"
        );
        assert!(
            text.contains("has no usable max ratio - using the boot ratio"),
            "a garbage 0xCE read says which fallback it used"
        );
        let status = block_after(&pstate, "pub(crate) fn status(", "pstate.rs");
        assert!(
            status.contains("perf_status_fid") && status.contains("mmpolicy::fid_is_sane"),
            "the live ratio is validated before it is reported"
        );

        let shell = code("kernel/src/shell.rs");
        assert!(
            shell.contains("pstate_command(rest)"),
            "the shell exposes the pstate builtin"
        );
        let text = raw("kernel/src/shell.rs");
        assert!(
            text.contains("pstate                      EIST P-state status"),
            "help lists the pstate builtin"
        );
    }

    /// Issue #26, the fan protocol applied to the MSR: clamp -> write ->
    /// bounded readback -> on any disagreement restore the boot value and
    /// latch the governor off. A transition the CPU does not acknowledge is
    /// never trusted. The decision logic (write, readback, restore) is the
    /// host-tested `mmpolicy::pstate_transition`; the kernel wires its
    /// guarded accessors, the boot value and the bounded budget into it.
    #[test]
    fn the_pstate_transitions_are_readback_verified_and_fail_safe() {
        let pstate = code("kernel/src/pstate.rs");
        let transition = block_after(&pstate, "fn transition(", "pstate.rs");
        assert!(
            transition.contains("mmpolicy::pstate_transition(") && transition.contains("KernelMsr"),
            "the transition decision is the host-tested seam over the guarded accessors"
        );
        assert!(
            transition.contains("BOOT_PERF_CTL.load"),
            "the kernel hands the firmware's boot value to the seam (the restore input)"
        );
        assert!(
            transition.contains("READBACK_TICKS") && transition.contains("READBACK_POLLS"),
            "the readback is bounded twice (tick budget + poll cap)"
        );
        let write = index_of(transition, "ctl_msr: IA32_PERF_CTL", "transition");
        let verify = index_of(transition, "status_msr: IA32_PERF_STATUS", "transition");
        assert!(
            write < verify,
            "the readback register is named after the target"
        );

        // The seam itself: write, bounded readback, restore on any failure.
        let policy = code("mmpolicy/src/lib.rs");
        let step = block_after(&policy, "pub fn pstate_transition", "lib.rs");
        let write = index_of(step, "msr.write(io.ctl_msr, target)", "pstate_transition");
        let verify = index_of(step, "msr.read(io.status_msr)", "pstate_transition");
        assert!(write < verify, "the readback follows the write");
        assert!(
            step.contains("io.poll_cap") && step.contains("io.budget_ticks"),
            "the readback checks both bounds"
        );
        assert!(
            step.contains("spin_loop"),
            "the readback loop yields between polls (a P-state change is not instantaneous)"
        );
        assert!(
            step.matches("pstate_restore(msr, &io, boot_ctl, ticks)")
                .count()
                == 3,
            "every failure arm (write fault, readback #GP, timeout) retreats through the verified restore, which gets the tick source"
        );
        // The verified fail-safe restore lives in its own helper: "restored"
        // means written back AND read back — the boot pair must echo through
        // BOTH registers, and an insane boot FID is never written at all
        // (the old "verifying the retreat would be circular" claim is gone).
        let restore = block_after(&policy, "fn pstate_restore", "lib.rs");
        assert!(
            restore.contains("fid_is_sane(perf_ctl_fid(boot_ctl))")
                && restore.contains("msr.write(io.ctl_msr, boot_ctl)"),
            "the seam restores the boot P-state, and never a non-sane boot FID"
        );
        let restore_write = index_of(restore, "msr.write(io.ctl_msr, boot_ctl)", "pstate_restore");
        let ctl_echo = index_of(restore, "msr.read(io.ctl_msr)", "pstate_restore");
        let status_pair = index_of(restore, "msr.read(io.status_msr)", "pstate_restore");
        assert!(
            restore_write < ctl_echo && ctl_echo < status_pair,
            "the restore is verified: CTL echo first, then the STATUS FID+VID pair"
        );
        assert!(
            restore.contains("let boot_fid = perf_ctl_fid(boot_ctl)")
                && restore.contains("let boot_vid = perf_ctl_vid(boot_ctl)")
                && restore.contains("perf_status_fid(status) == boot_fid")
                && restore.contains("perf_status_vid(status) == boot_vid"),
            "the restore readback compares the COMPLETE FID+VID pair, not the FID alone"
        );
        // HIGH-2 (cross-review round 2 on 3971d0d): PERF_STATUS "is updated
        // dynamically" (SDM Vol.3B §16.1.1), so the retreat is asynchronous —
        // the restore must POLL STATUS to convergence under the same two
        // independent bounds a forward transition gets (tick deadline + poll
        // cap), never sample once.
        assert!(
            restore.contains("loop {") && restore.contains("spin_loop"),
            "the restore's STATUS readback is a bounded poll loop, not a single sample"
        );
        assert!(
            restore.contains("let deadline = ticks().saturating_add(io.budget_ticks);")
                && restore.contains("polls >= io.poll_cap || ticks() >= deadline"),
            "the restore's poll carries both independent bounds (tick deadline + poll cap)"
        );
        // LOW-1 (cross-review round 2 on 3971d0d): the CTL echo is secondary
        // evidence compared on the MODELED fields (low 16 bits + bit 32) —
        // the target-state value is 16 bits wide, and a CPU that sanitizes
        // its reserved bits (or leaves stale garbage there) must not turn a
        // correct retreat into a false negative. Full 64-bit equality is
        // gone, and STATUS stays the decisive check.
        assert!(
            !restore.contains("ctl != boot_ctl"),
            "the CTL echo never compares full 64-bit equality again (reserved bits are not part of the contract)"
        );
        assert!(
            restore.contains("ctl & PERF_CTL_MODELED_BITS != boot_ctl & PERF_CTL_MODELED_BITS"),
            "the CTL echo compares the modeled fields: garbage in reserved bits but the correct low 16 (+ bit 32) does NOT fail verification"
        );

        // Every failure arm latches off: there is no "wrote it, probably
        // fine" exit, only the verified readback returns true.
        assert!(
            transition.contains("mmpolicy::PstateTransition::Applied => true"),
            "only a verified readback is a success"
        );
        assert_eq!(
            transition.matches("fail_safe(").count(),
            3,
            "each failure arm (write fault, readback #GP, timeout) latches off"
        );
        let text = raw("kernel/src/pstate.rs");
        assert!(
            text.contains(
                "pstate: readback timeout: PERF_STATUS={status:#x} PERF_CTL={ctl:#x} requested fid={fid} vid={vid:#x}"
            ),
            "a readback timeout dumps the raw PERF_STATUS/PERF_CTL evidence and the requested (FID, VID) pair"
        );
        assert!(
            text.contains("PERF_CTL=#GP"),
            "an evidence read that itself faulted is reported, not smoothed over"
        );

        let latch = block_after(&pstate, "fn fail_safe(", "pstate.rs");
        assert!(
            latch.contains("ENABLED.store(false"),
            "the latch disables the governor for the rest of the boot"
        );
        assert!(
            raw("kernel/src/pstate.rs").contains("boot P-state restore FAILED"),
            "a failed restore is reported, never hidden"
        );

        for owner in ["fn raise(", "fn lower("] {
            let block = block_after(&pstate, owner, "pstate.rs");
            assert!(
                block.contains("transition("),
                "{owner} goes through the verified transition, not a bare write"
            );
        }
    }

    /// The post-enable EIST gate is fail-closed on the kernel side: a
    /// `IA32_MISC_ENABLE` readback that lost bit 16 latches EIST off, logs,
    /// and RETURNS — execution never continues past a gate that did not
    /// close (the host-testable gate predicate itself is pinned in
    /// `mmpolicy`; the kernel branch is what the lanes can never execute).
    #[test]
    fn the_lost_eist_bit_latches_off_and_stops() {
        let pstate = code("kernel/src/pstate.rs");
        let enable = block_after(&pstate, "if misc & EIST_ENABLE == 0 {", "pstate.rs");
        assert!(
            enable.contains("mmpolicy::eist_gate_closed(now)"),
            "the post-enable readback is checked through the host-tested gate predicate"
        );
        assert!(
            enable.contains("EIST_ON.store(false")
                && enable.contains("disable(")
                && enable.contains("return;"),
            "a readback that lost bit 16 latches EIST off, logs, and returns — never log-and-continue"
        );
        // The gate is evaluated before EIST is ever declared on.
        let gate = index_of(&pstate, "mmpolicy::eist_gate_closed(now)", "pstate.rs");
        let on = index_of(&pstate, "EIST_ON.store(true", "pstate.rs");
        assert!(gate < on, "the EIST gate precedes any EIST-on claim");
        assert!(
            raw("kernel/src/pstate.rs").contains(
                "the post-enable IA32_MISC_ENABLE readback lost bit 16 - the CPU kept EIST disabled",
            ),
            "the lost-bit failure is named exactly, never smoothed over"
        );
    }

    /// The sweep's accepted pair is never adopted on the sweep's word alone:
    /// the boot restore must first verify, then the pair is RE-APPLIED
    /// through one bounded transition and adopted only if it latches again
    /// with the full FID+VID readback. Both refusal paths keep the governor
    /// off (no lane can execute the sweep, so these pins are the
    /// machine-checkable statement of that wiring).
    #[test]
    fn the_sweep_pair_is_reapplied_and_verified_before_adoption() {
        let pstate = code("kernel/src/pstate.rs");
        let init = block_after(&pstate, "pub(crate) fn init(", "pstate.rs");
        let unknown = index_of(init, "if !report.restored {", "init");
        let reapply = index_of(init, "transition(verified", "init");
        let adopted = index_of(init, "LOW_PERF_CTL.store(verified", "init");
        let enabled = index_of(init, "ENABLED.store(true", "init");
        assert!(
            unknown < adopted && reapply < adopted && adopted < enabled,
            "refusals first (unknown state, then the reapply), adoption last, engagement only after adoption"
        );
        // A failed reapply returns before any adoption can run.
        let refuse = block_after(init, "if !transition(verified", "pstate.rs");
        assert!(
            refuse.contains("return;"),
            "a reapply that does not latch returns with the governor off, never adopts"
        );
        let text = raw("kernel/src/pstate.rs");
        assert!(
            text.contains("no reapply from an unknown state"),
            "an unverifiable boot restore refuses adoption outright"
        );
        assert!(
            text.contains("did not latch again on the reapply"),
            "a failed reapply is reported as the sweep verdict"
        );
    }
}
