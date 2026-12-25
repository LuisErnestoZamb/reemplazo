//! One package on its way to the disk. After a cut the next request asks only
//! for the rest; a service that sends everything again is fine too.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use filestore::{Disk, SECTOR};
use mmpolicy::drivers::Reason;

use crate::PACKAGE_CAP;
use crate::store::{File, PIECE};

/// What an answer means for the download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// It ended as it should: see [`Download::finish`].
    Ended,
    /// Ask again for what is missing.
    Again,
    SignIn,
    /// The service has no such file, or sends us elsewhere for it.
    Refused,
}

/// `status` of an answer that did not break, and whether [`Download::begin`]
/// took it.
pub fn reply(status: u16, begun: bool) -> Reply {
    match status {
        200 | 206 if begun => Reply::Ended,
        // A wrong part, too many requests, or a service in trouble.
        206 | 429 | 500..=599 => Reply::Again,
        401 => Reply::SignIn,
        _ => Reply::Refused,
    }
}

#[derive(Debug)]
pub struct Download {
    file: File,
    /// Bytes on the disk: whole pieces, until the end.
    written: usize,
    /// What came after them.
    piece: Vec<u8>,
}

impl Download {
    /// `None` for a size no package has.
    pub fn new(file: File) -> Option<Self> {
        (1..=PACKAGE_CAP).contains(&file.len).then(|| Download {
            file,
            written: 0,
            piece: Vec::with_capacity(PIECE),
        })
    }

    pub fn file(&self) -> File {
        self.file
    }

    /// The bytes on the disk, which a next request need not ask for.
    pub fn written(&self) -> usize {
        self.written
    }

    pub fn percent(&self) -> u8 {
        ((self.written + self.piece.len()) * 100 / self.file.len) as u8
    }

    /// The header line for the next request, when there is something to keep.
    pub fn range(&self) -> Option<String> {
        (self.written > 0).then(|| format!("Range: bytes={}-", self.written))
    }

    /// The answer's status and `Content-Range`. `false` if no file follows:
    /// a redirect is no file either, because a package only comes from the host
    /// that was asked.
    pub fn begin(&mut self, status: u16, range: Option<&[u8]>) -> bool {
        self.piece.clear();
        let (from, len) = (self.written, self.file.len);
        match status {
            200 => self.written = 0,
            206 if from > 0
                && range == Some(format!("bytes {from}-{}/{len}", len - 1).as_bytes()) => {}
            206 => {
                // Another part than the one asked for: ask for the whole file.
                self.written = 0;
                return false;
            }
            // No file at all, so what is on the disk still counts.
            _ => return false,
        }
        true
    }

    /// The next bytes. Never more than the size announced.
    pub fn put(&mut self, disk: &impl Disk, mut bytes: &[u8]) -> Result<(), Reason> {
        if bytes.len() > self.file.len - self.written - self.piece.len() {
            return Err(Reason::Size);
        }
        while !bytes.is_empty() {
            let (now, later) = bytes.split_at(bytes.len().min(PIECE - self.piece.len()));
            self.piece.extend_from_slice(now);
            bytes = later;
            if self.piece.len() == PIECE {
                self.write(disk)?;
            }
        }
        Ok(())
    }

    /// The answer ended as it should. Then the file has to be whole.
    pub fn finish(&mut self, disk: &impl Disk) -> Result<(), Reason> {
        if self.written + self.piece.len() != self.file.len {
            return Err(Reason::Size);
        }
        if !self.piece.is_empty() {
            self.write(disk)?;
        }
        disk.flush().then_some(()).ok_or(Reason::Disk)
    }

