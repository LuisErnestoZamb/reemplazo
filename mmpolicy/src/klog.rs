//! The last lines that the kernel wrote on the serial port, each with a number.
//! This is the pure part; `kernel/src/klog.rs` keeps the one ring.
//!
//! Someone who shows the lines live gives the number of the last one they have
//! and gets the newer ones. A line that nobody read in time is gone, and the
//! numbers show it.

/// Bytes of text the ring keeps, with one more for each line.
pub const CAP: usize = 16 * 1024;
/// Longest line. The rest of a longer one is left out.
pub const LINE_MAX: usize = 160;
/// Before the text of a record: the line's number in eight bytes, little
/// endian, and the length of its text in one.
pub const HEADER: usize = 9;
/// Bytes that hold any record.
pub const RECORD_MAX: usize = HEADER + LINE_MAX;

const _: () = assert!(CAP.is_power_of_two() && LINE_MAX <= u8::MAX as usize);

/// The lines, each behind its length. All zeros is the empty ring, so that a
/// static one takes no room in the kernel's image.
pub struct Ring {
    bytes: [u8; CAP],
    /// Where the oldest line starts and the newest one ends. They only grow;
    /// the place in `bytes` is the rest of the division by [`CAP`].
    start: usize,
    end: usize,
    /// The number of the newest line, 0 before the first.
    last: u64,
    /// How many lines there are.
    count: u64,
    /// The line that has not ended yet.
    line: [u8; LINE_MAX],
    len: usize,
    /// It is too long already.
    cut: bool,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub const fn new() -> Self {
        Ring {
            bytes: [0; CAP],
            start: 0,
            end: 0,
            last: 0,
            count: 0,
            line: [0; LINE_MAX],
            len: 0,
            cut: false,
        }
    }

    /// Text goes to the serial port. A line counts once it has ended.
    pub fn push(&mut self, text: &str) {
        for letter in text.chars() {
            if letter == '\n' {
                self.end_line();
                continue;
            }
            let end = self.len + letter.len_utf8();
            match self.line.get_mut(self.len..end) {
                Some(room) if !self.cut => {
                    letter.encode_utf8(room);
                    self.len = end;
                }
                _ => self.cut = true,
            }
        }
    }

    fn end_line(&mut self) {
        while self.end - self.start + 1 + self.len > CAP {
            self.start += 1 + usize::from(self.bytes[self.start % CAP]);
            self.count -= 1;
        }
        self.bytes[self.end % CAP] = self.len as u8;
        for (at, byte) in self.line[..self.len].iter().enumerate() {
            self.bytes[(self.end + 1 + at) % CAP] = *byte;
        }
        self.end += 1 + self.len;
        self.last += 1;
        self.count += 1;
        self.len = 0;
        self.cut = false;
    }

    /// Write the records of the lines after number `after`, oldest first, as
    /// many as fit whole. The answer is their bytes, 0 when there is no newer
    /// line. The first line has number 1.
    pub fn read(&self, after: u64, out: &mut [u8]) -> usize {
        let mut at = self.start;
        let mut written = 0;
        for number in self.last - self.count + 1..=self.last {
            let len = usize::from(self.bytes[at % CAP]);
            if number > after {
                let Some(record) = out.get_mut(written..written + HEADER + len) else {
                    break;
                };
                record[..8].copy_from_slice(&number.to_le_bytes());
                record[8] = len as u8;
                for (offset, byte) in record[HEADER..].iter_mut().enumerate() {
                    *byte = self.bytes[(at + 1 + offset) % CAP];
                }
                written += record.len();
            }
            at += 1 + len;
        }
        written
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{format, string::String, vec::Vec};

    fn records(mut bytes: &[u8]) -> Vec<(u64, String)> {
        let mut all = Vec::new();
        while !bytes.is_empty() {
            let number = u64::from_le_bytes(bytes[..8].try_into().unwrap());
            let (text, rest) = bytes[HEADER..].split_at(bytes[8].into());
            all.push((number, String::from_utf8(text.into()).unwrap()));
            bytes = rest;
        }
        all
    }

    fn read(ring: &Ring, after: u64, room: usize) -> Vec<(u64, String)> {
        let mut out = std::vec![0; room];
        let written = ring.read(after, &mut out);
        records(&out[..written])
    }

    #[test]
    fn a_line_counts_once_it_has_ended() {
        let mut ring = Ring::new();
        assert!(read(&ring, 0, 1000).is_empty());
        ring.push("BOOT");
        assert!(read(&ring, 0, 1000).is_empty());
        ring.push("_OK\n\nMEM");
        let first = [(1, "BOOT_OK".into()), (2, "".into())];
        assert_eq!(read(&ring, 0, 1000), first);
        ring.push("_OK\n");
        assert_eq!(read(&ring, 2, 1000), [(3, "MEM_OK".into())]);
        for after in [3, 4, u64::MAX] {
            assert!(read(&ring, after, 1000).is_empty());
        }
    }

    #[test]
    fn a_reader_with_little_room_gets_all_in_order() {
        let mut ring = Ring::new();
        for number in 1..=20 {
            ring.push(&format!("line {number}\n"));
        }
        let mut last = 0;
        while let Some((number, _)) = read(&ring, last, 40).last() {
            assert!(*number > last && *number <= last + 2);
            last = *number;
        }
        assert_eq!(last, 20);
        assert!(read(&ring, 0, HEADER + 5).is_empty(), "none is cut");
    }

    #[test]
    fn the_oldest_lines_give_way() {
        let mut ring = Ring::new();
        for number in 1..=5_000 {
            ring.push(&format!("line {number}\n"));
            let (first, text) = read(&ring, 0, RECORD_MAX).swap_remove(0);
            assert_eq!(text, format!("line {first}"));
        }
        let all = read(&ring, 0, 4 * CAP);
        assert_eq!(all.last(), Some(&(5_000, "line 5000".into())));
        let used: usize = all.iter().map(|(_, text)| 1 + text.len()).sum();
        assert!(used <= CAP && used > CAP - RECORD_MAX);
        assert!(all.windows(2).all(|two| two[0].0 + 1 == two[1].0));
    }

    #[test]
    fn a_long_line_is_cut_at_a_letter() {
        let mut ring = Ring::new();
        // The last letter would have one byte inside.
        ring.push(&format!("{}éa\nnext\n", "x".repeat(LINE_MAX - 1)));
        let lines = read(&ring, 0, 1000);
        assert_eq!(lines[0].1, "x".repeat(LINE_MAX - 1));
        assert_eq!(lines[1].1, "next");
        for _ in 0..500 {
            ring.push(&"y".repeat(LINE_MAX));
            ring.push("\n");
        }
        assert_eq!(read(&ring, 501, RECORD_MAX)[0], (502, "y".repeat(LINE_MAX)));
    }
}
