//! Thermal telemetry: the CPU's digital thermal sensor and the Apple SMC's
//! fan tachometer -- the evidence half of the fan fix.
//!
//! # The CPU temperature
//!
//! `IA32_THERM_STATUS` (0x19C) carries a Reading Valid bit (31) and a digital
//! readout (bits 22:16) in degrees **below** the Thermal Control Circuit (TCC)
//! activation target. The absolute temperature therefore needs that target
//! (`IA32_TEMPERATURE_TARGET`, 0x1A2, bits 23:16) when the CPU implements it.
//! On the target's Merom (Core 2, 65 nm, family 6 model 15) the documented TCC
//! activation (TjMax) is 100 C -- the same TjMax the Linux `coretemp` driver
//! applies to this generation when 0x1A2 is absent or reads zero/invalid
//! (Intel SDM Vol.3B §14.5.2; Linux `drivers/hwmon/coretemp.c`) -- so the
//! absolute value is still reported there, and the source is logged once. The
//! `--` bar value is reserved for a faulted/absent DTS MSR read.
//!
//! # The fan
//!
//! The tachometer (read path) and PWM control (write path) live behind the
//! Apple SMC's port-based protocol (data 0x300, command/status 0x304),
//! documented by the Linux `applesmc` driver.
//!
//! ## Read path
//!
//! Only the minimal read-only path is implemented: `F0Ac` (fan 0 actual
//! speed), a 16-bit big-endian value in 4-RPM units. Every status wait is
//! bounded (F1.5's lesson): a stuck SMC becomes "absent", never a hung boot or
//! a wedged IRQ, and one failure latches the SMC off for the rest of the boot.
//!
//! ## Write path (Issue #10)
//!
//! `F0Tg` (fan 0 target PWM) is a 16-bit key where:
//! - Bits 15:8 = PWM duty cycle (0x00-0xFF, 0-100%)
//! - Bits 7:0 = 0 (reserved)
//!
//! Writing a PWM value of 0 stops the fan (or sets it to minimum), while
//! 0xFF sets it to full speed. The write is fail-safe: any error reverts to
//! read-only mode with a loud diagnostic line.
//!
//! Since no DTS target exists on this hardware (Merom reports unknown temp),
//! the v1 policy is manual target RPM via shell command. Documented in
//! `docs/thermal.md`.

use crate::port::{inb, outb};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

// --- The digital thermal sensor -------------------------------------------

/// `IA32_THERM_STATUS`: the DTS readout, SDM Vol.4.
const IA32_THERM_STATUS: u32 = 0x19C;
/// `IA32_TEMPERATURE_TARGET`: bits 23:16 hold the TCC activation target.
const IA32_TEMPERATURE_TARGET: u32 = 0x1A2;
/// `IA32_THERM_STATUS` bit 31: Reading Valid (the digital readout is valid).
/// Intel SDM Vol.3B §14.5.2 / Vol.4 MSR table (IA32_THERM_STATUS, 19Ch).
const DTS_VALID: u64 = 1 << 31;
/// The digital readout field (bits 22:16): degrees below TCC activation.
const DTS_READOUT_MASK: u64 = 0x7F;

/// TCC activation target in C; 0 means unknown (the bar then shows `--`).
static TARGET_C: AtomicU8 = AtomicU8::new(0);
/// The DTS MSR answered at init; a later fault latches it off.
static DTS_PRESENT: AtomicBool = AtomicBool::new(false);

// --- The Apple SMC --------------------------------------------------------

/// The SMC's data port (Linux `applesmc`: `APPLESMC_DATA_PORT`).
const SMC_DATA: u16 = 0x300;
/// The SMC's command/status port (`APPLESMC_CMD_PORT`).
const SMC_CMD: u16 = 0x304;
/// The read-key command (`APPLESMC_READ_CMD`).
const SMC_READ: u8 = 0x10;
/// The write-key command (`APPLESMC_WRITE_CMD`).
#[allow(dead_code)] // Used in write_key() which is called by set_fan_pwm().
const SMC_WRITE: u8 = 0x11;
/// Status bit 0: the SMC has data waiting to be read.
const STATUS_AWAITING_DATA: u8 = 0x01;
/// Status bit 1: the SMC's input buffer is closed.
const STATUS_IB_CLOSED: u8 = 0x02;
/// Status bit 2: a command is in progress.
const STATUS_BUSY: u8 = 0x04;
/// Bound on every status wait. The SMC answers in microseconds; a stuck bus
/// must become "absent" instead of spinning forever.
const WAIT_SPINS: u32 = 50_000;
/// Bound on the trailing-byte flush (the SMC may have extra bytes after the
/// requested data; never trust a count we do not control).
const FLUSH_LIMIT: usize = 16;