    #[inline(never)]
    fn write(&mut self, disk: &impl Disk) -> Result<(), Reason> {
        let len = self.piece.len();
        // In the capacity it has: a piece is a whole number of sectors.
        self.piece.resize(len.next_multiple_of(SECTOR), 0);
        let sector = self.file.start + (self.written / SECTOR) as u32;
        let written = disk.write(sector, &self.piece);
        self.piece.clear();
        if !written {
            return Err(Reason::Disk);
        }
        self.written += len;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Ram;

    const LEN: usize = 2 * PIECE + 700;
    const FILE: File = File { start: 3, len: LEN };

    fn body() -> Vec<u8> {
        (0..LEN).map(|n| (n % 251) as u8).collect()
    }

    fn on_disk(disk: &Ram) -> Vec<u8> {
        disk.bytes.borrow()[3 * SECTOR..][..LEN].to_vec()
    }

    #[test]
    fn a_file_arrives_in_pieces_of_any_size() {
        for step in [1000, PIECE, LEN] {
            let disk = Ram::new(200);
            let mut download = Download::new(FILE).unwrap();
            assert!(download.range().is_none() && download.begin(200, None));
            for bytes in body().chunks(step) {
                download.put(&disk, bytes).unwrap();
            }
            assert_eq!(download.percent(), 100);
            download.finish(&disk).unwrap();
            assert_eq!(on_disk(&disk), body());
            // Nothing outside its place.
            let bytes = disk.bytes.borrow();
            let end = (3 * SECTOR + LEN).next_multiple_of(SECTOR);
            assert!(bytes[..3 * SECTOR].iter().all(|&b| b == 0xA5));
            assert!(bytes[end..].iter().all(|&b| b == 0xA5));
        }
    }

    #[test]
    fn a_cut_download_goes_on_or_starts_again() {
        let half = PIECE + 10;
        let cut = || {
            let disk = Ram::new(200);
            let mut download = Download::new(FILE).unwrap();
            assert!(download.begin(200, None));
            download.put(&disk, &body()[..half]).unwrap();
            assert_eq!(download.finish(&disk), Err(Reason::Size));
            assert_eq!(download.range(), Some(format!("Range: bytes={PIECE}-")));
            (disk, download)
        };
        let rest = format!("bytes {PIECE}-{}/{LEN}", LEN - 1);
        for (status, range, from) in [(206, Some(rest.as_bytes()), PIECE), (200, None, 0)] {
            let (disk, mut download) = cut();
            assert!(download.begin(status, range));
            download.put(&disk, &body()[from..]).unwrap();
            download.finish(&disk).unwrap();
            assert_eq!(on_disk(&disk), body());
        }
        // Another part than the one asked for, or of another file.
        let wrong = [
            None,
            Some(format!("bytes 0-{}/{LEN}", LEN - 1)),
            Some(format!("bytes {PIECE}-{}/{LEN}", LEN - 2)),
            Some(format!("bytes {PIECE}-{LEN}/{}", LEN + 1)),
        ];
        for range in wrong {
            let (disk, mut download) = cut();
            assert!(!download.begin(206, range.as_deref().map(str::as_bytes)));
            assert_eq!(download.range(), None);
            // That is no verdict on the package: the whole file is asked for.
            assert_eq!(reply(206, false), Reply::Again);
            assert!(download.begin(200, None));
            download.put(&disk, &body()).unwrap();
            download.finish(&disk).unwrap();
            assert_eq!(on_disk(&disk), body());
        }
        // The service is busy or in trouble: what arrived is not lost.
        for status in [429, 500, 503, 401, 404] {
            let (_, mut download) = cut();
            assert!(!download.begin(status, None));
            assert_eq!(download.written(), PIECE, "{status}");
        }
    }

    #[test]
    fn only_a_later_answer_is_waited_for() {
        assert_eq!(reply(200, true), Reply::Ended);
        assert_eq!(reply(206, true), Reply::Ended);
        for status in [429, 500, 503, 599] {
            assert_eq!(reply(status, false), Reply::Again);
        }
        assert_eq!(reply(401, false), Reply::SignIn);
        for status in [204, 301, 302, 307, 403, 404] {
            assert_eq!(reply(status, false), Reply::Refused);
        }
    }

    #[test]
    fn only_a_file_of_the_announced_size_from_this_host_is_taken() {
        let disk = Ram::new(200);
        let mut download = Download::new(FILE).unwrap();
        for status in [204, 206, 301, 302, 307, 308, 404, 500] {
            assert!(!download.begin(status, None), "{status}");
        }
        assert!(download.begin(200, None));
        download.put(&disk, &body()).unwrap();
        assert_eq!(download.put(&disk, b"x"), Err(Reason::Size));
        for len in [0, PACKAGE_CAP + 1] {
            assert!(Download::new(File { start: 3, len }).is_none());
        }
    }

    #[test]
    fn a_disk_that_does_not_write_ends_it() {
        let disk = Ram::new(200);
        disk.left.set(PIECE / SECTOR);
        let mut download = Download::new(FILE).unwrap();
        assert!(download.begin(200, None));
        assert_eq!(download.put(&disk, &body()), Err(Reason::Disk));
        // What did arrive counts, and the disk may do better the next time.
        assert!(download.range().is_some());
    }
}
