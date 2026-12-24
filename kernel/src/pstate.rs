//! Mini-governor for CPU P-state: park the multiplier at the lowest bus
//! ratio during real idle and raise it only when real work demands it.
//!
//! # Why
//!
//! The measured D-53/D-54 finding is that our OS runs hot while idle: the CPU
//! stayed at its maximum multiplier (2.16 GHz on the T7400) even when parked,
//! and the MacBook's fan answered at full speed. Debian on the same machine
//! idles at ~1.0 GHz (FID 6, the lowest Merom bus ratio) with the fan at 1793
//! RPM (the operator's 2026-12-06 capture). The Core2 (Merom, family 6 model
//! 15) supports Enhanced Intel SpeedStep, and the OS can use it without ACPI
//! `_PSS` tables: `IA32_PERF_CTL` (0x199) takes a target (FID:VID) pair.
//!
//! # The governor (replaces the per-wake park/restore pair)
//!
//! The old park/restore pair wrote the low FID on every `hlt` and restored the
//! firmware's max on EVERY wake. The machine wakes 100+/s (the PIT) + 200/s
//! (USB input), so the effective frequency was ~max always and the fan ran near
//! 6200 RPM. This governor instead sets the low P-state PERSISTENTLY at boot
//! and never touches the MSR on the park path. It raises to the firmware's max
//! only when real work demands it (a busy PIT tick — user input / a network
//! packet burst keeps the CPU awake) and decays back to low after
//! [`mmpolicy::GOVERNOR_DECAY_TICKS`] consecutive idle ticks. The decay
//! counter and its decision are pure policy in [`mmpolicy`] (host-tested).
//!
//! # The conservative clamp
//!
//! The platform's full P-state table is unknown (no `_PSS`), so nothing is
//! invented: the VID (bits 7:0) is the one the CPU itself reports for its
//! lowest state ([`mmpolicy::perf_status_low_vid`]) or, without that report,
//! one near the firmware's, and the FID (bits 15:8) is lowered to [`LOW_FID`] = 6, Merom's lowest bus ratio
//! (1.0 GHz at the 166 MHz FSB, Debian-verified). The firmware's exact value
//! is read FIRST and restored verbatim on a forced raise/panic
//! ([`mmpolicy::perf_ctl_low`] is the host-tested bit policy).
//!
//! # Detection (issue #26)
//!
//! The governor is admitted for a **GenuineIntel** CPU whose family/model the
//! ratio math is documented for: Merom (family 6 model 15). Anything else is
//! refused with an honest line -- `pstate: EIST off (unsupported CPU family X
//! model Y)` -- instead of the old "not an Intel CPU" claim, which was a lie
//! on this very machine: the vendor triple was compared with EDX and ECX
//! swapped. The vendor comparison now lives in the host-tested
//! [`mmpolicy::genuine_intel`].
//!
//! # Status and the maximum ratio
//!
//! The boot line and the shell's `pstate` builtin report the live ratio from
//! `IA32_PERF_STATUS` (0x198) and the maximum from `IA32_PLATFORM_INFO`
//! (0xCE, bits 15:8), e.g. `pstate: EIST on, cur=1000MHz max=2166MHz (family
//! 6 model 15)`. A `0xCE` read that is missing, zeroed or disagrees with the
//! firmware's boot ratio does not become a fabricated maximum: the boot ratio
//! stands in and the line says which source it used
//! ([`mmpolicy::PstateMaxSource`]).
//!
//! # The 2026-12-17 diagnostic pass (issue #26)
//!
//! The real-hardware capture (MacBook2,1, kernel b079dd1): the fid-6 write
//! lands (`PERF_CTL` reads back verbatim, no #GP) yet `PERF_STATUS` stays at
//! the boot ratio for the whole bounded poll — the CPU refuses the
//! transition silently. Boot now runs a bounded diagnostic before the
//! governor is trusted with anything: three raw register lines
//! (`IA32_PLATFORM_INFO` full u64, `IA32_MISC_ENABLE` with its EIST/TM1 bits
//! named, boot `IA32_PERF_STATUS`), a **control write** of the boot state
//! itself (a diagnostic with honest limits: STATUS already reports the boot
//! pair, so a latched control write proves only that the latch detection saw
//! that pair — the write path is not distinguished; only a genuine #GP
//! cancels the sweep), and a **VID sweep** that asks fid 6 through the boot
//! VID plus ±2 steps ([`mmpolicy::pstate_vid_sweep`], one bounded transition
//! each, boot restored after every failure). A candidate the CPU accepts is
//! then **re-applied** through one bounded transition and adopted only if it
//! latches again with the full FID+VID readback (the sweep's final restore
//! has already put the boot state back, so adoption without a reapply would
//! leave the governor's model contradicting the silicon); if every candidate
//! is refused, the boot restore cannot be verified, or the reapply fails,
//! the governor is latched off — exactly as before this pass.

