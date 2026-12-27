//! Special keys (issue #33): what a keyboard's printed symbols mean.
//!
//! A laptop keyboard usually sends plain `F1`..`F12` for keys printed with a
//! sun or a loudspeaker; the meaning is host policy, per model. This module
//! holds that policy as one table per known model and rewrites the boot
//! report **before** [`Translator`](crate::Translator) sees it, so the rest
//! of the system only meets ordinary keys or a [`MediaKey`].
//!
//! A keyboard with no table is passed through byte for byte.
//!
//! Source for the Apple table: Linux `drivers/hid/hid-apple.c`
//! (`powerbook_fn_keys`, used for the Geyser 4 keyboards `05ac:021a..021c`),
//! and the report descriptor read from the MacBook2,1 on 2026-12-23, whose
//! last byte is Apple's vendor usage `FF:03` — the Fn key.

use crate::BOOT_REPORT_LEN;

/// An action a special key asks for, whatever keyboard it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    BrightnessDown,
    BrightnessUp,
    Eject,
    Mute,
    VolumeDown,
    VolumeUp,
}

/// What one key means in one Fn state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    /// An ordinary key: this keyboard-page usage goes to the translator.
    Key(u8),
    /// An action; no keystroke is delivered.
    Media(MediaKey),
}

/// One key whose meaning depends on Fn.
struct Row {
    usage: u8,
    alone: Meaning,
    with_fn: Meaning,
}

const fn media(usage: u8, key: MediaKey) -> Row {
    Row {
        usage,
        alone: Meaning::Media(key),
        with_fn: Meaning::Key(usage),
    }
}

const fn navigation(usage: u8, with_fn: u8) -> Row {
    Row {
        usage,
        alone: Meaning::Key(usage),
        with_fn: Meaning::Key(with_fn),
    }
}

/// Every table has at most this many rows ([`SpecialKeys::held`]'s size).
const MAX_ROWS: usize = 10;

/// The MacBook2,1 family. F6 (num lock) and F7 (video mirror) are left as
/// plain function keys: nothing here implements them.
static APPLE_GEYSER4: [Row; MAX_ROWS] = [
    media(0x3A, MediaKey::BrightnessDown), // F1
    media(0x3B, MediaKey::BrightnessUp),   // F2
    media(0x3C, MediaKey::Mute),           // F3
    media(0x3D, MediaKey::VolumeDown),     // F4
    media(0x3E, MediaKey::VolumeUp),       // F5
    navigation(0x2A, 0x4C),                // Backspace → Delete
    navigation(0x52, 0x4B),                // Up → Page Up
    navigation(0x51, 0x4E),                // Down → Page Down
    navigation(0x50, 0x4A),                // Left → Home
    navigation(0x4F, 0x4D),                // Right → End
];

/// Index of the byte that carries Fn on the Apple keyboards.
const FN_BYTE: usize = BOOT_REPORT_LEN - 1;
/// First key slot of a boot report.
const FIRST_KEY: usize = 2;

/// Per-keyboard state: which table applies, and what each held key meant
/// when it went down.
///
/// The meaning is fixed at the press. Letting go of Fn first therefore never
/// turns a held key into another one, and the release always matches.
pub struct SpecialKeys {
    rows: &'static [Row],
    held: [Option<Meaning>; MAX_ROWS],
}

impl SpecialKeys {
    /// A keyboard with no special keys: reports pass through untouched.
    pub const fn none() -> Self {
        SpecialKeys {
            rows: &[],
            held: [None; MAX_ROWS],
        }
    }

    /// The table for this model, or [`SpecialKeys::none`].
    pub fn for_device(vendor_id: u16, product_id: u16) -> Self {
        let mut keys = Self::none();
        if crate::is_geyser_product(vendor_id, product_id) {
            keys.rows = &APPLE_GEYSER4;
        }
        keys
    }

    /// Does this keyboard have a table?
    pub fn is_known(&self) -> bool {
        !self.rows.is_empty()
    }

