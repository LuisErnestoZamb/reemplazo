//! Block cache layer for read acceleration.
//!
//! A bounded 4 MiB read-only LRU cache sitting above the block layer to
//! accelerate reads while writes bypass it. The cache is invalidated
//! on overlapping writes and device changes.
//!
//! ## Design
//!
//! - Fixed capacity: 4 MiB = 8192 sectors (512 bytes each)
//! - LRU eviction: array with LRU/MRU ordering (front = LRU, back = MRU)
//! - Read-only: writes bypass the cache entirely
//! - Invalidated entries are marked with LBA = 0xFFFFFFFF, not compacted
//! - Per-device/per-mount: cache is tied to a specific disk instance
//! - Interior mutability: uses UnsafeCell for `&self` interface (safe under IF=0 during syscalls)

use crate::ata;
use alloc::boxed::Box;
use alloc::vec;
use core::cell::UnsafeCell;

/// 8192 sectors = 4 MiB at 512 bytes per sector
const CACHE_MAX_SECTORS: usize = 8192;
/// The heap-backed array must fit the fixed kernel heap alongside the
/// live proof's other allocations (the same half-heap rule the push
/// pack's cap uses).
const _: () = assert!(
    (CACHE_MAX_SECTORS * core::mem::size_of::<CacheLine>()) as u64 <= crate::heap::HEAP_BYTES / 2
);

/// A single cache line holding 512 bytes of sector data.
/// An LBA of 0xFFFFFFFF indicates an invalid/tombstoned entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheLine {
    lba: u32,
    data: [u8; 512],
}

impl CacheLine {
    const INVALID: Self = Self {
        lba: 0xFFFFFFFF,
        data: [0u8; 512],
    };

    fn valid(lba: u32, data: [u8; 512]) -> Self {
        Self { lba, data }
    }

    fn is_valid(&self) -> bool {
        self.lba != 0xFFFFFFFF
    }
}

/// LRU block cache for a single disk device.
/// Fixed 4 MiB capacity with simple array-based LRU ordering.
///
/// # Safety
///
/// Cache access is only performed during syscall handling with IF=0,
/// ensuring no concurrent access from interrupt handlers or other threads.
pub struct BlockCache<'a> {
    /// The disk being cached
    disk: &'a ata::Disk,
    /// Cache lines wrapped in UnsafeCell for interior mutability.
    ///
    /// **Heap-backed, deliberately**: the array is 4 MiB (8192 × 516 B)
    /// and the boot stack is 128 KiB — a value-type field put this in
    /// `fs::prove`'s frame and smashed the stack (triple fault, silent
    /// hang) on every disk-attached boot. `vec![…]` fills the allocation
    /// element-by-element, so no 4 MiB temporary is built anywhere on
    /// the stack either (the const `CacheLine::INVALID` is promoted to
    /// `.rodata`).
    lines: UnsafeCell<Box<[CacheLine]>>,
    /// Number of valid entries
    count: UnsafeCell<usize>,
}

impl<'a> BlockCache<'a> {
    /// Create a new empty cache for the given disk.
    pub fn new(disk: &'a ata::Disk) -> Self {
        Self {
            disk,
            lines: UnsafeCell::new(vec![CacheLine::INVALID; CACHE_MAX_SECTORS].into_boxed_slice()),
            count: UnsafeCell::new(0),
        }
    }

    /// Read sectors from cache or underlying disk.
    /// Cache hits go through, misses are filled into the cache.
    /// Returns false on any I/O error.
    pub fn read_sectors(&self, lba: u32, buf: &mut [u8]) -> bool {
        let count = buf.len() / 512;
        if buf.is_empty() || !buf.len().is_multiple_of(512) || count > 256 {
            return false;
        }

        // Process each sector
        for i in 0..count {
            let sector_lba = lba + i as u32;
            let sector = buf.get_mut(i * 512..i * 512 + 512).unwrap();

            // Check cache hit
            if let Some(cached_data) = self.find_and_move_to_mru(sector_lba) {
                sector.copy_from_slice(&cached_data);
            } else {
                // Cache miss - read from disk
                let mut tmp = [0u8; 512];
                if !self.disk.read_sectors(sector_lba, &mut tmp) {
                    return false;
                }
                sector.copy_from_slice(&tmp);
                // Insert into cache
                self.insert(sector_lba, &tmp);
            }
        }
        true
    }

    /// Write sectors - bypasses cache and invalidates overlapping entries.
    /// Returns false on any I/O error.
    pub fn write_sectors(&self, lba: u32, buf: &[u8]) -> bool {
        let count = buf.len() / 512;
        if buf.is_empty() || !buf.len().is_multiple_of(512) || count > 256 {
            return false;
        }

        // Invalidate overlapping cache entries
        self.invalidate_range(lba, count as u32);

        // Write to disk (bypass cache)
        self.disk.write_sectors(lba, buf)
    }