//!
//! # The cause (2026-12-23)
//!
//! Not the voltage: the other core still requested full speed, and the higher
//! request of the two wins. [`crate::second_core`] puts it to sleep first, and
//! the sweep then tries only the voltage the CPU itself reports for its lowest
//! ratio; the list described above is for a CPU that reports none.
//!
//! # Fail-soft MSR access
//!
//! `rdmsr`/`wrmsr` raise #GP for a register the CPU does not implement.
//! Every access runs inside a guarded window ([`PROBING`]); `idt.rs` resumes
//! such a #GP by skipping the 2-byte instruction ([`on_probe_fault`]). One
//! fault disables the feature with one log line -- never a halt, never a
//! retry loop. A boot-time probe of `IA32_PERF_CTL` decides whether the
//! governor ever touches the MSR.
//!
//! # Fail-safe transitions (the fan protocol)
//!
//! Every transition follows `thermal::set_fan_target_rpm`'s ratified shape:
//! clamp to a known range, write, **read the state back** (bounded twice: a
//! ~2-tick wall-clock budget when the PIT counter can advance, and a poll
//! cap of ~10-30 ms of guarded reads where it cannot — an IRQ handler), and
//! on a fault, a timeout or a different ratio, latch the governor off after
//! restoring the firmware's boot value ([`mmpolicy::pstate_transition`]
//! performs the restore; [`fail_safe`] latches and reports). The CPU is
//! never left in a state we did not verify, and a timeout dumps the raw
//! `IA32_PERF_STATUS`/`IA32_PERF_CTL` evidence so the next hardware cycle
//! shows *what the CPU reported* (issue #26).

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};

/// `IA32_PERF_CTL`: the target performance state (FID:VID), SDM Vol.4.
const IA32_PERF_CTL: u32 = 0x199;
/// `IA32_PERF_STATUS`: the current performance state (FID:VID), SDM Vol.4.
const IA32_PERF_STATUS: u32 = 0x198;
/// `IA32_PLATFORM_INFO`: bits 15:8 = maximum non-turbo ratio, SDM Vol.4.
const IA32_PLATFORM_INFO: u32 = 0xCE;
/// `IA32_MISC_ENABLE`: bit 16 gates SpeedStep (writes are ignored when clear).
const IA32_MISC_ENABLE: u32 = 0x1A0;
/// Enhanced Intel SpeedStep Technology enable (SDM Vol.4, IA32_MISC_ENABLE,
/// bit 16: `0 = disabled, 1 = enabled`).
const EIST_ENABLE: u64 = 1 << 16;
/// `IA32_MISC_ENABLE` bit 3: the automatic thermal control circuit /
/// Thermal Monitor 1 enable (SDM Vol.4, IA32_MISC_ENABLE). NOT an EIST bit —
/// the diagnostic dump names it explicitly so a set bit is never misread as
/// an EIST gate.
const MISC_TM1_ENABLE: u64 = 1 << 3;

/// The voltages tried at the low ratio when the CPU reports none itself: the
/// one the firmware booted with in the 2026-12-17 capture, and its neighbours.
const SWEEP_VIDS: [u8; mmpolicy::PSTATE_VID_SWEEP_CAP] = [0x25, 0x23, 0x27, 0x22, 0x28];

/// Merom's lowest bus ratio: 6 -> 1.0 GHz at the 166 MHz FSB. The lowest
/// multiplier is a CPU-model property (SDM Vol.3B, 14.1), not a platform one.
const LOW_FID: u8 = 6;

/// Bounded readback budget for one transition, in PIT ticks (the fan
/// protocol's bounded wait, now wall-clock). At the kernel's 100 Hz tick the
/// deadline lands 10-20 ms out depending on phase. A Merom FID/VID transition
/// through the voltage regulator takes ~1 ms, and the issue #26 netlog
/// evidence priced the old 2_000-spin window at only ~100-300 µs — so
/// 10-20 ms is >10x the observed worst case. When IRQ0 cannot advance the
/// counter at the call site (the raise/lower writes run inside the IRQ0
/// handler with IF masked), the tick deadline never passes and
/// [`READBACK_POLLS`] ends the loop instead.
const READBACK_TICKS: u64 = 2;

/// Iteration cap for the same readback loop, for call sites where the tick
/// counter is frozen. One iteration is one guarded rdmsr plus the bound
/// checks; the issue #26 evidence prices that at ~50-150 ns on Merom
/// (2_000 spins ≈ 100-300 µs), so 200_000 iterations span ~10-30 ms — the
/// same order as the tick budget, never a hang.
const READBACK_POLLS: u32 = 200_000;

/// EIST is on for this CPU and its MSRs answered the boot probe.
static EIST_ON: AtomicBool = AtomicBool::new(false);
/// The governor drives `IA32_PERF_CTL` (EIST on and a usable ratio range).
static ENABLED: AtomicBool = AtomicBool::new(false);
/// The governor currently holds the firmware's max P-state (else low).
static HIGH: AtomicBool = AtomicBool::new(false);
/// Idle PIT ticks remaining before the governor drops back to low.
static DECAY: AtomicU16 = AtomicU16::new(0);
/// The one-shot "governor actually engaged" line has been printed.
static ACTIVE_LOGGED: AtomicBool = AtomicBool::new(false);
/// `IA32_PERF_CTL` exactly as boot found it: the value every raise writes.
static BOOT_PERF_CTL: AtomicU64 = AtomicU64::new(0);
/// `IA32_PERF_CTL` with the low FID: the value set persistently at boot.
static LOW_PERF_CTL: AtomicU64 = AtomicU64::new(0);
/// A guarded MSR access is in flight (the #GP fixup window).
static PROBING: AtomicBool = AtomicBool::new(false);
/// The in-flight guarded access faulted.
static FAULTED: AtomicBool = AtomicBool::new(false);
/// The one-time "faulted/refused -> disabled" line has been printed.
static FAULT_LOGGED: AtomicBool = AtomicBool::new(false);
/// The maximum ratio reported by `IA32_PLATFORM_INFO` (or the boot ratio when
/// that read was unusable); 0 means "not yet known".
static MAX_FID: AtomicU8 = AtomicU8::new(0);

