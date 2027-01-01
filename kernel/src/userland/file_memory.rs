//! The memory of the volume (`vfs`), which has no `unsafe` of its own.
//!
//! How many files there can be is known when the machine starts, from the
//! partition that keeps them or from the memory there is, so the table of slots
//! is made then ([`Table`]). The bytes of a file take frames when it has some
//! ([`Pages`]): an empty slot costs its name only.
//!
//! One processor: the volume is used in system calls, with interrupts off, and
//! in the boot path. No function here waits, and no reference to the bytes of a
//! file gets out.

use core::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::memory::{self, FRAME_SIZE, Frame};

const PAGE: usize = FRAME_SIZE as usize;
/// Frames of the largest file.
const PAGES: usize = filestore::DATA_CAP / PAGE;
const _: () = assert!(PAGES * PAGE == filestore::DATA_CAP);

/// Without a partition, the files may take one part in this many of the memory
/// for programs, when all are of the largest size.
const MEMORY_SHARE: u64 = 64;

/// Frames that hold bytes of files.
static HELD: AtomicU64 = AtomicU64::new(0);

/// Frames that the files have now. They are not free, and no program keeps them
/// after its end.
pub fn held() -> u64 {
    HELD.load(Relaxed)
}

/// Slots of a volume that no disk keeps. Never fewer than on the smallest disk.
pub fn slots_without_disk() -> usize {
    const LEAST: usize = match filestore::slots_in(filestore::MIN_SECTORS) {
        Ok(slots) => slots,
        Err(_) => panic!("the smallest partition is too small"),
    };
    let frames = memory::available_for_programs() / MEMORY_SHARE;
    usize::try_from(frames).map_or(LEAST, |frames| (frames / PAGES).max(LEAST))
}

/// A list made once, for as long as the machine runs.
pub struct Table<T: 'static> {
    start: AtomicPtr<T>,
    len: AtomicUsize,
}

impl<T: Sync> Table<T> {
    pub const fn new() -> Self {
        Self {
            start: AtomicPtr::new(core::ptr::null_mut()),
            len: AtomicUsize::new(0),
        }
    }

    /// `None` until [`set`](Self::set).
    pub fn get(&self) -> Option<&'static [T]> {
        let start = self.start.load(Relaxed);
        if start.is_null() {
            return None;
        }
        // SAFETY: `set` alone writes the two fields, once, from a `&'static [T]`,
        // and the pointer last, so they describe that slice, which nobody ever
        // writes or frees. `T: Sync`, so any context may have the reference.
        Some(unsafe { core::slice::from_raw_parts(start, self.len.load(Relaxed)) })
    }

    /// `false` when there is a list already.
    pub fn set(&self, list: &'static [T]) -> bool {
        if !self.start.load(Relaxed).is_null() {
            return false;
        }
        self.len.store(list.len(), Relaxed);
        self.start.store(list.as_ptr().cast_mut(), Relaxed);
        true
    }
}

/// The bytes of one file. A page that nobody wrote has no frame and reads as
/// zeros.
pub struct Pages([AtomicU64; PAGES]);

impl Pages {
    pub const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; PAGES])
    }

    /// Where the page at `index` is in memory, which is mapped as it is.
    fn page(&self, index: usize) -> Option<*mut u8> {
        let start = self.0[index].load(Relaxed);
        (start != 0).then_some(start as *mut u8)
    }

    /// Call `each` with every page from `at` to `end`, the part of it that is
    /// between them, and where that part starts counted from `at`.
    fn parts(at: usize, end: usize, mut each: impl FnMut(usize, usize, usize, usize)) {
        let mut from = at;
        while from < end {
            let inside = from % PAGE;
            let len = (PAGE - inside).min(end - from);
            each(from / PAGE, inside, len, from - at);
            from += len;
        }
    }

    /// Copy what is at `at` to `out`. Both ends are inside the largest file.
    pub fn read(&self, at: usize, out: &mut [u8]) {
        Self::parts(at, at + out.len(), |index, inside, len, done| {
            let out = &mut out[done..done + len];
            match self.page(index) {
                // SAFETY: the frame is this file's alone from `write` until
                // `cut`, tracked and so identity-mapped; `inside + len` is at
                // most one page. `out` is the caller's, never such a frame.
                Some(page) => unsafe {
                    core::ptr::copy_nonoverlapping(page.add(inside), out.as_mut_ptr(), len);
                },
                None => out.fill(0),
            }
        });
    }

    /// Put `bytes` at `at`. `false`, and nothing changes in the file, when there
    /// is no memory for all of them.
    pub fn write(&self, at: usize, bytes: &[u8]) -> bool {
        let end = at + bytes.len();
        let mut has_room = true;
        // First all the frames. One that stays without its bytes has zeros, as
        // it had without a frame, and `cut` gives it back with the others.
        Self::parts(at, end, |index, _, _, _| {
            if has_room && self.page(index).is_none() {
                match memory::alloc_zeroed_for_program() {
                    Some(frame) => {
                        self.0[index].store(frame.start_phys(), Relaxed);
                        HELD.fetch_add(1, Relaxed);
                    }
                    None => has_room = false,
                }
            }
        });
        if !has_room {
            return false;
        }
        Self::parts(at, end, |index, inside, len, done| {
            if let Some(page) = self.page(index) {
                let bytes = &bytes[done..done + len];
                // SAFETY: as in `read`, and nobody else has a reference to the
                // frame: none leaves this type.
                unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), page.add(inside), len) };
            }
        });
        true
    }

    /// Forget everything from `len` on: it reads as zeros, and the frames that
    /// held nothing else go back.
    pub fn cut(&self, len: usize) {
        for index in 0..PAGES {
            let Some(page) = self.page(index) else {
                continue;
            };
            let kept = len.saturating_sub(index * PAGE).min(PAGE);
            if kept == 0 {
                self.0[index].store(0, Relaxed);
                if let Some(frame) = Frame::from_phys(page as u64) {
                    memory::free(frame);
                    HELD.fetch_sub(1, Relaxed);
                }
            } else {
                // SAFETY: as in `write`; `kept` is at most one page.
                unsafe { core::ptr::write_bytes(page.add(kept), 0, PAGE - kept) };
            }
        }
    }
}
