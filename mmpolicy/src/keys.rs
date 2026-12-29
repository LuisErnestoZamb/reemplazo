//! The key codes of a held Ctrl or Shift, for `key_read` (30) and
//! `gfx_event_read` (40): what a program selects, copies and pastes with.

/// Code of Shift with [`Motion::Up`]; the others follow in their order. The
/// same keys without Shift are eight codes before.
pub const SELECT_BASE: i64 = 0x88;

/// A key that moves the caret, in the order of the codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

/// The code of a letter while Ctrl is held: Ctrl+A is 1 and Ctrl+Z is 26, as on
/// every terminal, so Ctrl+H is also Backspace, Ctrl+I Tab and Ctrl+M Enter.
/// `None` for what is not a letter: Ctrl changes nothing there.
pub fn control(letter: char) -> Option<u8> {
    let letter = u8::try_from(letter).ok()?;
    letter.is_ascii_alphabetic().then_some(letter & 0x1F)
}

/// The code of a motion while Shift is held.
pub fn select(motion: Motion) -> i64 {
    SELECT_BASE + motion as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_makes_a_control_code_of_letters_alone() {
        // Caps Lock changes nothing.
        for (letter, code) in [('a', 1), ('C', 3), ('c', 3), ('v', 0x16), ('x', 0x18)] {
            assert_eq!(control(letter), Some(code));
        }
        assert_eq!(control('z'), Some(26));
        for other in ['1', ' ', '[', '@', '`', '{', 'ñ', '\u{1}'] {
            assert_eq!(control(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_selecting_key_has_a_code_of_its_own() {
        assert_eq!(select(Motion::Up), 0x88);
        assert_eq!(select(Motion::Right), 0x8B);
        assert_eq!(select(Motion::PageDown), 0x8F);
    }
}