/// Read one MSR, or `None` when the CPU faults on it (#GP).
///
/// # Safety of the asm
/// Ring 0 on the single core; RFLAGS is saved and restored around the access
/// (with IF masked in between), so the fixup window can never span an
/// interrupt handler that might fault for its own reasons.
fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: `rdmsr` reads the model-specific register named by ECX and is
    // ring-0 only; a register this CPU does not implement raises #GP, which
    // `on_probe_fault` turns into a skip of this exact 2-byte instruction
    // while PROBING is set. `pushfq`/`popfq` are balanced.
    unsafe {
        core::arch::asm!(
            "pushfq",
            "cli",
            "rdmsr",
            "popfq",
            in("ecx") msr,
            out("eax") lo,
            out("edx") hi,
            options(preserves_flags),
        );
    }
    (u64::from(hi) << 32) | u64::from(lo)
}

/// Write one MSR; a #GP is resumed by the guarded window's fixup.
fn wrmsr(msr: u32, value: u64) {
    let (lo, hi) = (value as u32, (value >> 32) as u32);
    // SAFETY: as `rdmsr`; `wrmsr` is ring-0 only and ECX/EAX/EDX are
    // explicit operands so the compiler cannot reuse stale values.
    unsafe {
        core::arch::asm!(
            "pushfq",
            "cli",
            "wrmsr",
            "popfq",
            in("ecx") msr,
            in("eax") lo,
            in("edx") hi,
            options(preserves_flags),
        );
    }
}

/// Disable the feature after a fault: one log line, no retry. Used by the
/// cases where nothing was written, so there is no state to restore.
fn disable(reason: &str) {
    ENABLED.store(false, Ordering::Relaxed);
    if !FAULT_LOGGED.swap(true, Ordering::Relaxed) {
        serial_println!("pstate: {reason} - P-state governor disabled");
    }
}

/// Fail-safe latch (the fan protocol's `latch_off`): a transition the CPU did
/// not honour leaves the governor latched off for the rest of the boot, and
/// the restore outcome is printed. Never leaves a half-applied or unknown
/// P-state.
///
/// The restore already happened in the transition step
/// ([`mmpolicy::pstate_transition`] writes the firmware's boot value back on
/// every failure path) and it is **verified** there, not assumed:
/// `IA32_PERF_CTL` must echo the written pair (modeled fields — reserved
/// bits are not part of the contract) and `IA32_PERF_STATUS` must report the
/// complete FID+VID pair back **within a bounded poll** — the same two
/// bounds a forward transition clears ([`mmpolicy::pstate_restore`] —
/// reading back the retreat target is exactly how a fail-safe restore is
/// proven, and because PERF_STATUS "is updated dynamically", proving it
/// takes polling to convergence, not one sample).
/// `restored == false` therefore means the retreat could not be PROVEN — a
/// write #GP, a #GP on the verification reads, a register that silently
/// dropped the write, a poll that never converged within its bounds, or an
/// insane boot FID that was never written — and the
/// P-state is an unknown state, never "restored".
fn fail_safe(reason: &str, restored: bool) {
    ENABLED.store(false, Ordering::Relaxed);
    let boot = BOOT_PERF_CTL.load(Ordering::Relaxed);
    if !FAULT_LOGGED.swap(true, Ordering::Relaxed) {
        if restored {
            serial_println!(
                "pstate: {reason} - boot P-state restored and verified (IA32_PERF_CTL={boot:#x}), governor off"
            );
        } else {
            serial_println!(
                "pstate: {reason} - boot P-state restore FAILED or could not be verified, governor off (P-state unknown)"
            );
        }
    }
}

