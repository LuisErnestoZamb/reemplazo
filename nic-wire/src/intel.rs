//! Intel's gigabit cards with the 8254x register interface.
//!
//! Sources: *PCI/PCI-X Family of Gigabit Ethernet Controllers Software
//! Developer's Manual* (82540 to 82547) and *PCIe GbE Controllers Open Source
//! Software Developer's Manual*, revision 2.5 (82571 to 82573). The 82574 and
//! 82583 are in neither: they follow Linux's `e1000e/82571.c`, which drives
//! them as 82573, and QEMU's `e1000e`, which is an 82574L. The device ids are
//! from Linux's `e1000_hw.h` and `e1000e/hw.h`.
//!
//! Left out on purpose, though they are Intel's too:
//! - 82542 to 82544: no `EERD` register;
//! - fibre and SerDes parts: the driver would have to set up the link;
//! - 80003ES2LAN, and the cards inside the chipsets (82566, 82567, 82577 to
//!   82579, I217 to I219): they share the PHY with the management firmware and
//!   need repairs for each model that QEMU cannot test;
//! - 82575 and later (`igb`): other rings.

/// Where a part has the fields of `EERD`, the EEPROM read register. The word
/// read is in the high half of all of them, and bit 0 starts the read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eerd {
    /// Done in bit 4, address from bit 8 (8254x manual, table 13-7).
    Wide,
    /// Done in bit 1, address from bit 2 (8254x manual, table 13-8; PCIe
    /// manual, table 13-7).
    Compact,
}

impl Eerd {
    /// What to write to read `word`.
    pub const fn start(self, word: u8) -> u32 {
        let shift = match self {
            Eerd::Wide => 8,
            Eerd::Compact => 2,
        };
        (word as u32) << shift | 1
    }

    /// The word, once the card has it.
    pub const fn word(self, register: u32) -> Option<u16> {
        let done = match self {
            Eerd::Wide => 1 << 4,
            Eerd::Compact => 1 << 1,
        };
        if register & done == 0 {
            None
        } else {
            Some((register >> 16) as u16)
        }
    }
}

/// What the driver must know about a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub name: &'static str,
    pub eerd: Eerd,
    /// On PCI Express: it can be asked to finish its own requests before a
    /// reset, and bit 22 of `TXDCTL` must be set (PCIe manual, table 14-1).
    pub express: bool,
}

/// The part with this device id, if the driver knows it.
pub const fn part(device_id: u16) -> Option<Part> {
    let (name, eerd, express) = match device_id {
        0x100E | 0x1015 | 0x1016 | 0x1017 | 0x101E => ("82540", Eerd::Wide, false),
        0x100F | 0x1026 => ("82545", Eerd::Wide, false),
        0x1010 | 0x101D | 0x1079 | 0x1099 | 0x10B5 => ("82546", Eerd::Wide, false),
        0x1013 | 0x1014 | 0x1018 | 0x1076 | 0x1077 | 0x1078 | 0x107C => {
            ("82541", Eerd::Compact, false)
        }
        0x1019 | 0x101A | 0x1075 => ("82547", Eerd::Compact, false),
        0x105E | 0x10A4 | 0x10BC | 0x10D5 => ("82571", Eerd::Compact, true),
        0x107D | 0x10B9 => ("82572", Eerd::Compact, true),
        0x108B | 0x108C | 0x109A => ("82573", Eerd::Compact, true),
        0x10D3 | 0x10F6 => ("82574", Eerd::Compact, true),
        0x150C => ("82583", Eerd::Compact, true),
        _ => return None,
    };
    Some(Part {
        name,
        eerd,
        express,
    })
}

/// The card's address from the first three words of its EEPROM, low byte
/// first. Two ports share one EEPROM: the second has the last bit inverted.
pub const fn station_address(words: [u16; 3], second_port: bool) -> [u8; 6] {
    let [a, b, c] = words;
    let ([a0, a1], [b0, b1], [c0, c1]) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a0, a1, b0, b1, c0, c1 ^ second_port as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QEMU's two models, one of each kind.
    #[test]
    fn the_cards_the_lanes_have() {
        let old = part(0x100E).expect("QEMU's e1000");
        assert_eq!((old.eerd, old.express), (Eerd::Wide, false));
        let new = part(0x10D3).expect("QEMU's e1000e");
        assert_eq!((new.eerd, new.express), (Eerd::Compact, true));
    }

    #[test]
    fn a_card_that_needs_another_driver_is_not_taken() {
        // 82543GC, 82544EI, 82545EM fibre, 82571EB SerDes, 80003ES2LAN,
        // 82579LM, I217-LM, I219-V, 82576, I210, I225-V.
        let others = [
            0x1004, 0x1008, 0x1011, 0x1060, 0x1096, 0x1502, 0x153A, 0x1570, 0x10C9, 0x1533, 0x15F3,
        ];
        for id in others {
            assert_eq!(part(id), None, "{id:#06x}");
        }
    }

    #[test]
    fn the_eeprom_register_in_both_layouts() {
        assert_eq!(Eerd::Wide.start(2), 0x0201);
        assert_eq!(Eerd::Compact.start(2), 0x0009);
        assert_eq!(Eerd::Wide.word(0xABCD_0210), Some(0xABCD));
        assert_eq!(Eerd::Compact.word(0xABCD_000A), Some(0xABCD));
        // Each one's "done" is part of the other's address or reserved.
        assert_eq!(Eerd::Wide.word(0xABCD_020A), None);
        assert_eq!(Eerd::Compact.word(0xABCD_0210), None);
    }

    /// The example of the 8254x manual, section 5.6.1.
    #[test]
    fn the_address_is_byte_swapped_and_differs_by_port() {
        let words = [0x3412, 0x7856, 0xAB90];
        let first = [0x12, 0x34, 0x56, 0x78, 0x90, 0xAB];
        assert_eq!(station_address(words, false), first);
        let second = [0x12, 0x34, 0x56, 0x78, 0x90, 0xAA];
        assert_eq!(station_address(words, true), second);
    }
}
