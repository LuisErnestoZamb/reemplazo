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
//! invented: the VID the firmware programmed (bits 7:0) is kept, so the
//! voltage never drops below what the current state needs, and only the FID
//! (bits 15:8) is lowered to [`LOW_FID`] = 6, Merom's lowest bus ratio
//! (1.0 GHz at the 166 MHz FSB, Debian-verified). The firmware's exact value
//! is read FIRST and restored verbatim on a forced raise/panic
//! ([`mmpolicy::perf_ctl_low`] is the host-tested bit policy).
//!
//! # Fail-soft MSR access
//!
//! `rdmsr`/`wrmsr` raise #GP for a register the CPU does not implement.
//! Every access runs inside a guarded window ([`PROBING`]); `idt.rs` resumes
//! such a #GP by skipping the 2-byte instruction ([`on_probe_fault`]). One
//! fault disables the feature with one log line -- never a halt, never a
//! retry loop. A boot-time probe of `IA32_PERF_CTL` decides whether the
//! governor ever touches the MSR.

use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

/// `IA32_PERF_CTL`: the target performance state (FID:VID), SDM Vol.4.
const IA32_PERF_CTL: u32 = 0x199;
/// `IA32_MISC_ENABLE`: bit 16 gates SpeedStep (writes are ignored when clear).
const IA32_MISC_ENABLE: u32 = 0x1A0;
/// Enhanced Intel SpeedStep Technology enable (SDM Vol.4, IA32_MISC_ENABLE).
const EIST_ENABLE: u64 = 1 << 16;

/// Merom's lowest bus ratio: 6 -> 1.0 GHz at the 166 MHz FSB. The lowest
/// multiplier is a CPU-model property (SDM Vol.3B, 14.1), not a platform one.
const LOW_FID: u8 = 6;

/// The probe succeeded and the governor may write the MSR.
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
/// The one-time "faulted -> disabled" line has been printed.
static FAULT_LOGGED: AtomicBool = AtomicBool::new(false);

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

/// Disable the feature after a fault: one log line, no retry.
fn disable(reason: &str) {
    ENABLED.store(false, Ordering::Relaxed);
    if !FAULT_LOGGED.swap(true, Ordering::Relaxed) {
        serial_println!("pstate: {reason} - P-state governor disabled");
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
pub(crate) fn init() {
    let cpu_id = crate::cpu::id();
    if !cpu_id.intel {
        // Merom (family 6 model 15) IS Intel, so this message indicates
        // either: QEMU's emulated CPU (no Intel vendor string), or a CPUID
        // detection issue on real hardware. The P-state governor is correctly
        // disabled for non-Intel CPUs. Per Intel SDM Vol.3, Enhanced Intel
        // SpeedStep Technology is available on all Intel CPUs since Pentium M.
        serial_println!(
            "pstate: not an Intel CPU - P-state governor off (family {} model {})",
            cpu_id.family,
            cpu_id.model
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
    }
    let fid = mmpolicy::perf_ctl_fid(perf_ctl);
    if fid <= LOW_FID {
        serial_println!("pstate: already at FID {fid} - P-state governor not needed");
        return;
    }
    let low = mmpolicy::perf_ctl_low(perf_ctl, LOW_FID);
    BOOT_PERF_CTL.store(perf_ctl, Ordering::Relaxed);
    LOW_PERF_CTL.store(low, Ordering::Relaxed);
    ENABLED.store(true, Ordering::Relaxed);
    // Set the low P-state persistently: the park path no longer touches the
    // MSR on every wake (the old pair restored to max on every PIT/USB wake,
    // so the effective frequency was ~max always). The governor raises it
    // only when real work demands it.
    if write_msr(IA32_PERF_CTL, low) {
        HIGH.store(false, Ordering::Relaxed);
        DECAY.store(0, Ordering::Relaxed);
        serial_println!(
            "pstate: governor enabled (IA32_PERF_CTL={perf_ctl:#x} FID={fid} -> low FID={LOW_FID}, persistent; decay={} ticks)",
            mmpolicy::GOVERNOR_DECAY_TICKS
        );
        // One-shot engagement evidence: the governor actually engaged (the low
        // P-state is now persistent). Printed here — not in lower() — because
        // the decay guard makes the first transition unreachable at boot
        // (init sets HIGH=false, so lower()'s idempotency guard returns early).
        // The operator reads this from the boot-ring photo on the real MacBook2,1.
        if !ACTIVE_LOGGED.swap(true, Ordering::Relaxed) {
            serial_println!("pstate: governor active - FID={LOW_FID} (997 MHz)");
        }
    } else {
        disable("the initial low write faulted (#GP)");
    }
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
    if !write_msr(IA32_PERF_CTL, boot) {
        HIGH.store(false, Ordering::Relaxed);
        disable("the raise write faulted (#GP)");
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
    if !write_msr(IA32_PERF_CTL, low) {
        HIGH.store(true, Ordering::Relaxed);
        disable("the lower write faulted (#GP)");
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