    /// Rewrite one boot report in place and return the actions newly asked
    /// for, one slot per key slot of the report.
    ///
    /// A rollover error report is left alone: it says nothing about which
    /// keys are down, and the translator refuses it.
    pub fn rewrite(&mut self, report: &mut [u8; BOOT_REPORT_LEN]) -> [Option<MediaKey>; 6] {
        let mut actions = [None; 6];
        if !self.is_known()
            || report[FIRST_KEY..FN_BYTE]
                .iter()
                .any(|k| (1..=3).contains(k))
        {
            return actions;
        }
        // A real key is at least 4, so 1..=3 here can only be the Fn key.
        let fn_down = (1..=3).contains(&report[FN_BYTE]);
        if fn_down {
            report[FN_BYTE] = 0;
        }

        let before = self.held;
        self.held = [None; MAX_ROWS];
        for (slot, key) in report[FIRST_KEY..].iter_mut().enumerate() {
            let Some(i) = self.rows.iter().position(|row| row.usage == *key) else {
                continue;
            };
            let row = &self.rows[i];
            let meaning = before[i].unwrap_or(if fn_down { row.with_fn } else { row.alone });
            let newly_down = before[i].is_none() && self.held[i].is_none();
            self.held[i] = Some(meaning);
            *key = match meaning {
                Meaning::Key(usage) => usage,
                Meaning::Media(action) => {
                    if newly_down {
                        actions[slot] = Some(action);
                    }
                    0
                }
            };
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    const F1: u8 = 0x3A;
    const F2: u8 = 0x3B;
    const UP: u8 = 0x52;
    const PAGE_UP: u8 = 0x4B;
    const A: u8 = 0x04;

    fn apple() -> SpecialKeys {
        SpecialKeys::for_device(0x05AC, 0x021B)
    }

    fn step(keys: &mut SpecialKeys, slots: [u8; 6]) -> ([u8; 6], std::vec::Vec<MediaKey>) {
        let mut raw = [0u8; 8];
        raw[2..].copy_from_slice(&slots);
        let actions = keys.rewrite(&mut raw);
        let mut out = [0u8; 6];
        out.copy_from_slice(&raw[2..]);
        (out, actions.into_iter().flatten().collect())
    }

    #[test]
    fn an_unknown_keyboard_passes_through_byte_for_byte() {
        let mut keys = SpecialKeys::for_device(0x0627, 0x0001);
        assert!(!keys.is_known());
        for slots in [[F1, 0, 0, 0, 0, 0], [A, F2, UP, 0, 0, 1], [1; 6]] {
            assert_eq!(step(&mut keys, slots), (slots, vec![]));
        }
    }

    #[test]
    fn a_media_key_acts_once_and_sends_no_keystroke() {
        let mut keys = apple();
        let down = [F1, 0, 0, 0, 0, 0];
        assert_eq!(
            step(&mut keys, down),
            ([0; 6], vec![MediaKey::BrightnessDown])
        );
        // Still held, and then with another key added.
        assert_eq!(step(&mut keys, down), ([0; 6], vec![]));
        assert_eq!(
            step(&mut keys, [F1, A, 0, 0, 0, 0]),
            ([0, A, 0, 0, 0, 0], vec![])
        );
        // Released and pressed again: a second action.
        assert_eq!(step(&mut keys, [0; 6]), ([0; 6], vec![]));
        assert_eq!(
            step(&mut keys, down),
            ([0; 6], vec![MediaKey::BrightnessDown])
        );
    }

    #[test]
    fn every_media_key_has_its_printed_meaning() {
        let expected = [
            (0x3A, MediaKey::BrightnessDown),
            (0x3B, MediaKey::BrightnessUp),
            (0x3C, MediaKey::Mute),
            (0x3D, MediaKey::VolumeDown),
            (0x3E, MediaKey::VolumeUp),
        ];
        for (usage, action) in expected {
            assert_eq!(
                step(&mut apple(), [usage, 0, 0, 0, 0, 0]),
                ([0; 6], vec![action])
            );
        }
    }

    #[test]
    fn fn_gives_the_plain_function_key_and_the_navigation_keys() {
        let mut keys = apple();
        assert_eq!(
            step(&mut keys, [F1, 0, 0, 0, 0, 1]),
            ([F1, 0, 0, 0, 0, 0], vec![])
        );
        let pairs = [
            (0x2A, 0x4C),
            (0x52, 0x4B),
            (0x51, 0x4E),
            (0x50, 0x4A),
            (0x4F, 0x4D),
        ];
        for (alone, with_fn) in pairs {
            assert_eq!(step(&mut apple(), [alone, 0, 0, 0, 0, 0]).0[0], alone);
            assert_eq!(step(&mut apple(), [alone, 0, 0, 0, 0, 1]).0[0], with_fn);
        }
    }

    #[test]
    fn fn_alone_is_not_a_rollover_error() {
        let mut raw = [0, 0, 0, 0, 0, 0, 0, 1];
        apple().rewrite(&mut raw);
        assert!(!crate::parse_boot_report(&raw).unwrap().phantom);
    }

    #[test]
    fn letting_go_of_fn_first_does_not_change_a_held_key() {
        let mut keys = apple();
        assert_eq!(step(&mut keys, [UP, 0, 0, 0, 0, 1]).0[0], PAGE_UP);
        assert_eq!(step(&mut keys, [UP, 0, 0, 0, 0, 0]).0[0], PAGE_UP);
        assert_eq!(step(&mut keys, [0; 6]).0[0], 0);
        assert_eq!(step(&mut keys, [UP, 0, 0, 0, 0, 0]).0[0], UP);

        // The other way round: Fn pressed while F1 is already dimming.
        assert_eq!(
            step(&mut keys, [F1, 0, 0, 0, 0, 0]).1,
            [MediaKey::BrightnessDown]
        );
        assert_eq!(step(&mut keys, [F1, 0, 0, 0, 0, 1]), ([0; 6], vec![]));
    }

    #[test]
    fn a_rollover_error_keeps_the_held_state() {
        let mut keys = apple();
        assert_eq!(step(&mut keys, [F1, 0, 0, 0, 0, 0]).1.len(), 1);
        assert_eq!(step(&mut keys, [1; 6]), ([1; 6], vec![]));
        assert_eq!(step(&mut keys, [F1, 0, 0, 0, 0, 0]), ([0; 6], vec![]));
    }

    #[test]
    fn a_duplicated_slot_acts_once() {
        assert_eq!(
            step(&mut apple(), [F2, F2, 0, 0, 0, 0]),
            ([0; 6], vec![MediaKey::BrightnessUp])
        );
    }

    #[test]
    fn a_rollover_error_with_fn_down_is_still_an_error() {
        let mut keys = apple();
        assert_eq!(step(&mut keys, [1, 1, 1, 1, 1, 1]).0, [1; 6]);
        assert_eq!(step(&mut keys, [0, 0, 0, 0, 1, 1]).0, [0, 0, 0, 0, 1, 1]);
    }

    /// Through the real parser and translator: Fn+Backspace, Fn let go
    /// first, then the key. One Delete press and one matching release.
    #[test]
    fn fn_backspace_is_one_clean_delete_keystroke() {
        let mut keys = apple();
        let mut translator = crate::Translator::new();
        let mut bytes = vec![];
        for mut raw in [
            [0, 0, 0x2A, 0, 0, 0, 0, 1],
            [0, 0, 0x2A, 0, 0, 0, 0, 0],
            [0; 8],
        ] {
            keys.rewrite(&mut raw);
            let report = crate::parse_boot_report(&raw).unwrap();
            let mut out = [0; crate::Translator::MAX_BYTES];
            let n = translator.translate(&report, &mut out).unwrap();
            bytes.extend_from_slice(&out[..n]);
        }
        assert_eq!(bytes, [0xE0, 0x53, 0xE0, 0xD3]);
    }

    #[test]
    fn a_real_sixth_key_is_not_fn() {
        let slots = [0x05, 0x06, 0x07, 0x08, 0x09, A];
        assert_eq!(step(&mut apple(), slots), (slots, vec![]));
    }
}