/// The SMC answered at init; any later failure latches it off.
static SMC_PRESENT: AtomicBool = AtomicBool::new(false);

/// A short settle for the flush loop -- the kernel has no microsecond sleep,
/// and the flush only needs to let the SMC update its status bits.
fn delay() {
    for _ in 0..64 {
        core::hint::spin_loop();
    }
}

/// Read the SMC status port.
fn status() -> u8 {
    // SAFETY: 0x304 is the Apple SMC's command/status port (applesmc).
    unsafe { inb(SMC_CMD) }
}

/// Wait until `status & mask == value`, bounded.
fn wait_status(value: u8, mask: u8) -> bool {
    for _ in 0..WAIT_SPINS {
        if status() & mask == value {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

/// Bring the SMC state machine to "not busy"; the Apple driver issues a read
/// command to reset it when busy is stuck high.
fn sane() -> bool {
    if wait_status(0, STATUS_BUSY) {
        return true;
    }
    // SAFETY: 0x304 is the SMC's command port (applesmc).
    unsafe { outb(SMC_CMD, SMC_READ) };
    wait_status(0, STATUS_BUSY)
}

/// Write one byte to the SMC's data port with the driver's handshake.
fn send_byte(byte: u8) -> bool {
    if !wait_status(0, STATUS_IB_CLOSED) {
        return false;
    }
    // A separate read for BUSY after IB_CLOSED clears: the Apple driver
    // documents that consolidating the two may skip it.
    if !wait_status(STATUS_BUSY, STATUS_BUSY) {
        return false;
    }
    // SAFETY: 0x300 is the SMC's data port (applesmc).
    unsafe { outb(SMC_DATA, byte) };
    true
}

/// Read one SMC key into `out` (1..=32 bytes). False on any timeout; the
/// caller latches the SMC off instead of retrying forever.
fn read_key(key: [u8; 4], out: &mut [u8]) -> bool {
    if out.is_empty() || out.len() > 32 {
        return false;
    }
    if !sane() {
        return false;
    }
    if !wait_status(0, STATUS_IB_CLOSED) {
        return false;
    }
    // SAFETY: 0x304 is the SMC's command port (applesmc).
    unsafe { outb(SMC_CMD, SMC_READ) };
    for byte in key {
        if !send_byte(byte) {
            return false;
        }
    }
    if !send_byte(out.len() as u8) {
        return false;
    }
    for slot in out.iter_mut() {
        if !wait_status(
            STATUS_AWAITING_DATA | STATUS_BUSY,
            STATUS_AWAITING_DATA | STATUS_BUSY,
        ) {
            return false;
        }
        // SAFETY: 0x300 is the SMC's data port (applesmc).
        *slot = unsafe { inb(SMC_DATA) };
    }
    // Flush whatever trails the data (the length echo), then require the
    // command to have completed.
    for _ in 0..FLUSH_LIMIT {
        delay();
        if status() & STATUS_AWAITING_DATA == 0 {
            break;
        }
        // SAFETY: as above.
        let _ = unsafe { inb(SMC_DATA) };
    }
    wait_status(0, STATUS_BUSY)
}

/// Write one SMC key/value pair. Returns false on any timeout or protocol error.
/// The key is 4 bytes, the value is 1..=32 bytes. Fail-safe: errors are reported
/// but never panic; callers must check the result and revert.
#[allow(dead_code)] // Used by set_fan_pwm() for fan control.
fn write_key(key: [u8; 4], value: &[u8]) -> bool {
    if value.is_empty() || value.len() > 32 {
        return false;
    }
    if !sane() {
        return false;
    }
    if !wait_status(0, STATUS_IB_CLOSED) {
        return false;
    }
    // SAFETY: 0x304 is the SMC's command port (applesmc).
    unsafe { outb(SMC_CMD, SMC_WRITE) };
    for byte in key {
        if !send_byte(byte) {
            return false;
        }
    }
    if !send_byte(value.len() as u8) {
        return false;
    }
    for byte in value {
        if !send_byte(*byte) {
            return false;
        }
    }
    // Wait for command completion
    for _ in 0..FLUSH_LIMIT {
        delay();
        if status() & STATUS_AWAITING_DATA != 0 {
            // Read and discard the length echo byte
            // SAFETY: as above.
            let _ = unsafe { inb(SMC_DATA) };
        }
        if status() & STATUS_BUSY == 0 {
            return true;
        }
    }
    wait_status(0, STATUS_BUSY)
}

/// The fan tachometer in RPM, or `None` when the SMC did not answer.
fn fan_rpm() -> Option<u16> {
    if !SMC_PRESENT.load(Ordering::Relaxed) {
        return None;
    }
    let mut raw = [0u8; 2];
    if !read_key(*b"F0Ac", &mut raw) {
        SMC_PRESENT.store(false, Ordering::Relaxed);
        return None;
    }
    Some(mmpolicy::smc_fan_rpm(u16::from_be_bytes(raw)))
}

/// The absolute CPU temperature, or `None` when the DTS is absent, invalid
/// or has no known target.
fn celsius() -> Option<u8> {
    if !DTS_PRESENT.load(Ordering::Relaxed) {
        return None;
    }
    let Some(status) = crate::pstate::read_msr(IA32_THERM_STATUS) else {
        // A fault after a successful probe: latch off, never retry.
        DTS_PRESENT.store(false, Ordering::Relaxed);
        return None;
    };
    if status & DTS_VALID == 0 {
        return None;
    }
    let readout = ((status >> 16) & DTS_READOUT_MASK) as u8;
    let target = TARGET_C.load(Ordering::Relaxed);
    mmpolicy::dts_celsius(readout, if target == 0 { None } else { Some(target) })
}

/// One bar row's thermal reading: each field absent when its source did not
/// answer (`--` in the bar).
pub(crate) struct Sample {
    /// CPU temperature in C.
    pub(crate) temp_c: Option<u8>,
    /// Fan tachometer in RPM.
    pub(crate) fan_rpm: Option<u16>,
}

/// Sample both sources. Bounded and fail-soft: called from the timer path.
pub(crate) fn sample() -> Sample {
    Sample {
        temp_c: celsius(),
        fan_rpm: fan_rpm(),
    }
}

/// Probe both sources once at boot. The DTS probe needs the IDT armed (its
/// #GP is resumed by the guarded-window fixup), so this runs beside
/// [`crate::pstate::init`].
pub(crate) fn init() {
    // Read both raw MSRs up front so the diagnostic line can report them
    // even when one is absent/faulted (the operator reads this from the
    // boot-ring photo on real hardware, which has no serial).
    let therm_raw = crate::pstate::read_msr(IA32_THERM_STATUS);
    let target_raw = crate::pstate::read_msr(IA32_TEMPERATURE_TARGET);

    // Determine the TjMax we will use (and why).
    let target_from_msr = target_raw
        .map(|value| ((value >> 16) & 0xFF) as u8)
        .filter(|&target| mmpolicy::tjmax_valid(target));
    let (tjmax, _tjmax_source) = match target_from_msr {
        Some(target) => (target, "msr"),
        None if crate::cpu::id().merom() => (mmpolicy::MEROM_TJMAX_C, "merom-fallback"),
        None => (0, "unknown"),
    };

    let valid_bit = therm_raw.is_some_and(|v| (v & DTS_VALID) != 0);
    let readout = therm_raw.map(|v| ((v >> 16) & DTS_READOUT_MASK) as u8);

    // The one diagnostic line (boot-ring / photo evidence): raw values so the
    // operator's next photo shows exactly why `temp:` is `--` (valid bit?
    // readout? TjMax? a faulted MSR read?).
    match (therm_raw, target_raw) {
        (Some(t), Some(tgt)) => serial_println!(
            "thermal: 19C={t:#x} 1A2={tgt:#x} tjmax={tjmax} valid={valid_bit} readout={}",
            readout.unwrap_or(0)
        ),
        (Some(t), None) => serial_println!(
            "thermal: 19C={t:#x} 1A2=fault tjmax={tjmax} valid={valid_bit} readout={}",
            readout.unwrap_or(0)
        ),
        (None, Some(tgt)) => {
            serial_println!(
                "thermal: 19C=fault 1A2={tgt:#x} tjmax={tjmax} valid=false readout=fault"
            )
        }
        (None, None) => {
            serial_println!("thermal: 19C=fault 1A2=fault tjmax={tjmax} valid=false readout=fault")
        }
    }

    // Apply the DTS source.
    if therm_raw.is_some() {
        DTS_PRESENT.store(true, Ordering::Relaxed);
        match target_from_msr {
            Some(target) => {
                TARGET_C.store(target, Ordering::Relaxed);
                serial_println!("thermal: DTS target {target} C (IA32_TEMPERATURE_TARGET)");
            }
            None if crate::cpu::id().merom() => {
                // Merom (Core 2, 65 nm, family 6 model 15): IA32_TEMPERATURE_TARGET
                // is absent or reads zero/invalid, so fall back to the documented
                // TjMax = 100 C (Intel SDM Vol.3B §14.5.2; Linux coretemp driver).
                TARGET_C.store(mmpolicy::MEROM_TJMAX_C, Ordering::Relaxed);
                serial_println!(
                    "thermal: DTS target {} C (Merom TjMax fallback; IA32_TEMPERATURE_TARGET zero/invalid)",
                    mmpolicy::MEROM_TJMAX_C
                );
            }
            None => {
                // Non-Merom without a valid target: report unknown rather than
                // inventing a TjMax.
                serial_println!("thermal: DTS target unknown - CPU temperature not reported");
            }
        }
    } else {
        serial_println!("thermal: IA32_THERM_STATUS unavailable - CPU temperature not reported");
    }

    // The fan: one bounded probe of F0Ac. A timeout latches the SMC off, so
    // a machine without one pays this probe once and never again.
    // On success, mark SMC as writable (fail-safe starts in read-write mode).
    let mut raw = [0u8; 2];
    if read_key(*b"F0Ac", &mut raw) {
        SMC_PRESENT.store(true, Ordering::Relaxed);
        SMC_WRITABLE.store(true, Ordering::Relaxed);
        let rpm = mmpolicy::smc_fan_rpm(u16::from_be_bytes(raw));
        serial_println!(
            "thermal: Apple SMC fan {} rpm (ports {:#x}/{:#x})",
            rpm,
            SMC_DATA,
            SMC_CMD
        );
    } else {
        serial_println!("thermal: no Apple SMC fan answer - fan speed not reported");
    }
}

// --- Fan control (Issue #10) -----------------------------------------------

/// Flag indicating SMC is present and in read-write mode.
/// Set to false when any write operation fails, latched for the boot.
static SMC_WRITABLE: AtomicBool = AtomicBool::new(false);

/// Set the target fan PWM duty cycle (0x00 = minimum, 0xFF = full speed).
/// Fail-safe: any write error reverts to read-only mode and prints a loud line.
/// The PWM is written to F0Tg (fan 0 target PWM).
#[allow(dead_code)] // Will be called by shell's fan control commands.
pub fn set_fan_pwm(pwm: u8) -> bool {
    // First check: SMC must be present AND in read-write mode
    if !SMC_PRESENT.load(Ordering::Relaxed) {
        serial_println!("thermal: fan control refused - SMC not present");
        return false;
    }
    if !SMC_WRITABLE.load(Ordering::Relaxed) {
        serial_println!("thermal: fan control refused - SMC write protected");
        return false;
    }

    // Pack the PWM value: bits 15:8 = PWM duty, bits 7:0 = 0
    let raw: [u8; 2] = [pwm, 0];

    if !write_key(*b"F0Tg", &raw) {
        // Latch both flags to fail-safe state on any write error
        SMC_PRESENT.store(false, Ordering::Relaxed);
        SMC_WRITABLE.store(false, Ordering::Relaxed);
        serial_println!("thermal: SMC write to F0Tg failed - fan control disabled");
        return false;
    }

    serial_println!("thermal: fan PWM set to {}%", pwm as u32 * 100 / 255);
    true
}

/// Read current fan RPM from SMC (bounded, cached).
/// Returns None when SMC is absent or timed out.
#[allow(dead_code)] // Will be called by shell's fan status command.
pub fn current_fan_rpm() -> Option<u16> {
    fan_rpm()
}

/// Set fan to a target RPM. This converts RPM to approximately the right PWM.
/// For the MacBook2,1's fan: PWM = (target_rpm - min_rpm) / (max_rpm - min_rpm) * 255
/// where min_rpm ≈ 1000, max_rpm ≈ 6200 (based on operator's 2026-12-08 observation).
#[allow(dead_code)] // Will be called by shell's fan control commands.
pub fn set_fan_target_rpm(target_rpm: u16) -> bool {
    // Approximate min/max for the MacBook2,1 fan based on observations
    const MIN_RPM: u16 = 1000;
    const MAX_RPM: u16 = 6200;

    if !(MIN_RPM..=MAX_RPM).contains(&target_rpm) {
        serial_println!(
            "thermal: target RPM {} outside valid range {}-{}",
            target_rpm,
            MIN_RPM,
            MAX_RPM
        );
        return false;
    }

    // Convert RPM to PWM
    let range = MAX_RPM - MIN_RPM;
    let pwm = (((target_rpm as u32 - MIN_RPM as u32) * 255) / range as u32) as u8;

    set_fan_pwm(pwm)
}
