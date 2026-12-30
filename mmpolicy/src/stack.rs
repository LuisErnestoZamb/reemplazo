//! The stack of a program's first thread: its size, its place, its arguments.
//!
//! There is no handler that maps a page when ring 3 first touches it, so the
//! whole stack is mapped before the program starts, and its size is chosen then
//! from the memory that is free for programs (issue #95).

use crate::{PAGE_SIZE, STACK_GUARD_BYTES};

/// The least a program gets, also when little memory is free.
pub const MIN: u64 = 64 * 1024;
/// The most, as the usual limit on Linux.
pub const MAX: u64 = 8 * 1024 * 1024;
/// One part in this many of what is free for programs. All of the stack is taken
/// at once, whether the program uses it or not, so the part is small: with a
/// sixteenth, less than half as many programs would fit in a computer with 256 MiB.
pub const PART: u64 = 256;

const _: () = assert!(MIN.is_multiple_of(PAGE_SIZE) && MAX.is_multiple_of(PAGE_SIZE));

/// The size of the stack, in bytes, of a program that starts while `available`
/// frames are free for programs: `available / PART`, in whole pages, but never
/// less than [`MIN`] nor more than [`MAX`].
///
/// It is not made smaller afterwards: if those frames cannot be had, the program
/// does not start ([`Stack::map`]).
pub const fn size(available: u64) -> u64 {
    // Whole frames, so the division already rounds down to a page.
    let pages = available / PART;
    if pages <= MIN / PAGE_SIZE {
        MIN
    } else if pages >= MAX / PAGE_SIZE {
        MAX
    } else {
        pages * PAGE_SIZE
    }
}

/// What the kernel writes at the very top of the stack: `argc`, the addresses of
/// the first two arguments and the parent's pid, each a `u64`. All zero in a
/// program that nobody spawned. The strings are right below it, and the program
/// starts to use its stack below them, so it cannot run into them.
pub const HEADER_BYTES: u64 = 32;

/// The arguments may take one part in this many of the stack, as on Linux.
pub const ARGV_PART: u64 = 4;

/// The largest record of `proc_args`: its offsets have 16 bits.
pub const MAX_RECORD: u64 = u16::MAX as u64;
/// What that record has before the offsets.
pub const RECORD_HEADER_BYTES: u64 = 8;

/// Do `argc` arguments of `len` bytes, with the NUL after each, fit in a stack of
/// `size` bytes, and in the record that the program reads them from?
pub const fn argv_fits(size: u64, argc: u64, len: u64) -> bool {
    len <= size / ARGV_PART
        && argc <= len
        && len <= MAX_RECORD
        && RECORD_HEADER_BYTES + 2 * argc + len <= MAX_RECORD
}

/// Where a process's stack is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stack {
    /// Its lowest address. The page below it is never mapped.
    pub base: u64,
    /// Its end.
    pub top: u64,
    /// Where the stack pointer starts, a multiple of 16.
    pub start: u64,
}

impl Stack {
    /// That of a process without a program.
    pub const NONE: Self = Self {
        base: 0,
        top: 0,
        start: 0,
    };

    /// `size` bytes that end at `top`, both whole pages. `None` when the stack
    /// and its guard do not fit above `lowest`.
    pub const fn below(top: u64, size: u64, lowest: u64) -> Option<Self> {
        let Some(base) = top.checked_sub(size) else {
            return None;
        };
        if size < PAGE_SIZE
            || !top.is_multiple_of(PAGE_SIZE)
            || !size.is_multiple_of(PAGE_SIZE)
            || base < lowest
            || base - lowest < STACK_GUARD_BYTES
        {
            return None;
        }
        Some(Self {
            base,
            top,
            start: top - HEADER_BYTES,
        })
    }

    /// The page below the stack, which stays unmapped: a program whose stack is
    /// too small faults there. The loader puts no segment in it or above it, and
    /// `mapping_window` keeps everything else further away.
    pub const fn guard(&self) -> u64 {
        self.base.saturating_sub(PAGE_SIZE)
    }

    /// Give every page to `map`, from the lowest. Its first error is the answer:
    /// there is no smaller stack.
    pub fn map<E>(&self, mut map: impl FnMut(u64) -> Result<(), E>) -> Result<(), E> {
        let mut page = self.base;
        while page < self.top {
            map(page)?;
            page += PAGE_SIZE;
        }
        Ok(())
    }

    /// The address of the argument strings, `len` bytes, and this stack with
    /// its start below them. The caller asked [`argv_fits`].
    pub const fn with_strings(mut self, len: u64) -> (u64, Self) {
        let strings = self.top - HEADER_BYTES - len;
        self.start = strings & !15;
        (strings, self)
    }
}
