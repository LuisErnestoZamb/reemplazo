//! How much memory programs may have: all that is free, but for a reserve.
//!
//! No process has a limit of its own (issue #90). Each frame for a program is
//! asked for against the frames that are free at that moment, so a process
//! grows while there are some, and what one gives back another can have. What is
//! computed once, at boot, is the part that the kernel keeps: without it the
//! whole system would stop, and not only the program that wants too much.

/// One part in this many of what is free at boot is the kernel's: drivers, the
/// disk and the network ask for frames later. Change it here.
pub const KERNEL_PART: u64 = 16;

/// Programs get no frame while only this many are free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reserve(u64);

impl Reserve {
    /// Before the memory is known: nothing for programs.
    pub const EVERYTHING: Self = Self(u64::MAX);

    /// `free` is the number of free frames once the kernel has its own.
    pub const fn at_boot(free: u64) -> Self {
        Self(free.div_ceil(KERNEL_PART))
    }

    pub const fn from_frames(frames: u64) -> Self {
        Self(frames)
    }

    pub const fn frames(self) -> u64 {
        self.0
    }

    /// Frames that programs may still get when `free` are free.
    pub const fn available(self, free: u64) -> u64 {
        free.saturating_sub(self.0)
    }

    /// May a program get `count` frames in one piece when `free` are free?
    pub const fn admits(self, free: u64, count: u64) -> bool {
        count <= self.available(free)
    }
}
