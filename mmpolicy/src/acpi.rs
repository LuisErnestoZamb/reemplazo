//! How a computer is turned off, as its firmware's DSDT says it. This is the
//! pure part; `kernel/src/power.rs` finds the tables and writes the registers.

/// `SLP_EN` of a PM1 control register: go to the state in `SLP_TYP` now.
const SLP_EN: u16 = 1 << 13;
const SLP_TYP_SHIFT: u16 = 10;
/// `SLP_TYP` has three bits.
const SLP_TYP_MAX: u8 = 7;

const NAME_OP: u8 = 0x08;
const PACKAGE_OP: u8 = 0x12;

/// What the PM1a and PM1b control registers take as `SLP_TYP` for S5, the
/// state of a computer that is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoftOff {
    pub a: u8,
    pub b: u8,
}

impl SoftOff {
    /// From `Name (_S5_, Package () { a, b, … })` in the AML of a DSDT. `None`
    /// when it is not there in exactly this shape, with plain numbers.
    pub fn find(aml: &[u8]) -> Option<Self> {
        aml.windows(4)
            .enumerate()
            .filter(|(_, name)| name == b"_S5_")
            .find_map(|(at, _)| {
                let named = matches!(aml[..at], [.., NAME_OP] | [.., NAME_OP, b'\\']);
                named.then(|| Self::package(&aml[at + 4..]))?
            })
    }

    fn package(aml: &[u8]) -> Option<Self> {
        let (&PACKAGE_OP, rest) = aml.split_first()? else {
            return None;
        };
        // The length counts itself. Its two high bits say how many bytes follow
        // the first one.
        let lead = *rest.first()?;
        let more = usize::from(lead >> 6);
        let length = match more {
            0 => usize::from(lead & 0x3F),
            _ => {
                rest.get(1..=more)?
                    .iter()
                    .rev()
                    .fold(0, |high, byte| high << 8 | usize::from(*byte))
                    << 4
                    | usize::from(lead & 0x0F)
            }
        };
        let (&count, items) = rest.get(1 + more..length)?.split_first()?;
        if count < 2 {
            return None;
        }
        let (a, items) = sleep_type(items)?;
        let (b, _) = sleep_type(items)?;
        Some(SoftOff { a, b })
    }
}

/// The number at the start of `items`, and what comes after it.
fn sleep_type(items: &[u8]) -> Option<(u8, &[u8])> {
    let (value, rest) = match items {
        [value @ (0 | 1), rest @ ..] => (*value, rest),
        [0x0A, value, rest @ ..] => (*value, rest),
        [0x0B, value, 0, rest @ ..] => (*value, rest),
        [0x0C, value, 0, 0, 0, rest @ ..] => (*value, rest),
        _ => return None,
    };
    (value <= SLP_TYP_MAX).then_some((value, rest))
}

/// What to write in a PM1 control register that reads `now`, to go to the state
/// `sleep_type`. Its other bits stay.
pub const fn sleep_command(now: u16, sleep_type: u8) -> u16 {
    let kept = now & !(SLP_EN | (SLP_TYP_MAX as u16) << SLP_TYP_SHIFT);
    kept | (sleep_type as u16) << SLP_TYP_SHIFT | SLP_EN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_is_read_in_every_encoding() {
        // QEMU's: four times zero.
        let qemu = b"\x10\x08_S5_\x12\x06\x04\x00\x00\x00\x00rest";
        assert_eq!(SoftOff::find(qemu), Some(SoftOff { a: 0, b: 0 }));
        let bytes = b"\x08\\_S5_\x12\x08\x04\x0A\x07\x0A\x05\x00\x00";
        assert_eq!(SoftOff::find(bytes), Some(SoftOff { a: 7, b: 5 }));
        // The length in two bytes: 0x0B = 0xB | 0 << 4.
        let long = b"\x08_S5_\x12\x4B\x00\x02\x0B\x06\x00\x0C\x01\x00\x00\x00";
        assert_eq!(SoftOff::find(long), Some(SoftOff { a: 6, b: 1 }));
    }

    #[test]
    fn anything_else_is_refused() {
        for aml in [
            &b""[..],
            b"_S5_",
            b"\x08_S5_",
            b"\x08_S5_\x12",
            // Not a name that is being defined.
            b"\x00_S5_\x12\x06\x04\x00\x00\x00\x00",
            // A method, a short package, one that is cut, and a value too large.
            b"\x08_S5_\x14\x06\x04\x00\x00\x00\x00",
            b"\x08_S5_\x12\x03\x01\x00",
            b"\x08_S5_\x12\x06\x04\x00",
            b"\x08_S5_\x12\x08\x04\x0A\x08\x0A\x05\x00\x00",
            // The second number is after the end of the package.
            b"\x08_S5_\x12\x03\x02\x01\x01\x01",
            // A name in place of a number.
            b"\x08_S5_\x12\x08\x04ABCD\x00",
        ] {
            assert_eq!(SoftOff::find(aml), None, "{aml:x?}");
        }
        // The first one that can be read counts.
        let two = b"\x00_S5_\x12\x04\x02\x01\x01\x08_S5_\x12\x04\x02\x01\x00";
        assert_eq!(SoftOff::find(two), Some(SoftOff { a: 1, b: 0 }));
    }

    #[test]
    fn the_command_changes_only_the_sleep_bits() {
        assert_eq!(sleep_command(0x0001, 0), 0x2001);
        assert_eq!(sleep_command(0xFFFF, 0), 0xE3FF);
        assert_eq!(sleep_command(0x0401, 7), 0x3C01);
    }
}
