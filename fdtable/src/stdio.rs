//! What a process has as its descriptors 0, 1 and 2 (syscall 94).
//!
//! A process that nobody started with a map has the console in the three
//! places, and nothing here changes for it. The map holds the descriptor of a pipe
//! or of a file as a number; the kernel checks who may use it.

use core::sync::atomic::{AtomicU64, Ordering};

/// Standard input, output and error.
pub const STDIO_COUNT: usize = 3;
/// Every pipe descriptor has this bit, and is therefore never one of the
/// values below.
pub const PIPE_FD_TAG: u64 = 0x8000_0000;
/// Every file descriptor is this and its place in the table of open files, which
/// stays below [`FILE_FD_BITS`]. In a request: the child shares that open file, with
/// its position.
pub const FILE_FD_TAG: u64 = 0x4000_0000;
/// The bits of a file descriptor below its tag. What comes after them are the IPC
/// handles.
pub const FILE_FD_BITS: u32 = 28;

/// In a request: what the caller has in the same place.
pub const REQUEST_INHERIT: u64 = 0;
/// In a request: reads end at once, and writes go nowhere.
pub const REQUEST_NULL: u64 = 1;

/// What is in the place of one standard descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Std {
    Console,
    Null,
    /// The process closed it, or never got the end it was to have.
    Closed,
    /// A pipe descriptor.
    Pipe(u64),
    /// A file descriptor.
    File(u64),
}

const CONSOLE: u64 = 0;
const NULL: u64 = 1;
const CLOSED: u64 = 2;

impl Std {
    /// Read one value of a request; `own` is what the caller has in that place.
    /// `None` for a number that is no descriptor of a pipe or a file.
    pub fn requested(value: u64, own: Std) -> Option<Std> {
        match value {
            REQUEST_INHERIT => Some(own),
            REQUEST_NULL => Some(Std::Null),
            fd if is_pipe(fd) => Some(Std::Pipe(fd)),
            fd if is_file(fd) => Some(Std::File(fd)),
            _ => None,
        }
    }

    fn encode(self) -> u64 {
        match self {
            Std::Console => CONSOLE,
            Std::Null => NULL,
            Std::Pipe(fd) if is_pipe(fd) => fd,
            Std::File(fd) if is_file(fd) => fd,
            Std::Closed | Std::Pipe(_) | Std::File(_) => CLOSED,
        }
    }

    fn decode(value: u64) -> Std {
        match value {
            CONSOLE => Std::Console,
            NULL => Std::Null,
            fd if is_pipe(fd) => Std::Pipe(fd),
            fd if is_file(fd) => Std::File(fd),
            _ => Std::Closed,
        }
    }
}

fn is_pipe(fd: u64) -> bool {
    fd & PIPE_FD_TAG != 0 && fd >> 32 == 0
}

fn is_file(fd: u64) -> bool {
    fd >> FILE_FD_BITS == FILE_FD_TAG >> FILE_FD_BITS
}

/// What closing a standard descriptor asks of the kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// It is the console: not a descriptor of this table.
    Console,
    /// It was closed already.
    Stale,
    /// Nothing more to do.
    Done,
    /// That was the last place with this pipe or file: close it as well.
    Release(Std),
}

/// The three places of one process. All zeros is the console in each.
#[derive(Debug, Default)]
pub struct StdTable {
    places: [AtomicU64; STDIO_COUNT],
}

impl StdTable {
    pub const fn new() -> Self {
        Self {
            places: [const { AtomicU64::new(CONSOLE) }; STDIO_COUNT],
        }
    }

    /// `Closed` for a place that does not exist.
    pub fn get(&self, place: usize) -> Std {
        self.places.get(place).map_or(Std::Closed, |value| {
            Std::decode(value.load(Ordering::Relaxed))
        })
    }

    pub fn set(&self, place: usize, std: Std) {
        if let Some(value) = self.places.get(place) {
            value.store(std.encode(), Ordering::Relaxed);
        }
    }

    /// Is `std` in any of the places?
    pub fn has(&self, std: Std) -> bool {
        (0..STDIO_COUNT).any(|place| self.get(place) == std)
    }

    /// Close one place. Output and error may share a pipe or a file, which stays
    /// open until both are closed.
    pub fn close(&self, place: usize) -> Closing {
        let was = self.get(place);
        match was {
            Std::Console => return Closing::Console,
            Std::Closed => return Closing::Stale,
            Std::Null | Std::Pipe(_) | Std::File(_) => self.set(place, Std::Closed),
        }
        match was {
            Std::Pipe(_) | Std::File(_) if !self.has(was) => Closing::Release(was),
            _ => Closing::Done,
        }
    }