/// Write a target `IA32_PERF_CTL` and require `IA32_PERF_STATUS` to report
/// the same ratio back within the bounded readback budget (wall-clock when
/// the PIT counter can advance, poll-capped where it cannot). A fault, a
/// timeout or a different ratio is the fail-safe latch. This is the fan
/// protocol's clamp -> write -> readback -> latch sequence applied to the
/// MSR; the decision logic is the host-tested [`mmpolicy::pstate_transition`]
/// over the guarded [`KernelMsr`] accessors, and the boot value travels with
/// the call so the seam can restore it.
fn transition(target: u64, reason: &str) -> bool {
    let boot = BOOT_PERF_CTL.load(Ordering::Relaxed);
    let outcome = mmpolicy::pstate_transition(
        &mut KernelMsr,
        target,
        boot,
        mmpolicy::PstateTransitionIo {
            ctl_msr: IA32_PERF_CTL,
            status_msr: IA32_PERF_STATUS,
            budget_ticks: READBACK_TICKS,
            poll_cap: READBACK_POLLS,
        },
        &mut || crate::pit::ticks(),
    );
    match outcome {
        mmpolicy::PstateTransition::Applied => true,
        mmpolicy::PstateTransition::WriteFaulted { restored } => {
            fail_safe(reason, restored);
            false
        }
        mmpolicy::PstateTransition::ReadbackFaulted { restored } => {
            fail_safe(
                "IA32_PERF_STATUS unavailable for the readback (#GP)",
                restored,
            );
            false
        }
        mmpolicy::PstateTransition::Timeout {
            status,
            ctl,
            fid,
            vid,
            restored,
        } => {
            // The raw evidence, before the restore line: what the CPU
            // reported, whether the write landed, and what was requested.
            match ctl {
                Some(ctl) => serial_println!(
                    "pstate: readback timeout: PERF_STATUS={status:#x} PERF_CTL={ctl:#x} requested fid={fid} vid={vid:#x}"
                ),
                None => serial_println!(
                    "pstate: readback timeout: PERF_STATUS={status:#x} PERF_CTL=#GP requested fid={fid} vid={vid:#x}"
                ),
            }
            fail_safe(reason, restored);
            false
        }
    }
}

/// Read an MSR inside the guarded window (shared with the thermal slice).
/// `None` when the CPU faulted: the caller decides what that means for its
/// own feature -- the #GP fixup is shared, the policy is not.
///
/// The guard flags are saved and restored, not just set and cleared: a
/// thermal sample runs from the IRQ0 handler, which may fire between the
/// guarded `wrmsr` of a park and its bookkeeping. Without the restore, that
/// nested access would clear the outer window's state and a fault in the
/// nested read would be blamed on the outer write.
pub(crate) fn read_msr(msr: u32) -> Option<u64> {
    let outer_probing = PROBING.swap(true, Ordering::Relaxed);
    let outer_faulted = FAULTED.swap(false, Ordering::Relaxed);
    let value = rdmsr(msr);
    let faulted = FAULTED.swap(outer_faulted, Ordering::Relaxed);
    PROBING.store(outer_probing, Ordering::Relaxed);
    if faulted { None } else { Some(value) }
}

/// Write an MSR inside the guarded window. False when the CPU faulted.
pub(crate) fn write_msr(msr: u32, value: u64) -> bool {
    let outer_probing = PROBING.swap(true, Ordering::Relaxed);
    let outer_faulted = FAULTED.swap(false, Ordering::Relaxed);
    wrmsr(msr, value);
    let faulted = FAULTED.swap(outer_faulted, Ordering::Relaxed);
    PROBING.store(outer_probing, Ordering::Relaxed);
    !faulted
}

/// The guarded-window accessors as the [`mmpolicy::PstateMsr`] seam: the
/// transition's decision logic is the host-tested
/// [`mmpolicy::pstate_transition`]; this is its only production wiring, and
/// it is exactly the accessors the transition used to call directly.
struct KernelMsr;

impl mmpolicy::PstateMsr for KernelMsr {
    fn read(&mut self, msr: u32) -> Option<u64> {
        read_msr(msr)
    }

    fn write(&mut self, msr: u32, value: u64) -> bool {
        write_msr(msr, value)
    }
}

/// Resume a #GP raised inside a guarded MSR access. Called by
/// `idt::interrupt_dispatch`; true when the frame now continues after the
/// faulting instruction.
pub(crate) fn on_probe_fault(frame: *mut crate::idt::Frame) -> bool {
    if !PROBING.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: the dispatcher hands us the frame its own asm stub built on the
    // interrupt stack (single core, valid for this call); kernel text is
    // identity-mapped, so RIP is readable for the two opcode bytes.
    let frame = unsafe { &mut *frame };
    let opcode = unsafe { core::slice::from_raw_parts(frame.rip as *const u8, 2) };
    // Only our own 2-byte instruction may be skipped: rdmsr (0F 32) or
    // wrmsr (0F 30). Anything else is not the guarded access and stays fatal.
    if !matches!(opcode, [0x0F, 0x32] | [0x0F, 0x30]) {
        return false;
    }
    frame.rip += 2;
    FAULTED.store(true, Ordering::Relaxed);
    true
}

