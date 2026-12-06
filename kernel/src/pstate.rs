//! Idle P-state drop: clamp `IA32_PERF_CTL` to the lowest bus ratio while the
//! CPU is parked in `hlt`, and put the firmware's value back on wake. This is
//! the CPU half of the fan fix.
//!
//! # Why
//!
//! The measured D-53/D-54 finding is that our OS runs hot while idle: the CPU
//! stays at its maximum multiplier (2.16 GHz on the T7400) even when parked,
//! and the MacBook's fan answers at full speed. Debian on the same machine
//! idles at ~1.2 GHz with the fan at 1793 RPM (the operator's 2026-12-06
//! capture). The Core2 (Merom, family 6 model 15) supports Enhanced Intel
//! SpeedStep, and the OS can use it without ACPI `_PSS` tables:
//! `IA32_PERF_CTL` (0x199) takes a target (FID:VID) pair.
//!
//! # The conservative clamp
//!
//! The platform's full P-state table is unknown (no `_PSS`), so nothing is
//! invented: the VID the firmware programmed (bits 7:0) is kept, so the
//! voltage never drops below what the current state needs, and only the FID
//! (bits 15:8) is lowered to [`LOW_FID`] = 6, Merom's lowest bus ratio
//! (1.0 GHz at the 166 MHz FSB). The firmware's exact value is read FIRST and
//! restored verbatim on wake -- never an assumed maximum
//! ([`mmpolicy::perf_ctl_low`] is the host-tested bit policy).
//!
//! # Fail-soft MSR access
//!
//! `rdmsr`/`wrmsr` raise #GP for a register the CPU does not implement.
//! Every access runs inside a guarded window ([`PROBING`]); `idt.rs` resumes
//! such a #GP by skipping the 2-byte instruction ([`on_probe_fault`]). One
//! fault disables the feature with one log line -- never a halt, never a
//! retry loop. A boot-time probe of `IA32_PERF_CTL` decides whether the park
//! path ever touches the MSR.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `IA32_PERF_CTL`: the target performance state (FID:VID), SDM Vol.4.
const IA32_PERF_CTL: u32 = 0x199;
/// `IA32_MISC_ENABLE`: bit 16 gates SpeedStep (writes are ignored when clear).
const IA32_MISC_ENABLE: u32 = 0x1A0;
/// Enhanced Intel SpeedStep Technology enable (SDM Vol.4, IA32_MISC_ENABLE).
const EIST_ENABLE: u64 = 1 << 16;

/// Merom's lowest bus ratio: 6 -> 1.0 GHz at the 166 MHz FSB. The lowest
/// multiplier is a CPU-model property (SDM Vol.3B, 14.1), not a platform one.
const LOW_FID: u8 = 6;

/// The probe succeeded and the park path may write the MSR.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// A park wrote the low value and the boot value has not been put back yet.
static PARKED_LOW: AtomicBool = AtomicBool::new(false);
/// `IA32_PERF_CTL` exactly as boot found it: the value every restore writes.
static BOOT_PERF_CTL: AtomicU64 = AtomicU64::new(0);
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
    PARKED_LOW.store(false, Ordering::Relaxed);
    if !FAULT_LOGGED.swap(true, Ordering::Relaxed) {
        serial_println!("pstate: {reason} - P-state drop disabled");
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
/// needs the fixup). Fail-soft: a missing MSR or firmware-disabled EIST
/// leaves the park path untouched.
pub(crate) fn init() {
    if !crate::cpu::id().intel {
        serial_println!("pstate: not an Intel CPU - P-state drop off");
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
        serial_println!("pstate: EIST disabled by firmware (IA32_MISC_ENABLE) - P-state drop off");
        return;
    }
    let fid = mmpolicy::perf_ctl_fid(perf_ctl);
    if fid <= LOW_FID {
        serial_println!("pstate: already at FID {fid} - P-state drop not needed");
        return;
    }
    BOOT_PERF_CTL.store(perf_ctl, Ordering::Relaxed);
    ENABLED.store(true, Ordering::Relaxed);
    serial_println!("pstate: enabled (IA32_PERF_CTL={perf_ctl:#x} FID={fid} park FID={LOW_FID})");
}

/// Drop to the lowest bus ratio before parking in `hlt`. Idempotent and
/// fail-soft: a fault disables the feature instead of halting the park.
pub(crate) fn park() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if PARKED_LOW.swap(true, Ordering::Relaxed) {
        return;
    }
    let low = mmpolicy::perf_ctl_low(BOOT_PERF_CTL.load(Ordering::Relaxed), LOW_FID);
    if !write_msr(IA32_PERF_CTL, low) {
        PARKED_LOW.store(false, Ordering::Relaxed);
        disable("the park write faulted (#GP)");
    }
}

/// Put the boot P-state back: after every park's wake, and on every
/// panic/halt path so the machine never sits at a low multiplier while it
/// dumps a fault or waits for the power button.
pub(crate) fn restore() {
    if !PARKED_LOW.swap(false, Ordering::Relaxed) {
        return;
    }
    let boot = BOOT_PERF_CTL.load(Ordering::Relaxed);
    if !write_msr(IA32_PERF_CTL, boot) {
        disable("the restore write faulted (#GP)");
    }
}