    /// Find a valid entry for the given LBA and move it to MRU position.
    /// Returns the data on hit, None on miss.
    fn find_and_move_to_mru(&self, lba: u32) -> Option<[u8; 512]> {
        // SAFETY: This is called during syscall handling with IF=0.
        // No interrupt can access the cache concurrently.
        let lines = unsafe { &mut *self.lines.get() };
        let count = unsafe { *self.count.get() };

        // Linear search (cache is small, 8192 entries)
        let pos = lines[..count]
            .iter()
            .position(|line| line.lba == lba && line.is_valid())?;

        // Move to MRU: shift elements left, place at end
        if pos != count - 1 {
            let data = lines[pos].data;
            for i in pos..count - 1 {
                lines[i] = lines[i + 1];
            }
            lines[count - 1] = CacheLine::valid(lba, data);
        }

        Some(lines[count - 1].data)
    }

    /// Insert a sector into the cache, evicting LRU if full.
    fn insert(&self, lba: u32, data: &[u8; 512]) {
        // SAFETY: This is called during syscall handling with IF=0.
        let lines = unsafe { &mut *self.lines.get() };
        let count = unsafe { *self.count.get() };

        // First check if already present
        let pos = lines[..count]
            .iter()
            .position(|line| line.lba == lba && line.is_valid());

        if let Some(pos) = pos {
            // Already cached - move to MRU
            if pos != count - 1 {
                let data_copy = lines[pos].data;
                for i in pos..count - 1 {
                    lines[i] = lines[i + 1];
                }
                lines[count - 1] = CacheLine::valid(lba, data_copy);
            }
            return;
        }

        // New entry: check if at capacity
        if count >= CACHE_MAX_SECTORS {
            // Evict LRU (first valid entry from front)
            let mut lru_pos = 0;
            while lru_pos < count && !lines[lru_pos].is_valid() {
                lru_pos += 1;
            }
            if lru_pos < count {
                // Shift all lines after lru_pos left by one
                for i in lru_pos..count - 1 {
                    lines[i] = lines[i + 1];
                }
            }
            // Insert at count-1 position
            lines[count - 1] = CacheLine::valid(lba, *data);
        } else {
            // Insert at end (MRU position)
            lines[count] = CacheLine::valid(lba, *data);
            unsafe { *self.count.get() = count + 1 };
        }
    }

    /// Invalidate all cache lines that overlap with the given LBA range.
    /// LBA range is [start_lba, start_lba + n_sectors).
    fn invalidate_range(&self, start_lba: u32, n_sectors: u32) {
        let end_lba = start_lba.saturating_add(n_sectors);
        // SAFETY: This is called during syscall handling with IF=0.
        let lines = unsafe { &mut *self.lines.get() };
        let count = unsafe { *self.count.get() };

        for line in &mut lines[..count] {
            if line.is_valid() && Self::lba_range_overlaps(line.lba, 1, start_lba, end_lba) {
                *line = CacheLine::INVALID;
            }
        }
        // Re-compact valid entries to front (move invalid entries to back)
        self.compact();
    }

    /// Check if a single-sector range overlaps with a multi-sector range.
    const fn lba_range_overlaps(
        single_lba: u32,
        single_count: u32,
        range_start: u32,
        range_end: u32,
    ) -> bool {
        let single_end = single_lba.saturating_add(single_count);
        single_lba < range_end && range_start < single_end
    }

    /// Compact the cache: move valid entries to front, invalid to back.
    fn compact(&self) {
        // SAFETY: This is called during syscall handling with IF=0.
        let lines = unsafe { &mut *self.lines.get() };
        let count = unsafe { *self.count.get() };

        let mut write_pos = 0;
        for read_pos in 0..count {
            if lines[read_pos].is_valid() {
                if read_pos != write_pos {
                    lines[write_pos] = lines[read_pos];
                }
                write_pos += 1;
            }
        }
        // Fill the rest with invalid entries (`take(count).skip(pos)`
        // is exactly `write_pos..count`, without the index — clippy's
        // needless_range_loop, pre-existing in D-38's 595c428).
        for line in lines.iter_mut().take(count).skip(write_pos) {
            *line = CacheLine::INVALID;
        }
        unsafe { *self.count.get() = write_pos };
    }

    /// Invalidate the entire cache.
    /// Called on device change or re-mount.
    #[allow(dead_code)] // Used for re-mount scenarios
    pub fn invalidate_all(&self) {
        unsafe { *self.count.get() = 0 };
    }
}