/// Probe SpeedStep once at boot (after the IDT is armed: the probe's #GP
/// needs the fixup), then set the low P-state PERSISTENTLY. Fail-soft: a
/// missing MSR or firmware-disabled EIST leaves the multiplier untouched.
///
/// `low_page` is where the second core's code goes ([`crate::second_core`]).
pub(crate) fn init(low_page: Option<u64>) {
    let cpu = crate::cpu::id();
    if !cpu.intel {
        // Not a GenuineIntel vendor: EIST's MSRs are not ours to assume. Say
        // exactly that -- the old "not an Intel CPU" claim on a Merom came
        // from a swapped EDX/ECX comparison, not from the hardware.
        serial_println!(
            "pstate: EIST off (not a GenuineIntel CPU, family {} model {})",
            cpu.family,
            cpu.model
        );
        return;
    }
    if !mmpolicy::eist_supported(cpu.family, cpu.model) {
        // Deliberately conservative: the ratio math and the documented MSR
        // semantics are Merom's, so another Intel model keeps EIST off until
        // its table is verified. An honest message, not a fake refusal.
        serial_println!(
            "pstate: EIST off (unsupported CPU family {} model {})",
            cpu.family,
            cpu.model
        );
        return;
    }
    let Some(perf_ctl) = read_msr(IA32_PERF_CTL) else {
        disable("IA32_PERF_CTL unavailable (#GP)");
        return;
    };
    let Some(misc) = read_msr(IA32_MISC_ENABLE) else {
        disable("IA32_MISC_ENABLE unavailable (#GP)");
        return;
    };
    if misc & EIST_ENABLE == 0 {
        let before = misc;
        let after = misc | EIST_ENABLE;
        serial_println!(
            "pstate: EIST was disabled - enabling (IA32_MISC_ENABLE {before:#x} -> {after:#x})"
        );
        if !write_msr(IA32_MISC_ENABLE, after) {
            disable("enabling EIST faulted (#GP)");
            return;
        }
        // The gate must actually close over bit 16: a firmware that refuses
        // the write leaves EIST disabled while every later line would claim
        // it on. Fail closed — latch EIST (and the governor) off and stop.
        // With EIST left disabled, the transitions below would be ignored,
        // so nothing past this point may run (issue #26).
        match read_msr(IA32_MISC_ENABLE) {
            Some(now) if mmpolicy::eist_gate_closed(now) => {}
            Some(now) => {
                // The readback lost bit 16: the CPU kept EIST disabled. The
                // raw readback rides the log line for the next hardware
                // cycle, then the latch and the stop.
                serial_println!(
                    "pstate: IA32_MISC_ENABLE={now:#x} after the enable write - bit 16 lost"
                );
                EIST_ON.store(false, Ordering::Relaxed);
                disable(
                    "the post-enable IA32_MISC_ENABLE readback lost bit 16 - the CPU kept EIST disabled",
                );
                return;
            }
            None => {
                disable("the post-enable IA32_MISC_ENABLE readback faulted (#GP)");
                return;
            }
        }
    }
    let fid = mmpolicy::perf_ctl_fid(perf_ctl);
    if !mmpolicy::fid_is_sane(fid) {
        // A zeroed/emulated register (QEMU) reads as ratio 0. Requesting that
        // would be a fabricated P-state, so EIST stays off and the line says
        // what the register actually held. The second core still goes to sleep.
        let _ = crate::second_core::park(low_page, 0);
        serial_println!(
            "pstate: EIST off (IA32_PERF_CTL={perf_ctl:#x} reads ratio {fid}, not a Merom ratio)"
        );
        return;
    }

    // --- The 2026-12-17 diagnostic dump (issue #26) --------------------------
    // Three raw register lines, one register each, BEFORE any transition
    // attempt — so they show the firmware's state, not ours (the MISC_ENABLE
    // line is the boot-time read; the "EIST was disabled - enabling" line
    // above, when it fires, records our own write separately). On QEMU the
    // zeroed registers never reach this point: the ratio sanity check above
    // returns first. `IA32_MISC_ENABLE` bit 3 is named explicitly because a
    // set bit there is the automatic thermal circuit (TM1/TCC), NOT an EIST
    // gate — the EIST gate is bit 16, printed alongside it.
    let platform_info = read_msr(IA32_PLATFORM_INFO);
    match platform_info {
        Some(info) => serial_println!(
            "pstate: IA32_PLATFORM_INFO={info:#x} (max-ratio bits 15:8 = {})",
            mmpolicy::platform_info_max_fid(info)
        ),
        None => serial_println!("pstate: IA32_PLATFORM_INFO unavailable (#GP)"),
    }
    serial_println!(
        "pstate: IA32_MISC_ENABLE={misc:#x} (bit 16 EIST enable={}, bit 3 TM1/TCC enable={})",
        misc & EIST_ENABLE != 0,
        misc & MISC_TM1_ENABLE != 0,
    );
    match read_msr(IA32_PERF_STATUS) {
        Some(status) => serial_println!(
            "pstate: boot IA32_PERF_STATUS={status:#x} (fid {}, vid {:#x})",
            mmpolicy::perf_status_fid(status),
            mmpolicy::perf_ctl_vid(status),
        ),
        None => serial_println!("pstate: boot IA32_PERF_STATUS unavailable (#GP)"),
    }

    // The maximum ratio: `IA32_PLATFORM_INFO` bits 15:8, corroborated by the
    // firmware's boot ratio. A missing, zeroed or disagreeing read does not
    // become a fabricated maximum -- the boot ratio stands in and the line
    // says so (fail-closed, attributed).
    let (max_fid, max_source) = mmpolicy::pstate_max_fid(platform_info, fid);
    match max_source {
        mmpolicy::PstateMaxSource::PlatformInfo => {}
        mmpolicy::PstateMaxSource::BootRatio => match platform_info {
            Some(info) => serial_println!(
                "pstate: IA32_PLATFORM_INFO={info:#x} has no usable max ratio - using the boot ratio {fid}"
            ),
            None => serial_println!(
                "pstate: IA32_PLATFORM_INFO unavailable (#GP) - using the boot ratio {fid}"
            ),
        },
        mmpolicy::PstateMaxSource::BootRatioMismatch => serial_println!(
            "pstate: IA32_PLATFORM_INFO max ratio {} != boot ratio {fid} - using the boot ratio",
            mmpolicy::platform_info_max_fid(platform_info.unwrap_or(0))
        ),
    }
    MAX_FID.store(max_fid, Ordering::Relaxed);
    let max_mhz = mmpolicy::eist_mhz(max_fid);
    EIST_ON.store(true, Ordering::Relaxed);
    BOOT_PERF_CTL.store(perf_ctl, Ordering::Relaxed);
    // The voltage the CPU itself pairs with its lowest ratio, when it says so.
    let factory_vid = read_msr(IA32_PERF_STATUS)
        .and_then(|status| mmpolicy::perf_status_low_vid(status, perf_ctl, LOW_FID));
    // Before the first transition: while the other core still requests full
    // speed, none of the attempts below can take effect. Without a factory
    // voltage it requests the lowest one they try, or its own would win.
    let other_vid = factory_vid.unwrap_or(SWEEP_VIDS.iter().copied().fold(u8::MAX, u8::min));
    let other = mmpolicy::perf_ctl_pair(perf_ctl, LOW_FID, other_vid);
    if crate::second_core::park(low_page, other as u16) {
        crate::second_core::enable_deep_idle();
    }
    if fid <= LOW_FID {
        serial_println!(
            "pstate: EIST on, cur={}MHz max={max_mhz}MHz (family {} model {}), already at the low ratio",
            mmpolicy::eist_mhz(fid),
            cpu.family,
            cpu.model
        );
        return;
    }
    // Placeholder until the sweep below has a pair the CPU accepted.
    let low = mmpolicy::perf_ctl_low(perf_ctl, LOW_FID);
    LOW_PERF_CTL.store(low, Ordering::Relaxed);

    // --- The control write (diagnostic only, 2026-12-17) --------------------
    // HONESTY CONSTRAINT (cross-review): this write validates almost nothing.
    // Its target IS the current boot state, and PERF_STATUS already reports
    // that (FID, VID) pair — so the latch detection would see the pair even
    // if the CPU silently ignored the write. A latched control write proves
    // only "the latch detection saw the boot pair"; the write path is NOT
    // distinguished, and the outcome must never be read as authorization for
    // the sweep (every sweep attempt is bounded and restores the boot value
    // on its own failure path, so the sweep needs no such license). The one
    // hard fact this write can produce is a genuine #GP: only that cancels
    // the sweep. A timeout is logged as the undetermined evidence it is, and
    // the sweep still runs.
    let control = mmpolicy::pstate_transition(
        &mut KernelMsr,
        perf_ctl,
        perf_ctl,
        mmpolicy::PstateTransitionIo {
            ctl_msr: IA32_PERF_CTL,
            status_msr: IA32_PERF_STATUS,
            budget_ticks: READBACK_TICKS,
            poll_cap: READBACK_POLLS,
        },
        &mut || crate::pit::ticks(),
    );
    match control {
        mmpolicy::PstateTransition::Applied => serial_println!(
            "pstate: control write: latch detection saw the boot pair (STATUS already reports it; the write path is not distinguished - this is not sweep authorization)"
        ),
        mmpolicy::PstateTransition::WriteFaulted { .. }
        | mmpolicy::PstateTransition::ReadbackFaulted { .. } => {
            serial_println!(
                "pstate: control write faulted (#GP) - the MSR machinery is broken, vid sweep cancelled"
            );
            return;
        }
        mmpolicy::PstateTransition::Timeout { status, ctl, .. } => match ctl {
            Some(ctl) => serial_println!(
                "pstate: control write: the boot pair did not report back (PERF_STATUS={status:#x} PERF_CTL={ctl:#x}) - cause undetermined; the sweep below still runs its own bounded attempts"
            ),
            None => serial_println!(
                "pstate: control write: the boot pair did not report back (PERF_STATUS={status:#x} PERF_CTL=#GP) - cause undetermined; the sweep below still runs its own bounded attempts"
            ),
        },
    }

    // --- The diagnostic VID sweep (issue #26) -------------------------------
    // The factory pair alone when the CPU reports one, else `SWEEP_VIDS`. Every
    // candidate is one bounded transition over the seam (tick budget + poll
    // cap unchanged per attempt — the sweep adds attempts, it does not
    // lengthen them), and every failed attempt restores the boot P-state on
    // its own failure path before the next candidate runs.
    // The factory pair needs no search: a refusal of it is not a voltage
    // problem, and higher voltages at the same ratio would only add heat.
    let factory = factory_vid.map(|vid| [vid]);
    let vids: &[u8] = factory.as_ref().map_or(&SWEEP_VIDS, |vid| vid);
    let report = mmpolicy::pstate_vid_sweep(
        &mut KernelMsr,
        perf_ctl,
        LOW_FID,
        vids,
        mmpolicy::PstateTransitionIo {
            ctl_msr: IA32_PERF_CTL,
            status_msr: IA32_PERF_STATUS,
            budget_ticks: READBACK_TICKS,
            poll_cap: READBACK_POLLS,
        },
        &mut || crate::pit::ticks(),
    );
    if report.truncated {
        serial_println!(
            "pstate: vid sweep list exceeded the {}-candidate cap - the tail was not attempted",
            mmpolicy::PSTATE_VID_SWEEP_CAP
        );
    }
    // One evidence line per attempted candidate: the raw timeout shape the
    // single-transition dump prints, prefixed `sweep:` so the log names
    // WHICH vid was refused.
    for &(vid, outcome) in &report.attempts[..report.attempts_len] {
        match outcome {
            mmpolicy::PstateTransition::Applied => serial_println!(
                "pstate: sweep: fid {LOW_FID} vid {vid:#x} latched (PERF_STATUS reported it back)"
            ),
            mmpolicy::PstateTransition::Timeout { status, ctl, .. } => match ctl {
                Some(ctl) => serial_println!(
                    "pstate: sweep: readback timeout: PERF_STATUS={status:#x} PERF_CTL={ctl:#x} requested fid={LOW_FID} vid={vid:#x}"
                ),
                None => serial_println!(
                    "pstate: sweep: readback timeout: PERF_STATUS={status:#x} PERF_CTL=#GP requested fid={LOW_FID} vid={vid:#x}"
                ),
            },
            mmpolicy::PstateTransition::WriteFaulted { .. } => serial_println!(
                "pstate: sweep: fid {LOW_FID} vid {vid:#x} - the target write faulted (#GP)"
            ),
            mmpolicy::PstateTransition::ReadbackFaulted { .. } => serial_println!(
                "pstate: sweep: fid {LOW_FID} vid {vid:#x} - the readback faulted (#GP)"
            ),
        }
    }
    let Some(vid) = report.applied_vid else {
        // Every candidate refused: exactly the pre-sweep outcome, with the
        // sweep's restore as the last word.
        ENABLED.store(false, Ordering::Relaxed);
        let boot = BOOT_PERF_CTL.load(Ordering::Relaxed);
        if report.restored {
            serial_println!(
                "pstate: sweep verdict: fid {LOW_FID} refused at all {} tested VIDs - boot P-state restored and verified (IA32_PERF_CTL={boot:#x}), governor off",
                report.attempts_len
            );
        } else {
            serial_println!(
                "pstate: sweep verdict: fid {LOW_FID} refused at all {} tested VIDs - boot P-state restore FAILED or could not be verified, governor off (P-state unknown)",
                report.attempts_len
            );
        }
        return;
    };
    // The CPU accepted fid 6 at this VID during the sweep — but the sweep's
    // final restore then put the boot state back as the last word, so the
    // silicon is NOT holding the accepted pair right now. Adopting without a
    // reapply would leave the governor's model (HIGH=false: "we sit at low")
    // contradicted by the hardware until the first decay cycle. So the pair
    // is RE-APPLIED through one bounded transition with the full FID+VID
    // readback, and adopted only if it latches again.
    //
    // Refusal path 1: the sweep's boot restore could not be verified. The
    // machine's P-state is then UNKNOWN; nothing is reapplied and the
    // governor never engages — never build on an unknown state.
    if !report.restored {
        ENABLED.store(false, Ordering::Relaxed);
        serial_println!(
            "pstate: sweep verdict: fid {LOW_FID} vid {vid:#x} latched, but the boot restore could not be verified - P-state unknown, governor off (no reapply from an unknown state)"
        );
        return;
    }
    // Refusal path 2: the reapply itself fails — a pair the CPU took once
    // can still refuse a second time, and only a second full readback-verified
    // latch counts. On failure `transition`'s fail-safe has already restored
    // the boot value and latched the governor off; only the verdict is added.
    let verified = mmpolicy::perf_ctl_pair(perf_ctl, LOW_FID, vid);
    if !transition(verified, "the sweep pair reapply") {
        serial_println!(
            "pstate: sweep verdict: the accepted pair did not latch again on the reapply - governor off"
        );
        return;
    }
    // Now — and only now — the pair is adopted: the CPU is verifiably sitting
    // at it, the write path is proven for this exact value, and the
    // governor's model matches the silicon. No longer an invented voltage,
    // but one the hardware acknowledged twice.
    LOW_PERF_CTL.store(verified, Ordering::Relaxed);
    serial_println!(
        "pstate: sweep verdict: fid {LOW_FID} vid {vid:#x} re-applied and readback-verified - adopting the verified pair (IA32_PERF_CTL={verified:#x})"
    );
    // The governor engages with a low pair the CPU actually accepted: the
    // park path no longer touches the MSR on every wake (the old pair
    // restored to max on every PIT/USB wake, so the effective frequency was
    // ~max always). Every write it will ever make is readback-verified.
    ENABLED.store(true, Ordering::Relaxed);
    HIGH.store(false, Ordering::Relaxed);
    DECAY.store(0, Ordering::Relaxed);
    serial_println!(
        "pstate: EIST on, cur={}MHz max={max_mhz}MHz (family {} model {}), governor decay={} ticks",
        mmpolicy::eist_mhz(LOW_FID),
        cpu.family,
        cpu.model,
        mmpolicy::GOVERNOR_DECAY_TICKS
    );
    // One-shot engagement evidence: the governor actually engaged (the low
    // P-state is now persistent). Printed here — not in lower() — because
    // the decay guard makes the first transition unreachable at boot
    // (init sets HIGH=false, so lower()'s idempotency guard returns early).
    // The operator reads this from the boot-ring photo on the real MacBook2,1.
    if !ACTIVE_LOGGED.swap(true, Ordering::Relaxed) {
        serial_println!(
            "pstate: governor active - FID={LOW_FID} ({} MHz)",
            mmpolicy::eist_mhz(LOW_FID)
        );
    }
}

