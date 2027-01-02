//! The wired cards that the image itself can drive, without any I/O.
//!
//! A computer needs its card before it can ask the service for a driver, so
//! the image has one driver for each *register interface* that many cards
//! share, and that can be tested without the card:
//!
//! - [`intel`]: Intel's 8254x and 8257x gigabit parts;
//! - [`rtl8139`]: Realtek's RTL8139 and the 8100 and 8101L, which have its ids.
//!
//! The register access is in the kernel (`e1000.rs`, `rtl8139.rs`).

#![no_std]
#![forbid(unsafe_code)]

pub mod intel;
pub mod rtl8139;

/// Could this be the address of a card? Not zero, and not a group address,
/// which includes the broadcast one.
pub fn is_station_address(mac: &[u8; 6]) -> bool {
    *mac != [0; 6] && mac[0] & 1 == 0
}

#[cfg(test)]
mod tests {
    use super::is_station_address;

    #[test]
    fn only_a_single_cards_address_will_do() {
        assert!(is_station_address(&[0x52, 0x54, 0, 0x12, 0x34, 0x56]));
        for bad in [[0; 6], [0xFF; 6], [1, 0, 0x5E, 0, 0, 1]] {
            assert!(!is_station_address(&bad));
        }
    }
}
