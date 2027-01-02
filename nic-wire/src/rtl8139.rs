//! Realtek RTL8139: the receive ring and the transmit status.
//!
//! Sources: Realtek's *RTL8139C(L) Datasheet*, revision 1.6, sections 6.1, 6.2
//! and 6.8, and its *RTL8139(A/B) Programming guide*, version 0.1.

pub const VENDOR: u16 = 0x10EC;
pub const DEVICE: u16 = 0x8139;

/// The receive ring the driver asks for (`RBLEN` 00).
pub const RING: usize = 8 * 1024;
/// Before each frame: its status and its length.
pub const HEADER: usize = 4;
/// The memory for the ring. With `WRAP` the card writes past the end of the
/// ring the rest of a frame that began inside it. Realtek asks for 1.5 KiB,
/// but the card takes frames of up to 4 KiB from the wire.
pub const RING_MEMORY: usize = 16 * 1024;
const _: () = assert!(RING_MEMORY - RING >= 16 + HEADER + 4096 + CRC);

const CRC: usize = 4;
/// A frame with a VLAN tag.
const LONGEST: usize = 1518;
/// Ethernet's own header.
const SHORTEST: usize = 14;
const RECEIVE_OK: u16 = 1 << 0;
/// Invalid symbol, runt, long, CRC and alignment.
const RECEIVE_ERRORS: u16 = 0b11_1110;

/// A frame in the ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Without the CRC.
    pub len: usize,
    /// Where the next header is.
    pub next: usize,
}

/// Read the header at `at`. `None`: this is no header of a good frame. The
/// card was told to keep bad ones out, so from here on the ring cannot be
/// followed, and the card has to start again.
pub fn frame(at: usize, header: u32) -> Option<Frame> {
    let status = header as u16;
    if status & RECEIVE_OK == 0 || status & RECEIVE_ERRORS != 0 {
        return None;
    }
    let with_crc = (header >> 16) as usize;
    let len = with_crc.checked_sub(CRC)?;
    if !(SHORTEST..=LONGEST).contains(&len) {
        return None;
    }
    // Every header is at a multiple of four.
    let next = (at + HEADER + with_crc).next_multiple_of(4) % RING;
    Some(Frame { len, next })
}

/// What `CAPR` must hold when everything before `next` was read: the card
/// wants it 16 bytes behind.
pub const fn read_pointer(next: usize) -> u16 {
    (next as u16).wrapping_sub(16)
}

/// Transmit buffers, used in turn.
pub const SLOTS: usize = 4;
/// The card's transmitter adds the CRC but does not fill up a short frame.
pub const SHORTEST_SENT: usize = 60;
/// Send when this much of the frame is in the card, in units of 32 bytes: a
/// whole frame, so a slow bus cannot leave it halfway. At most 2 KiB.
const SEND_FROM: u32 = 1536 / 32;

/// Give the card a frame of `len` bytes. Bit 13, clear, makes it the card's.
pub const fn send(len: usize) -> u32 {
    SEND_FROM << 16 | len as u32
}

/// What became of a frame that the card was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    NotYet,
    Done,
    /// Given up. The card sends nothing more until it is told how to go on.
    Aborted,
}

pub const fn sent(status: u32) -> Sent {
    const OWN: u32 = 1 << 13;
    const UNDERRUN: u32 = 1 << 14;
    const OK: u32 = 1 << 15;
    const ABORTED: u32 = 1 << 30;
    if status & ABORTED != 0 {
        Sent::Aborted
    } else if status & OWN != 0 && status & (OK | UNDERRUN) != 0 {
        Sent::Done
    } else {
        Sent::NotYet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn header(status: u16, with_crc: u16) -> u32 {
        (with_crc as u32) << 16 | status as u32
    }

    #[test]
    fn frames_follow_each_other_at_multiples_of_four() {
        let first = frame(0, header(0x2001, 64)).expect("a broadcast");
        assert_eq!(first, Frame { len: 60, next: 68 });
        let odd = frame(68, header(0x4001, 65)).expect("a frame");
        assert_eq!((odd.len, odd.next), (61, 140));
    }

    #[test]
    fn a_frame_over_the_end_moves_the_next_one_to_the_start() {
        let at = RING - 8;
        let last = frame(at, header(1, 1518)).expect("a whole frame");
        assert_eq!(last.next, (at + 4 + 1518 + 2) - RING);
        // And one that ends exactly there.
        assert_eq!(frame(RING - 68, header(1, 64)).map(|f| f.next), Some(0));
    }

    /// Whatever the card says, nothing is read outside the ring's memory.
    #[test]
    fn no_header_leads_outside() {
        for length in 0..=u16::MAX {
            for at in [0, 4, RING - 4] {
                let Some(found) = frame(at, header(1, length)) else {
                    continue;
                };
                assert!(at + HEADER + found.len <= RING_MEMORY);
                assert!(found.next < RING && found.next % 4 == 0);
            }
        }
    }

    #[test]
    fn a_bad_header_is_no_frame() {
        assert_eq!(frame(0, 0), None);
        assert_eq!(frame(0, header(0, 64)), None, "not received well");
        for bit in 1..=5 {
            assert_eq!(frame(0, header(1 | 1 << bit, 64)), None, "error {bit}");
        }
        assert_eq!(frame(0, header(1, 3)), None, "shorter than its CRC");
        assert_eq!(frame(0, header(1, 0xFFF0)), None, "not written yet");
    }

    #[test]
    fn the_read_pointer_stays_behind() {
        assert_eq!(read_pointer(0), 0xFFF0, "the datasheet's initial value");
        assert_eq!(read_pointer(68), 52);
    }

    #[test]
    fn what_became_of_a_frame() {
        assert_eq!(sent(send(60)), Sent::NotYet);
        assert_eq!(sent(send(60) | 1 << 13), Sent::NotYet, "not on the wire");
        assert_eq!(sent(send(60) | 1 << 13 | 1 << 15), Sent::Done);
        assert_eq!(sent(send(60) | 1 << 13 | 1 << 14), Sent::Done);
        assert_eq!(sent(send(60) | 1 << 13 | 1 << 30), Sent::Aborted);
        assert_eq!(send(1514) & 0x1FFF, 1514);
    }
}
