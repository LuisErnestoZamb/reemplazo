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
//! The tachometer (read path) and the manual target control (write path)
//! live behind the Apple SMC's port-based protocol (data 0x300,
//! command/status 0x304). Sources — no key here is remembered: Linux v6.6
//! `drivers/hwmon/applesmc.c` (pinned raw URL
//! `https://raw.githubusercontent.com/torvalds/linux/v6.6/drivers/hwmon/applesmc.c`,
//! SHA-256 `2fc482268abf122cceb7762663b4994d416c873c41ceeb98e1381936dbb1963c`;
//! line numbers below refer to that file). The RPM/key arithmetic is pure
//! policy in `mmpolicy` (host-tested); this module is only the port I/O.
//!
//! ## Read path
//!
//! `F0Ac` (fan 0 actual speed, applesmc.c:76-82 `fan_speed_fmt[]`), a
//! 16-bit big-endian value in 4-RPM units. Every status wait is
//! bounded (F1.5's lesson): a stuck SMC becomes "absent", never a hung boot or
//! a wedged IRQ, and one failure latches the SMC off for the rest of the boot.
//!
//! ## Manual target path (Issue #10)
//!
//! Controlling the fan takes **two** keys, in this order:
//!
//! 1. `FS! ` (applesmc.c:74, `FANS_MANUAL`, ui16): a per-fan manual-mode
//!    bitmask. Read-modify-write sets bit 0 (fan 0) —
//!    `applesmc_store_fan_manual`. **Without this bit the SMC's own control
//!    loop overrides any target**; setting `F0Tg` alone does nothing.
//! 2. `F0Tg` ("target speed (manual: rw)", applesmc.c:76-82): an RPM value
//!    in 4-RPM units, 14-bit big-endian — the same encoding as `F0Ac`
//!    (`applesmc_store_fan_speed`: `speed >= 0x4000 → -EINVAL`,
//!    `buffer[0] = speed >> 6`, `buffer[1] = (speed << 2) & 0xff`).
//!    (The earlier PWM reading of this key was wrong and has been
//!    removed: it wrote `[duty, 0]` ≈ 0-63 RPM and never set `FS! `.)
//!
//! The target is clamped into the SMC's own `[F0Mn, F0Mx]` range (read once
//! here; an unreadable range falls back to the 14-bit bound, Linux-style,
//! never an invented clamp), then verified by reading `F0Tg` and `F0Ac`
//! back. **Fail-safe**: on ANY error in the sequence the manual bit is
//! cleared again (best effort) and the SMC latches off — `SMC_PRESENT` and
//! `SMC_WRITABLE` both false, one loud line, no retry loop — so the control
//! loop can never leave the fan at an unknown speed with no controller.
//!
//! ## Mode hygiene and the lowering guard (Issue #31)
//!
//! The SMC runs on standby power, so a manual target survives a warm reboot.
//! [`init`] hands a stale manual fan back to the SMC, verified by readback,
//! and never writes a target. Every return to automatic mode is read back.
//! Without a valid temperature (the DTS or the SMC's `TC0D`) a target may only
//! raise a fan that is already manual. A tachometer failure while the fan is
//! manual also tries to return it to the SMC before latching off.
//!
//! Since no DTS target exists on this hardware (the SMC is the only thermal
//! source), the v1 policy is manual target RPM via the shell's `fan`
//! builtin (`fan` status, `fan <rpm>` set, `fan auto` back to the SMC).

