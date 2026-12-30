//! How much memory programs may have, from what the machine has.
//!
//! Two limits, both computed at boot from the frames that the firmware's
//! memory map left free (issue #90). A process has at most its share of them,
//! so that every process that the system plans for can have as much. And all
//! programs together leave some for the kernel, which cannot go on without it.

use crate::{MAX_WINDOW_SPAN, PAGE_SIZE};

/// Pages that a process may have however little memory there is. The system's
/// own programs need nearly as many: the desktop's image has 98, and its stack
/// 16. It is no promise: the kernel's reserve comes first.
pub const MIN_PROCESS_PAGES: usize = 128;

/// More than this has no place in the addresses of one process.
pub const MAX_PROCESS_PAGES: usize = (MAX_WINDOW_SPAN / PAGE_SIZE) as usize;

/// What the kernel decides about the division.
#[derive(Debug, Clone, Copy)]
pub struct Plan {
    /// How many processes there may be with as much memory as they are allowed.
    pub processes: u64,
    /// One part in this many is the kernel's.
    pub kernel_part: u64,
}

/// The limits of one boot, in frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Pages of one process: its image, its stack and its anonymous mappings.
    pub process_pages: usize,
    /// Programs get no frame while only this many are free.
    pub kernel_reserve: u64,
}

impl Limits {
    /// Before the memory is known: nothing for programs.
    pub const NONE: Self = Self {
        process_pages: 0,
        kernel_reserve: u64::MAX,
    };

    /// `free` is the number of free frames once the kernel has its own. A plan
    /// with a zero in it gives programs nothing.
    pub const fn new(free: u64, plan: Plan) -> Self {
        if plan.processes == 0 || plan.kernel_part == 0 {
            return Self::NONE;
        }
        let kernel_reserve = free.div_ceil(plan.kernel_part);
        let share = (free - kernel_reserve) / plan.processes;
        let process_pages = if share < MIN_PROCESS_PAGES as u64 {
            MIN_PROCESS_PAGES
        } else if share > MAX_PROCESS_PAGES as u64 {
            MAX_PROCESS_PAGES
        } else {
            share as usize
        };
        Self {
            process_pages,
            kernel_reserve,
        }
    }

    /// Frames that programs may still get when `free` are free.
    pub const fn available(&self, free: u64) -> u64 {
        free.saturating_sub(self.kernel_reserve)
    }
}