/// The live P-state status the shell's `pstate` builtin reports.
pub(crate) struct Status {
    /// Display family/model from CPUID (for the honest "why off" line).
    pub(crate) family: u8,
    pub(crate) model: u8,
    /// EIST is on and its MSRs answered the boot probe.
    pub(crate) eist: bool,
    /// The governor drives the MSR (can be false while EIST is on, e.g. when
    /// the firmware already sat at the low ratio).
    pub(crate) governed: bool,
    /// The governor currently holds the firmware's max ratio.
    pub(crate) high: bool,
    /// Ratio the CPU reports right now (when EIST is on).
    pub(crate) cur_mhz: Option<u32>,
    /// The maximum ratio reported at boot (0xCE or the boot fallback).
    pub(crate) max_mhz: Option<u32>,
}

/// Read the live P-state status: the governor's state plus the ratio the CPU
/// reports now (guarded read, no writes, no state change).
pub(crate) fn status() -> Status {
    let cpu = crate::cpu::id();
    let eist = EIST_ON.load(Ordering::Relaxed);
    let cur_mhz = if eist {
        read_msr(IA32_PERF_STATUS)
            .map(mmpolicy::perf_status_fid)
            .filter(|fid| mmpolicy::fid_is_sane(*fid))
            .map(mmpolicy::eist_mhz)
    } else {
        None
    };
    let max_fid = MAX_FID.load(Ordering::Relaxed);
    Status {
        family: cpu.family,
        model: cpu.model,
        eist,
        governed: ENABLED.load(Ordering::Relaxed),
        high: HIGH.load(Ordering::Relaxed),
        cur_mhz,
        max_mhz: if mmpolicy::fid_is_sane(max_fid) {
            Some(mmpolicy::eist_mhz(max_fid))
        } else {
            None
        },
    }
}