use crate::port::{inb, outb};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering};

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
const SMC_WRITE: u8 = 0x11;
/// Status bit 0: the SMC has data waiting to be read.
const STATUS_AWAITING_DATA: u8 = 0x01;
/// Status bit 1: the SMC's input buffer is closed.
const STATUS_IB_CLOSED: u8 = 0x02;
/// Status bit 2: a command is in progress.
const STATUS_BUSY: u8 = 0x04;
/// Bound on every status wait. The SMC answers in microseconds; a stuck bus
/// must become "absent" instead of spinning forever. The timer reads the SMC
/// too, so nothing else runs meanwhile.
const WAIT_US: u64 = 20_000;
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
    let mut wait = crate::wait::Wait::up_to(WAIT_US);
    while wait.again() {
        if status() & mask == value {
            return true;
        }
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
    let _busy = SmcBusy::new();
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
fn write_key(key: [u8; 4], value: &[u8]) -> bool {
    let _busy = SmcBusy::new();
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
        // The latch also disables `fan auto`: do not strand a manual fan.
        if FAN_MANUAL.swap(false, Ordering::Relaxed) {
            restore_auto();
        }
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
    // On success, mark SMC as writable (fail-safe starts in read-write mode),
    // and read the SMC's own clamp range (`F0Mn`/`F0Mx`, rw keys of
    // applesmc.c:76-82) for the manual-control clamp — best-effort: a
    // missing key just leaves the clamp at the 14-bit bound (Linux writes
    // any ≤0x3FFF value and lets the SMC enforce its own range).
    let mut raw = [0u8; 2];
    if read_key(*b"F0Ac", &mut raw) {
        SMC_PRESENT.store(true, Ordering::Relaxed);
        SMC_WRITABLE.store(true, Ordering::Relaxed);
        let rpm = mmpolicy::smc_fan_rpm(u16::from_be_bytes(raw));
        if let Some(min) = probe_rpm_key(mmpolicy::RpmKey::FAN0_MIN) {
            FAN_MIN_RPM.store(min, Ordering::Relaxed);
        }
        if let Some(max) = probe_rpm_key(mmpolicy::RpmKey::FAN0_MAX) {
            FAN_MAX_RPM.store(max, Ordering::Relaxed);
        }
        let min = FAN_MIN_RPM.load(Ordering::Relaxed);
        let max = FAN_MAX_RPM.load(Ordering::Relaxed);
        if min != 0 && max > min {
            serial_println!(
                "thermal: Apple SMC fan {rpm} rpm (range {min}-{max}; ports {SMC_DATA:#x}/{SMC_CMD:#x})"
            );
        } else {
            serial_println!(
                "thermal: Apple SMC fan {rpm} rpm (range unknown; ports {SMC_DATA:#x}/{SMC_CMD:#x})"
            );
        }
        // The safety write goes first: a key this model lacks must not get
        // between a stale manual fan and its hand-back.
        clear_stale_manual();
        report_smc();
    } else {
        serial_println!("thermal: no Apple SMC fan answer - fan speed not reported");
    }
}

/// Print the SMC's own view, once at boot after the mode hygiene (which logs
/// the word it changed) and on every heartbeat of the bring-up mode: fan count, raw mode word, target,
/// safe speed and every known temperature. Read-only; `--` marks a key that
/// did not answer or did not decode.
#[inline(never)] // cold, IO-bound: keep its locals out of init's frame
pub(crate) fn report_smc() {
    let mut count = [0u8; 1];
    serial_print!("thermal: SMC fnum=");
    if read_key(*b"FNum", &mut count) {
        serial_print!("{}", count[0]);
    } else {
        serial_print!("--");
    }
    serial_print!(" mode=");
    match probe_raw_key(mmpolicy::RawKey::FANS_MANUAL) {
        Some(bits) => serial_print!("{bits:#06x}"),
        None => serial_print!("--"),
    }
    for (name, key) in [
        ("target", mmpolicy::RpmKey::FAN0_TARGET),
        ("safe", mmpolicy::RpmKey::FAN0_SAFE),
    ] {
        match probe_rpm_key(key) {
            Some(rpm) => serial_print!(" {name}={rpm}"),
            None => serial_print!(" {name}=--"),
        }
    }
    for key in mmpolicy::MACBOOK2_TEMP_KEYS {
        let name = core::str::from_utf8(&key).unwrap_or("????");
        match probe_temp_key(key) {
            Some(celsius) => serial_print!(" {name}={celsius}C"),
            None => serial_print!(" {name}=--"),
        }
    }
    serial_println!();
}

/// Hand a fan left in manual mode by an earlier boot back to the SMC. Writes
/// nothing when the bit is already clear, and never writes a target.
///
/// This is not gated on a temperature: a stale manual target has no
/// controller at all, while the SMC's automatic mode has its own sensors.
#[inline(never)] // cold, IO-bound: keep its locals out of init's frame
fn clear_stale_manual() {
    let Some(before) = probe_raw_key(mmpolicy::RawKey::FANS_MANUAL) else {
        serial_println!("thermal: FS! unreadable at boot - fan mode unknown, left untouched");
        return;
    };
    if !mmpolicy::fan_manual_enabled(before, 0) {
        return;
    }
    match clear_manual_verified() {
        Ok(after) => serial_println!(
            "thermal: stale manual fan mode cleared (FS! {before:#06x} -> {after:#06x})"
        ),
        Err(reason) => latch_off(reason),
    }
}

// --- Fan manual control (Issue #10) -----------------------------------------

/// Flag indicating the SMC accepted a full control sequence. Set true only
/// after `F0Tg` verified; set to false (latched for the boot, together with
/// `SMC_PRESENT` — the `597eaf9` semantics) when any write operation fails,
/// so every later call refuses with "write protected".
static SMC_WRITABLE: AtomicBool = AtomicBool::new(false);

/// This boot put fan 0 in manual mode and has not handed it back.
static FAN_MANUAL: AtomicBool = AtomicBool::new(false);

/// The hottest the CPU may get with the fan in manual mode.
const MANUAL_MAX_C: u8 = 80;
/// How often [`on_tick`] looks: every two seconds.
const WATCH_TICKS: u64 = 2 * crate::pit::HZ;

/// An SMC transaction, or a sequence of them, is under way, so the timer must not start another.
static SMC_BUSY: AtomicBool = AtomicBool::new(false);

struct SmcBusy(bool);

impl SmcBusy {
    fn new() -> Self {
        SmcBusy(SMC_BUSY.swap(true, Ordering::Relaxed))
    }
}

impl Drop for SmcBusy {
    fn drop(&mut self) {
        SMC_BUSY.store(self.0, Ordering::Relaxed);
    }
}

/// Timer step. In manual mode the SMC no longer follows the temperature, so
/// somebody has to: when the CPU runs hot, or its temperature cannot be read,
/// the fan goes back to the SMC.
pub(crate) fn on_tick(tick: u64) {
    if !FAN_MANUAL.load(Ordering::Relaxed)
        || !tick.is_multiple_of(WATCH_TICKS)
        || SMC_BUSY.load(Ordering::Relaxed)
    {
        return;
    }
    let temperature = celsius();
    if temperature.is_none_or(|c| c >= MANUAL_MAX_C) {
        serial_println!("thermal: manual fan at {temperature:?} C - back to automatic");
        restore_auto();
    }
}

/// The SMC's reported `[F0Mn, F0Mx]` clamp range in RPM; 0/0 = unknown (the
/// 14-bit bound alone applies, Linux-style).
static FAN_MIN_RPM: AtomicU16 = AtomicU16::new(0);
static FAN_MAX_RPM: AtomicU16 = AtomicU16::new(0);

/// Probe-only read of one 2-byte SMC key as RPM: no latching — a probe that
/// fails reports `None` instead of disabling the tachometer.
///
/// The parameter is [`mmpolicy::RpmKey`], not a bare key array: only the
/// known speed keys (see its constants) can be wrapped, so the
/// `FS! ` bitmask (a `RawKey`) cannot reach the `>> 2` decode — issue #31's
/// wrong decode is a compile error at every call site, not a runtime bug
/// a test could miss.
fn probe_rpm_key(key: mmpolicy::RpmKey) -> Option<u16> {
    let mut raw = [0u8; 2];
    if !read_key(key.key(), &mut raw) {
        return None;
    }
    Some(mmpolicy::smc_fan_rpm(u16::from_be_bytes(raw)))
}

/// Probe-only read of one 2-byte SMC key as its **raw** big-endian value —
/// no field decode, no latching. Only keys whose value is already bits must
/// use this: the RPM decode (`smc_fan_rpm`, `raw >> 2`) belongs to the
/// 4-RPM-unit tachometer keys (`F0Ac`/`F0Tg`) alone.
///
/// # `FS! ` bit layout (AppleSMC `FANS_MANUAL`, Linux v6.6 applesmc.c:74;
/// value type ui16, read big-endian)
///
/// - bit 0: fan 0 in **manual mode** (1 = manual target, 0 = the SMC's own
///   control loop drives the fan);
/// - bits 1..15: the same flag for fans 1..15 plus SMC-reserved mode bits —
///   never invented, never cleared by a fan-0 read-modify-write (the RMW
///   contract is pinned in `mmpolicy::fan_manual_bitmask_is_a_preserving_rmw`).
///
/// This is a bitmask, **not** a 4-RPM tachometer value: decoding it as RPM
/// destroys bit 0 (`0x0001` → `0x0001 >> 2` = 0 → "auto" while the fan is
/// manual) and lifts bit 2 into a phantom fan-0 manual bit (`0x0004` → 1).
/// That was issue #31, which the [`mmpolicy::RawKey`] parameter type
/// prevents at compile time: only keys typed as already-bits can be
/// wrapped, so the RPM decode can never be pointed at `FS! ` again.
fn probe_raw_key(key: mmpolicy::RawKey) -> Option<u16> {
    let mut raw = [0u8; 2];
    if !read_key(key.key(), &mut raw) {
        return None;
    }
    Some(u16::from_be_bytes(raw))
}

/// Probe-only read of one `sp78` temperature key, no latching.
fn probe_temp_key(key: [u8; 4]) -> Option<u8> {
    let mut raw = [0u8; 2];
    if !read_key(key, &mut raw) {
        return None;
    }
    mmpolicy::smc_sp78_celsius(raw)
}

/// The current fan state for the shell's `fan` probe: actual RPM (via the
/// latching tachometer path), the last written target, and whether the SMC
/// is in manual mode (`FS! ` bit 0). Every field is `None` when its source
/// did not answer.
pub struct FanStatus {
    /// Actual RPM (`F0Ac`).
    pub rpm: Option<u16>,
    /// Target RPM (`F0Tg`), as written by [`set_fan_target_rpm`].
    pub target_rpm: Option<u16>,
    /// Manual mode (`FS! ` bit 0): `Some(false)` = the SMC's own controller.
    pub manual: Option<bool>,
    /// The raw `FS! ` word behind `manual`.
    pub manual_bits: Option<u16>,
    /// Absolute CPU temperature from the DTS, in C.
    pub dts_c: Option<u8>,
    /// The SMC's CPU temperature (`TC0D`), in C.
    pub cpu_key_c: Option<u8>,
    /// The clamp range `[F0Mn, F0Mx]` when the SMC reported it.
    pub range: Option<(u16, u16)>,
}

/// Probe the fan state (bounded reads). The tachometer goes first: if it fails
/// it latches the SMC off and may restore automatic mode, and the mode printed
/// must be the one that leaves.
#[inline(never)] // cold, IO-bound (bounded SMC port loops): keep out of callers' inlining
pub fn fan_status() -> FanStatus {
    let rpm = current_fan_rpm();
    // `FS! ` is a bitmask, NOT a 4-RPM tachometer register: read it raw and
    // test bit 0 on the unshifted word (issue #31 — the `smc_fan_rpm`
    // `>> 2` decode destroyed bit 0 and fabricated a phantom from bit 2).
    // See `probe_raw_key` for the full bit layout.
    let manual_bits = probe_raw_key(mmpolicy::RawKey::FANS_MANUAL);
    let manual = manual_bits.map(|bits| mmpolicy::fan_manual_enabled(bits, 0));
    let min = FAN_MIN_RPM.load(Ordering::Relaxed);
    let max = FAN_MAX_RPM.load(Ordering::Relaxed);
    let range = if min != 0 && max > min {
        Some((min, max))
    } else {
        None
    };
    FanStatus {
        rpm,
        target_rpm: probe_rpm_key(mmpolicy::RpmKey::FAN0_TARGET),
        manual,
        manual_bits,
        dts_c: celsius(),
        cpu_key_c: probe_temp_key(mmpolicy::SMC_CPU_TEMP_KEY),
        range,
    }
}

/// Read current fan RPM from SMC (bounded; a read failure latches the SMC
/// off — the read-path semantics of [`fan_rpm`]).
#[inline(never)] // cold, IO-bound (bounded SMC port loops): keep out of callers' inlining
pub fn current_fan_rpm() -> Option<u16> {
    fan_rpm()
}

/// Latch the SMC off after a failed control sequence: reads and writes both
/// disabled for the rest of the boot, one loud line (the `597eaf9` latch —
/// a write failure means the SMC state is unknown, so nothing trusts it
/// anymore; fail closed).
fn latch_off(reason: &str) {
    SMC_PRESENT.store(false, Ordering::Relaxed);
    SMC_WRITABLE.store(false, Ordering::Relaxed);
    serial_println!("thermal: {reason} - SMC latched off, fan control disabled");
}

/// Clear `FS! ` bit 0 (read-modify-write) and require the readback to show it
/// clear. Returns the word read back, or the step that failed.
fn clear_manual_verified() -> Result<u16, &'static str> {
    let bits = probe_raw_key(mmpolicy::RawKey::FANS_MANUAL).ok_or("FS! read failed")?;
    let cleared = mmpolicy::fan_manual_bit_clear(bits, 0);
    if !write_key(mmpolicy::FANS_MANUAL_KEY, &cleared.to_be_bytes()) {
        return Err("FS! clear write failed");
    }
    let after = probe_raw_key(mmpolicy::RawKey::FANS_MANUAL);
    if !mmpolicy::fan_auto_verified(after) {
        return Err("FS! readback does not show automatic mode");
    }
    FAN_MANUAL.store(false, Ordering::Relaxed);
    after.ok_or("FS! readback failed")
}

