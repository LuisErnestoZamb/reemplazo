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
        assert!(
            init.contains("write_msr(IA32_PERF_CTL, low)"),
            "init sets the low P-state persistently (once at boot)"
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
            wait.contains("WAIT_SPINS") && wait.contains("spin_loop"),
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
}