/// Put clock, temperature and fan on the disk log: on the MacBook there is no
/// other way to read them after the fact.
pub(crate) fn log_state() {
    let state = status();
    let thermal = crate::thermal::sample();
    let text = alloc::format!(
        "cpu {}MHz governed={} core2_asleep={} temp={}C fan={}rpm",
        state.cur_mhz.unwrap_or(0),
        state.governed,
        crate::second_core::asleep(),
        thermal.temp_c.unwrap_or(0),
        thermal.fan_rpm.unwrap_or(0),
    );
    crate::logdisk::log(0xC0, text.as_bytes());
}

/// Raise to the firmware's max P-state (idempotent). Used by the governor on
/// a busy tick and by the panic/halt path to keep a fault dump responsive.
fn raise() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if HIGH.swap(true, Ordering::Relaxed) {
        return;
    }
    let boot = BOOT_PERF_CTL.load(Ordering::Relaxed);
    if !transition(boot, "the raise write") {
        HIGH.store(false, Ordering::Relaxed);
    }
}

/// Drop to the low P-state (idempotent).
fn lower() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if !HIGH.swap(false, Ordering::Relaxed) {
        return;
    }
    let low = LOW_PERF_CTL.load(Ordering::Relaxed);
    if !transition(low, "the lower write") {
        HIGH.store(true, Ordering::Relaxed);
    }
}

