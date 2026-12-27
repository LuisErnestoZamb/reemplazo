//! What a driver may do in its device's PCI configuration space, and what the
//! base addresses there mean.

/// The command register, with the status in the upper half.
pub const COMMAND: u8 = 0x04;
pub const MEMORY_SPACE: u32 = 1 << 1;
pub const BUS_MASTER: u32 = 1 << 2;
pub const INTERRUPT_OFF: u32 = 1 << 10;

/// Writing a 1 to a status bit clears it, so the kernel's own changes to the
/// command leave that half at 0.
const COMMAND_HALF: u32 = 0xFFFF;

/// The register at `offset`, if there is one.
pub fn readable(offset: u32) -> Option<u8> {
    u8::try_from(offset).ok().filter(|at| at.is_multiple_of(4))
}

/// The same for writing. The base addresses, the ROM's among them, say where in
/// memory the device answers: with a wrong one it would answer for the RAM.
pub fn writable(offset: u32) -> Option<u8> {
    readable(offset).filter(|at| !matches!(at, 0x10..=0x27 | 0x30))
}

/// The command of a device that must not touch the memory or interrupt.
pub fn silent(command: u32) -> u32 {
    command & COMMAND_HALF & !BUS_MASTER | INTERRUPT_OFF
}

/// `command` with these bits on.
pub fn with(command: u32, bits: u32) -> u32 {
    command & COMMAND_HALF | bits
}

/// `command` with these bits off.
pub fn without(command: u32, bits: u32) -> u32 {
    command & COMMAND_HALF & !bits
}

/// The interrupt line that the firmware wired the device to, if a driver may
/// have it. The timer, the keyboard, the cascade, the clock and the FPU have
/// theirs, and 255 is none.
pub fn interrupt_line(register: u32) -> Option<u8> {
    let line = register as u8;
    matches!(line, 3..=7 | 9..=12 | 14 | 15).then_some(line)
}

/// Registers in memory: where, and how many bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    pub address: u64,
    pub len: u64,
}

/// Does this base address take the next one too, as its upper half?
pub fn is_wide(low: u32) -> bool {
    low & 1 == 0 && low >> 1 & 3 == 2
}

/// What a base address stands for. `low` and `high` are what it holds, and
/// `low_mask` and `high_mask` what it holds after writing ones; for one of 32
/// bits, `high` and `high_mask` are not looked at. `None` for one that is
/// empty, for ports, and for one that the kernel cannot reach.
pub fn bar(low: u32, high: u32, low_mask: u32, high_mask: u32) -> Option<Bar> {
    const FLAGS: u32 = 0xF;
    const LOW_MEMORY: u64 = 1 << 20;
    const REACH: u64 = 1 << 32;
    if low & 1 != 0 || low_mask & !FLAGS == 0 && !is_wide(low) {
        return None;
    }
    let join = |low: u32, high: u32| u64::from(high) << 32 | u64::from(low & !FLAGS);
    let (address, mask) = if is_wide(low) {
        (join(low, high), join(low_mask, high_mask))
    } else {
        (join(low, 0), join(low_mask, u32::MAX))
    };
    if mask == 0 {
        return None;
    }
    let len = mask.wrapping_neg();
    let end = address.checked_add(len)?;
    let sound = len.is_power_of_two() && len >= 16 && address.is_multiple_of(len);
    (sound && address >= LOW_MEMORY && end <= REACH).then_some(Bar { address, len })
}