    /// `std` was closed under its own number: its places are closed too, so that
    /// a later pipe or file with the same number never shows up there.
    pub fn forget(&self, std: Std) {
        for place in 0..STDIO_COUNT {
            if self.get(place) == std {
                self.set(place, Std::Closed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: u64 = PIPE_FD_TAG;
    const WRITE: u64 = PIPE_FD_TAG | 1;
    const FILE: u64 = FILE_FD_TAG | 5;

    #[test]
    fn a_new_table_is_the_console_and_does_not_close() {
        let table = StdTable::new();
        for place in 0..STDIO_COUNT {
            assert_eq!(table.get(place), Std::Console);
            assert_eq!(table.close(place), Closing::Console);
            assert_eq!(table.get(place), Std::Console);
        }
        assert_eq!(table.get(STDIO_COUNT), Std::Closed);
    }

    #[test]
    fn a_request_is_the_callers_own_nothing_a_pipe_or_a_file() {
        for own in [
            Std::Console,
            Std::Null,
            Std::Closed,
            Std::Pipe(READ),
            Std::File(FILE),
        ] {
            assert_eq!(Std::requested(REQUEST_INHERIT, own), Some(own));
            assert_eq!(Std::requested(REQUEST_NULL, own), Some(Std::Null));
            assert_eq!(Std::requested(WRITE, own), Some(Std::Pipe(WRITE)));
            for file in [FILE_FD_TAG, FILE, 0x4fff_ffff] {
                assert_eq!(Std::requested(file, own), Some(Std::File(file)));
            }
        }
        // A closed place, an IPC handle, and numbers with other bits.
        for bad in [
            2,
            3,
            0x3fff_ffff,
            0x5000_0000,
            FILE | 1 << 32,
            READ | 1 << 32,
            u64::MAX,
        ] {
            assert_eq!(Std::requested(bad, Std::Console), None, "{bad:#x}");
        }
    }

    #[test]
    fn a_shared_pipe_is_released_by_the_last_place() {
        let table = StdTable::new();
        table.set(0, Std::Pipe(READ));
        table.set(1, Std::Pipe(WRITE));
        table.set(2, Std::Pipe(WRITE));
        assert_eq!(table.close(1), Closing::Done);
        assert!(table.has(Std::Pipe(WRITE)));
        assert_eq!(table.close(1), Closing::Stale);
        assert_eq!(table.close(2), Closing::Release(Std::Pipe(WRITE)));
        assert!(!table.has(Std::Pipe(WRITE)));
        assert_eq!(table.close(0), Closing::Release(Std::Pipe(READ)));
    }

    #[test]
    fn a_shared_file_is_released_by_the_last_place() {
        let table = StdTable::new();
        for place in 0..STDIO_COUNT {
            table.set(place, Std::File(FILE));
            assert_eq!(table.get(place), Std::File(FILE));
        }
        assert_eq!(table.close(1), Closing::Done);
        assert_eq!(table.close(1), Closing::Stale);
        assert_eq!(table.close(0), Closing::Done);
        assert_eq!(table.close(2), Closing::Release(Std::File(FILE)));
        assert_eq!(table.close(2), Closing::Stale);
    }

    #[test]
    fn a_file_closed_by_its_number_leaves_no_place() {
        let table = StdTable::new();
        table.set(0, Std::File(FILE));
        table.set(1, Std::File(FILE + 1));
        table.set(2, Std::File(FILE));
        table.forget(Std::File(FILE));
        assert_eq!(table.get(0), Std::Closed);
        assert_eq!(table.get(1), Std::File(FILE + 1));
        assert_eq!(table.get(2), Std::Closed);
    }

    #[test]
    fn null_closes_once() {
        let table = StdTable::new();
        table.set(0, Std::Null);
        assert_eq!(table.close(0), Closing::Done);
        assert_eq!(table.close(0), Closing::Stale);
    }

    #[test]
    fn a_pipe_closed_by_its_number_leaves_no_place() {
        let table = StdTable::new();
        table.set(1, Std::Pipe(WRITE));
        table.set(2, Std::Pipe(WRITE));
        table.forget(Std::Pipe(WRITE));
        assert_eq!(table.get(0), Std::Console);
        assert_eq!(table.get(1), Std::Closed);
        assert_eq!(table.get(2), Std::Closed);
    }

    #[test]
    fn a_value_that_is_no_descriptor_is_never_stored_as_one() {
        let table = StdTable::new();
        for wrong in [
            Std::Pipe(0),
            Std::Pipe(FILE),
            Std::File(0),
            Std::File(WRITE),
        ] {
            table.set(1, wrong);
            assert_eq!(table.get(1), Std::Closed, "{wrong:?}");
        }
    }
}