/// One PIT-tick governor step (IRQ0, single core). A busy tick (the CPU was
/// not parked — real work) raises to max and resets the decay budget; an idle
/// tick counts down and lowers once when the budget reaches zero. The MSR is
/// never written on the park/wake path itself.
pub(crate) fn on_tick(busy: bool) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let remaining = DECAY.load(Ordering::Relaxed);
    let (next, action) = mmpolicy::governor_decay(remaining, busy);
    DECAY.store(next, Ordering::Relaxed);
    match action {
        mmpolicy::GovernorAction::Raise => raise(),
        mmpolicy::GovernorAction::Lower => lower(),
        mmpolicy::GovernorAction::Hold => {}
    }
}

/// An explicit boost signal (a user-input event or a network packet burst).
/// Raises to the firmware's max P-state and resets the decay budget. No-op
/// when the governor is off. The PIT busy-tick path also raises, but this
/// lets a source that knows it saw input/traffic boost immediately.
pub(crate) fn boost() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    DECAY.store(mmpolicy::GOVERNOR_DECAY_TICKS, Ordering::Relaxed);
    raise();
}

/// Force the firmware's max P-state: used on panic/halt paths so a fault dump
/// or a final park never sits at the low multiplier. Idempotent, fail-soft.
pub(crate) fn restore() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    DECAY.store(0, Ordering::Relaxed);
    // Force the write even if we think we're high: the halt path is the last
    // word and must not trust cached state.
    HIGH.store(false, Ordering::Relaxed);
    raise();
    // Mark as high so a stray subsequent lower is harmless; raise() set it.
}