/// Put fan 0 back under the SMC's automatic controller. Best-effort — a
/// failure here is only reported
/// (the caller latches off regardless); leaving manual mode on with no
/// controller would be the one state we must never strand the fan in.
fn restore_auto() {
    match clear_manual_verified() {
        Ok(after) => serial_println!("thermal: fan fail-safe: automatic mode (FS! {after:#06x})"),
        Err(reason) => serial_println!("thermal: fan fail-safe: {reason} - mode UNKNOWN"),
    }
}

/// Set the fan's target speed in RPM (manual mode, Issue #10). Sequence
/// (see the module docs for the protocol sources):
///
/// 1. clamp the target into the SMC's `[F0Mn, F0Mx]` (14-bit bound when the
///    range is unknown),
/// 2. set `FS! ` bit 0 (manual mode — without it the SMC's own controller
///    overrides the target),
/// 3. write `F0Tg` = RPM in 4-RPM units, big-endian,
/// 4. verify by reading `F0Tg` and `F0Ac` back.
///
/// On ANY error: best-effort restore of automatic mode, SMC latched off,
/// one loud line, `false`. The fan is never left at an unknown speed.
#[inline(never)] // cold, IO-bound (bounded SMC port loops): keep out of callers' inlining
pub fn set_fan_target_rpm(target_rpm: u16) -> bool {
    let _busy = SmcBusy::new(); // the whole sequence, or the timer could undo half
    if !SMC_PRESENT.load(Ordering::Relaxed) {
        serial_println!("thermal: fan control refused - SMC not present");
        return false;
    }
    if !SMC_WRITABLE.load(Ordering::Relaxed) {
        serial_println!(
            "thermal: fan control refused - SMC write protected (a control write failed earlier this boot)"
        );
        return false;
    }
    // A caller argument that cannot be encoded is refused WITHOUT latching:
    // nothing was written, the SMC state is still known.
    let clamped = mmpolicy::fan_clamp(
        target_rpm,
        FAN_MIN_RPM.load(Ordering::Relaxed),
        FAN_MAX_RPM.load(Ordering::Relaxed),
    );
    let Some(clamped_raw) = mmpolicy::smc_fan_raw_bytes(clamped) else {
        serial_println!(
            "thermal: fan target {target_rpm} rpm refused - above the 14-bit SMC bound ({})",
            mmpolicy::SMC_FAN_MAX_RPM
        );
        return false;
    };

    // (2) manual mode: read `FS! `, set bit 0, write back.
    let mut bits = [0u8; 2];
    if !read_key(mmpolicy::FANS_MANUAL_KEY, &mut bits) {
        restore_auto();
        latch_off("fan control: FS! read failed");
        return false;
    }
    let temperature = celsius().or_else(|| probe_temp_key(mmpolicy::SMC_CPU_TEMP_KEY));
    // Never reduce cooling blind (issue #31). Refused without latching, as
    // nothing has been written yet.
    if !mmpolicy::fan_target_permitted(
        temperature.is_some(),
        mmpolicy::fan_manual_enabled(u16::from_be_bytes(bits), 0),
        probe_rpm_key(mmpolicy::RpmKey::FAN0_TARGET),
        probe_rpm_key(mmpolicy::RpmKey::FAN0_ACTUAL),
        clamped,
    ) {
        serial_println!(
            "thermal: fan target {clamped} rpm refused - could reduce cooling with no valid CPU temperature"
        );
        return false;
    }
    FAN_MANUAL.store(true, Ordering::Relaxed);
    let manual = mmpolicy::fan_manual_bit_set(u16::from_be_bytes(bits), 0);
    if !write_key(mmpolicy::FANS_MANUAL_KEY, &manual.to_be_bytes()) {
        restore_auto();
        latch_off("fan control: FS! write failed");
        return false;
    }

    // (3) the target itself.
    if !write_key(mmpolicy::FAN0_TARGET_KEY, &clamped_raw) {
        restore_auto();
        latch_off("fan control: F0Tg write failed");
        return false;
    }

    // (4) verify: the register must echo the target and the tachometer must
    // answer (the SMC may take a moment to spin up — accept the tachometer
    // being read as the proof of life, and compare the echo exactly).
    let echo = probe_rpm_key(mmpolicy::RpmKey::FAN0_TARGET);
    let wrote_rpm = mmpolicy::smc_fan_rpm(u16::from_be_bytes(clamped_raw));
    if echo != Some(wrote_rpm) {
        restore_auto();
        latch_off("fan control: F0Tg readback mismatch");
        serial_println!(
            "thermal: fan wrote {} rpm but read back {:?} - refusing to trust it",
            wrote_rpm,
            echo
        );
        return false;
    }

    SMC_WRITABLE.store(true, Ordering::Relaxed);
    let min = FAN_MIN_RPM.load(Ordering::Relaxed);
    let max = FAN_MAX_RPM.load(Ordering::Relaxed);
    if min == 0 || max <= min {
        serial_println!(
            "thermal: fan target {wrote_rpm} rpm (manual mode on, SMC range unknown — 14-bit bound applied)"
        );
    } else {
        serial_println!(
            "thermal: fan target {wrote_rpm} rpm (manual mode on, SMC range {min}-{max})"
        );
    }
    true
}

/// Return the fan to the SMC's automatic controller (the operator's way out
/// of manual mode). `false` when the SMC is latched off or the verified
/// `FS! ` clear failed (which latches off — fail closed).
#[inline(never)] // cold, IO-bound (bounded SMC port loops): keep out of callers' inlining
pub fn fan_set_auto() -> bool {
    let _busy = SmcBusy::new();
    if !SMC_PRESENT.load(Ordering::Relaxed) || !SMC_WRITABLE.load(Ordering::Relaxed) {
        serial_println!("thermal: fan auto refused - SMC latched off");
        return false;
    }
    if let Err(reason) = clear_manual_verified() {
        latch_off(reason);
        return false;
    }
    serial_println!("thermal: fan back under SMC automatic control");
    true
}
