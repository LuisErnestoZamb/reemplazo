//! `crate::memory` of the kernel for the tests that run its `vfs.rs` as it is:
//! frames from the host, as many as [`limit`] says.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub const FRAME_SIZE: u64 = 4096;
static LEFT: AtomicU64 = AtomicU64::new(1 << 20);

/// From now on there are `frames`.
pub fn limit(frames: u64) {
    LEFT.store(frames, Relaxed);
}

pub fn available_for_programs() -> u64 {
    LEFT.load(Relaxed)
}

pub struct Frame(u64);

impl Frame {
    pub fn from_phys(start: u64) -> Option<Self> {
        (start != 0).then_some(Self(start))
    }

    pub fn start_phys(&self) -> u64 {
        self.0
    }
}

fn layout() -> Layout {
    Layout::from_size_align(FRAME_SIZE as usize, FRAME_SIZE as usize).unwrap()
}

pub fn alloc_zeroed_for_program() -> Option<Frame> {
    LEFT.fetch_update(Relaxed, Relaxed, |left| left.checked_sub(1))
        .ok()?;
    // SAFETY: the layout has a size.
    Frame::from_phys(unsafe { alloc_zeroed(layout()) } as u64)
}

pub fn free(frame: Frame) {
    LEFT.fetch_add(1, Relaxed);
    // SAFETY: `frame` came from `alloc_zeroed_for_program`, with this layout, and
    // `file_memory` gives each back once.
    unsafe { dealloc(frame.0 as *mut u8, layout()) };
}
