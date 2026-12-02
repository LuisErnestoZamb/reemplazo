//! Range pre-checks for the bootloader-supplied Multiboot2 information
//! (MBI) structure — the kernel's safety contract before it hands the raw
//! pointer to `multiboot2::BootInformation::load`.
//!
//! The crate's `load` takes a *pointer*, not a slice: it has no buffer
//! length and trusts the caller that `addr..addr+total_size` is valid,
//! readable, identity-mapped memory. These checks are the only thing
//! enforcing that contract on our side (GRUB data is untrusted), so they
//! are pure arithmetic, `forbid(unsafe_code)` and host-tested here —
//! together with adversarial inputs to the crate's own parser
//! (`tests/hostile.rs`).
//!
//! What moved upstream with the `multiboot2` swap: the tag-sequence walk
//! (truncated tags, `size < 8`, missing end tag) — validated by the crate
//! within the declared `total_size`. What could *not* move: "declared
//! `total_size` ≤ the real buffer length", which a pointer API cannot
//! check; that stays this crate's job, bounded by [`MBI_MAX_BYTES`].
//!
//! [`check_module`] covers the other bootloader pointer the kernel
//! dereferences: a module tag's `mod_start..mod_end` byte range
//! (tag type 3, §3.6.4), capped by its *consumer* (the installer's
//! 1 MiB `bios_grub` partition for GRUB's artifacts, the download bound
//! for the kernel payload).

#![no_std]
#![forbid(unsafe_code)]

/// Highest `total_size` we'll read from a bootloader-supplied structure.
/// Real Multiboot2 info is a few KiB; 1 MiB is a generous sanity bound
/// that keeps the crate's pointer-based reads inside a known range.
pub const MBI_MAX_BYTES: usize = 1 << 20;

/// Why the handoff range was rejected (printed via `{:?}` on the kernel's
/// `FATAL: bad multiboot2 info` line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    /// `addr` is 0 or above the 4 GiB identity map. Unreachable by GRUB
    /// (EBX is 32-bit) — treat as invalid anyway.
    BadAddress { addr: u64 },
    /// `total_size` is outside `8..=MBI_MAX_BYTES`. Checked before any
    /// slice or pointer over the structure is built.
    BadTotalSize { total: usize },
    /// `addr + total_size` would cross the end of the 4 GiB identity map
    /// (the `checked_add` also folds `u64` overflow into this variant).
    CrossesMap { addr: u64, total: usize },
}

/// Check the handoff address alone. Must pass *before* the 4-byte
/// `total_size` read at `addr` (see `kernel/src/main.rs::read_mbi`).
pub fn check_addr(addr: u64) -> Result<(), RangeError> {
    if addr == 0 || addr > 0xFFFF_FFFF {
        return Err(RangeError::BadAddress { addr });
    }
    Ok(())
}

/// The full range contract, in the order `read_mbi` applies it: address
/// inside the identity map, `total_size` a sane length, whole structure
/// inside the map — all before any pointer over it is built.
pub fn check_range(addr: u64, total: usize) -> Result<(), RangeError> {
    check_addr(addr)?;
    if !(8..=MBI_MAX_BYTES).contains(&total) {
        return Err(RangeError::BadTotalSize { total });
    }
    if addr
        .checked_add(total as u64)
        .is_none_or(|end| end > 0x1_0000_0000)
    {
        return Err(RangeError::CrossesMap { addr, total });
    }
    Ok(())
}

/// Why a boot-module range was rejected (`FATAL: mbi:` in the kernel —
/// modules are only dereferenced when the installer needs their bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleError {
    /// `mod_start == 0`: address zero is never a valid module (it is
    /// reserved low memory, and a zero start usually means a malformed
    /// tag).
    NullStart,
    /// `mod_end == mod_start`: the tag describes an empty blob. GRUB
    /// never emits this for a real module file, so treat it as invalid.
    Empty { start: u32, end: u32 },
    /// `mod_end < mod_start`: the only way this happens is a corrupt or
    /// hostile tag (the `multiboot2` crate exposes both halves verbatim
    /// and its `module_size()` asserts on this case).
    Reversed { start: u32, end: u32 },
    /// The blob is bigger than the caller's hard cap. Callers pick a cap
    /// from the *consumer* (the 1 MiB `bios_grub` partition for GRUB's
    /// artifacts, the download bound for a kernel payload), never from
    /// the tag.
    TooLarge { len: usize, cap: usize },
}

/// Validate one Multiboot2 **module tag** range (tag type 3, §3.6.4) and
/// return its byte length.
///
/// The tag holds two 32-bit physical addresses; the kernel dereferences
/// the range as a byte slice, so this is the source-range safety contract,
/// in the same spirit as [`check_range`] for the MBI itself. [`check_copy`]
/// adds the destination and non-overlap checks before an early copy:
///
/// - `start != 0`, because zero is never a module and a zero start is a
///   corrupt tag;
/// - `end > start` (the crate's own `module_size()` panics on the
///   reverse; we refuse instead);
/// - the length fits the caller's hard `cap` — a size derived from the
///   consumer, so a hostile bootloader cannot make us copy or read an
///   unbounded blob;
/// - both halves are `u32`, so the range is inside the first 4 GiB,
///   i.e. inside `entry.S`'s identity map by construction.
///
/// Dependencies: none, pure arithmetic — host-tested with adversarial
/// ranges below.
pub fn check_module(start: u32, end: u32, cap: usize) -> Result<usize, ModuleError> {
    if start == 0 {
        return Err(ModuleError::NullStart);
    }
    let len = match end.cmp(&start) {
        core::cmp::Ordering::Less => return Err(ModuleError::Reversed { start, end }),
        core::cmp::Ordering::Equal => return Err(ModuleError::Empty { start, end }),
        core::cmp::Ordering::Greater => (end - start) as usize,
    };
    if len > cap {
        return Err(ModuleError::TooLarge { len, cap });
    }
    Ok(len)
}

/// Whether two half-open byte ranges `[start, end)` share any bytes.
/// Empty and reversed ranges contain no bytes and therefore never overlap.
pub fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < a_end && b_start < b_end && a_start < b_end && b_start < a_end
}

/// Why a boot-module copy was rejected before `copy_nonoverlapping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyError {
    /// `source_start + len` cannot be represented without wrapping.
    SourceOverflow { start: u64, len: u64 },
    /// `destination_start + len` cannot be represented without wrapping.
    DestinationOverflow { start: u64, len: u64 },
    /// The checked source and destination ranges share at least one byte.
    Overlap {
        source_start: u64,
        source_end: u64,
        destination_start: u64,
        destination_end: u64,
    },
}

/// Check the complete source and destination ranges of a module copy.
///
/// [`check_module`] bounds the source and its length; this adds the other
/// half of `copy_nonoverlapping`'s safety contract: checked end arithmetic
/// for both buffers and no byte in common. The caller still owns the
/// destination's validity and capacity (a kernel static for early capture).
pub fn check_copy(source_start: u64, destination_start: u64, len: u64) -> Result<(), CopyError> {
    let source_end = source_start
        .checked_add(len)
        .ok_or(CopyError::SourceOverflow {
            start: source_start,
            len,
        })?;
    let destination_end =
        destination_start
            .checked_add(len)
            .ok_or(CopyError::DestinationOverflow {
                start: destination_start,
                len,
            })?;
    if ranges_overlap(source_start, source_end, destination_start, destination_end) {
        return Err(CopyError::Overlap {
            source_start,
            source_end,
            destination_start,
            destination_end,
        });
    }
    Ok(())
}

// --- Neutral memory-map and boot-owned range validation (PORT-1) --------
//
// The kernel's neutral `BootInfo` (kernel/src/bootinfo.rs) is built by one
// loader adapter. These helpers are the arithmetic half of its contract and
// live here — `forbid(unsafe_code)` and host-tested — so hostile firmware
// input is exercised without booting a kernel.

/// One loader-reported memory area, in the raw form the validation helpers
/// operate on. It describes the half-open range `[base, base + length)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryArea {
    /// Physical base address of the area.
    pub base: u64,
    /// Area length in bytes.
    pub length: u64,
    /// Whether the loader marked the area available for general use.
    pub usable: bool,
}

/// Why a memory map or a boot-owned range was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationError {
    /// `base + length` does not fit in the 64-bit address space.
    Overflow { base: u64, length: u64 },
    /// A half-open range contains no bytes.
    Empty { start: u64, end: u64 },
    /// A range's end precedes its start.
    Reversed { start: u64, end: u64 },
    /// Two ranges that must be disjoint share at least one byte.
    Overlap {
        a_start: u64,
        a_end: u64,
        b_start: u64,
        b_end: u64,
    },
    /// A boot-owned range is not fully contained in any reported area: the
    /// loader never accounted for the memory it handed over.
    Unaccounted { start: u64, end: u64 },
}

/// Exclusive end of `[start, start + length)`, refusing address overflow.
pub fn checked_end(start: u64, length: u64) -> Result<u64, ValidationError> {
    start.checked_add(length).ok_or(ValidationError::Overflow {
        base: start,
        length,
    })
}

/// Validate the shape of one half-open range `[start, end)`.
pub fn check_bounds(start: u64, end: u64) -> Result<(), ValidationError> {
    match end.cmp(&start) {
        core::cmp::Ordering::Less => Err(ValidationError::Reversed { start, end }),
        core::cmp::Ordering::Equal => Err(ValidationError::Empty { start, end }),
        core::cmp::Ordering::Greater => Ok(()),
    }
}

/// Validate a whole loader memory map: every area has a representable,
/// non-empty range and no two areas overlap. An empty map is accepted here —
/// it simply accounts for nothing, so [`check_accounted`] refuses every
/// boot-owned range handed over with it.
pub fn validate_memory_map(areas: &[MemoryArea]) -> Result<(), ValidationError> {
    for (index, area) in areas.iter().enumerate() {
        let end = checked_end(area.base, area.length)?;
        check_bounds(area.base, end)?;
        for other in &areas[..index] {
            let other_end = checked_end(other.base, other.length)?;
            if ranges_overlap(other.base, other_end, area.base, end) {
                return Err(ValidationError::Overlap {
                    a_start: other.base,
                    a_end: other_end,
                    b_start: area.base,
                    b_end: end,
                });
            }
        }
    }
    Ok(())
}

/// Require a boot-owned range to be fully covered by the reported areas.
///
/// Coverage is the **union** of the areas, not containment in a single one:
/// firmware may split one physical region into several adjacent map entries,
/// and a boot-owned range that spans such a split is still accounted for.
/// "Covered by usable RAM" is deliberately *not* the rule either — firmware
/// may legitimately mark its own handoff data reserved. What is never
/// acceptable is memory the map does not describe at all (a gap in the
/// coverage): the allocator could not know who owns it.
pub fn check_accounted(start: u64, end: u64, areas: &[MemoryArea]) -> Result<(), ValidationError> {
    check_bounds(start, end)?;
    // Greedy union walk: extend the covered prefix with every area that
    // starts at or before it, until the whole range is covered. Each round
    // strictly advances `covered`, so this terminates.
    let mut covered = start;
    while covered < end {
        let mut extended = covered;
        for area in areas {
            let Some(area_end) = area.base.checked_add(area.length) else {
                continue; // an area that cannot even describe its own end is unusable
            };
            if area.base <= covered && area_end > extended {
                extended = area_end;
            }
        }
        if extended == covered {
            return Err(ValidationError::Unaccounted { start, end });
        }
        covered = extended;
    }
    Ok(())
}

/// Require every boot-owned range to be well-formed and pairwise disjoint.
/// Ranges are half-open `(start, end)` pairs, so touching neighbours are fine.
pub fn check_disjoint(ranges: &[(u64, u64)]) -> Result<(), ValidationError> {
    for (index, &(start, end)) in ranges.iter().enumerate() {
        check_bounds(start, end)?;
        for &(other_start, other_end) in &ranges[..index] {
            if ranges_overlap(other_start, other_end, start, end) {
                return Err(ValidationError::Overlap {
                    a_start: other_start,
                    a_end: other_end,
                    b_start: start,
                    b_end: end,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GRUB's usual MBI location (just above 1 MiB).
    const LOW: u64 = 0x10_0000;

    #[test]
    fn accepts_a_sane_handoff() {
        assert_eq!(check_addr(LOW), Ok(()));
        // inclusive bounds on both sides
        assert_eq!(check_range(LOW, 8), Ok(()));
        assert_eq!(check_range(LOW, MBI_MAX_BYTES), Ok(()));
        // tightest fit that still ends exactly at the 4 GiB map end
        assert_eq!(check_range(0x1_0000_0000 - 48, 48), Ok(()));
    }

    #[test]
    fn rejects_null_and_out_of_map_addresses() {
        assert_eq!(check_addr(0), Err(RangeError::BadAddress { addr: 0 }));
        // one byte past the identity map
        assert_eq!(
            check_addr(0x1_0000_0000),
            Err(RangeError::BadAddress {
                addr: 0x1_0000_0000
            })
        );
        assert_eq!(
            check_addr(u64::MAX),
            Err(RangeError::BadAddress { addr: u64::MAX })
        );
        // the 4 GiB boundary itself is in-map; the end check rejects it
        assert_eq!(check_addr(0xFFFF_FFFF), Ok(()));
    }

    #[test]
    fn rejects_tiny_or_oversized_total() {
        for total in [0usize, 1, 7, MBI_MAX_BYTES + 1, usize::MAX] {
            assert_eq!(
                check_range(LOW, total),
                Err(RangeError::BadTotalSize { total }),
                "total={total}"
            );
        }
    }

    #[test]
    fn rejects_total_that_crosses_the_identity_map() {
        // starts in-map, ends 4 KiB past it
        assert_eq!(
            check_range(0xFFFF_F000, 0x2000),
            Err(RangeError::CrossesMap {
                addr: 0xFFFF_F000,
                total: 0x2000
            })
        );
        // topmost in-map byte: addr ok, addr+total not
        assert_eq!(
            check_range(0xFFFF_FFFF, 8),
            Err(RangeError::CrossesMap {
                addr: 0xFFFF_FFFF,
                total: 8
            })
        );
    }

    // --- module tags (tag type 3) -------------------------------------

    #[test]
    fn accepts_a_sane_module_range_and_returns_its_length() {
        // 152 KiB GRUB blob just above 1 MiB, a 2 MiB kernel payload
        assert_eq!(check_module(0x10_0000, 0x12_6000, 4 << 20), Ok(0x2_6000));
        assert_eq!(check_module(0x20_0000, 0x40_0000, 2 << 20), Ok(2 << 20));
        // one byte is a legal (if useless) module; the consumer decides
        // whether that is enough
        assert_eq!(check_module(0x1000, 0x1001, 1), Ok(1));
        // the highest representable in-map range
        assert_eq!(check_module(1, 0xFFFF_FFFF, 0xFFFF_FFFE), Ok(0xFFFF_FFFE));
    }

    #[test]
    fn rejects_null_start_before_anything_else() {
        for (start, end) in [(0u32, 0u32), (0, 1), (0, 0xFFFF_FFFF)] {
            assert_eq!(
                check_module(start, end, 1 << 20),
                Err(ModuleError::NullStart),
                "start={start} end={end}"
            );
        }
    }

    #[test]
    fn rejects_empty_and_reversed_ranges() {
        for start in [1u32, 0x1000, 0xFFFF_FFFE, 0xFFFF_FFFF] {
            assert_eq!(
                check_module(start, start, usize::MAX),
                Err(ModuleError::Empty { start, end: start }),
                "start={start}"
            );
        }
        for (start, end) in [
            (2u32, 1u32),
            (0x1000, 0x0FFF),
            (0xFFFF_FFFF, 0),
            (0xFFFF_FFFF, 0xFFFF_FFFE),
        ] {
            // reversal is detected before the cap, whatever the cap is
            assert_eq!(
                check_module(start, end, 1),
                Err(ModuleError::Reversed { start, end }),
                "start={start} end={end}"
            );
        }
    }

    #[test]
    fn enforces_the_callers_cap_exactly() {
        let (start, cap) = (0x10_0000u32, 0x2_6000usize);
        let end = start + cap as u32;
        // exactly at the cap is accepted…
        assert_eq!(check_module(start, end, cap), Ok(cap));
        // …one byte over is refused with both numbers for the log line
        assert_eq!(
            check_module(start, end + 1, cap),
            Err(ModuleError::TooLarge { len: cap + 1, cap })
        );
        // a zero cap cannot accept any real module
        assert_eq!(
            check_module(start, start + 1, 0),
            Err(ModuleError::TooLarge { len: 1, cap: 0 })
        );
    }

    #[test]
    fn a_whole_4gib_module_never_wraps() {
        // start=1, end=u32::MAX: the length is computed in u32 (no
        // overflow), then compared with the cap as usize
        assert_eq!(check_module(1, u32::MAX, usize::MAX), Ok(0xFFFF_FFFE));
        assert_eq!(
            check_module(1, u32::MAX, 0xFFFF_FFFD),
            Err(ModuleError::TooLarge {
                len: 0xFFFF_FFFE,
                cap: 0xFFFF_FFFD
            })
        );
    }

    // --- copy destinations (copy_nonoverlapping's aliasing contract) ---

    #[test]
    fn copy_ranges_allow_disjoint_and_adjacent_buffers() {
        for (source, destination) in [
            (0x1000, 0x2000),
            (0x2000, 0x1000),
            (0x1000, 0x1100),
            (0x1100, 0x1000),
        ] {
            assert_eq!(
                check_copy(source, destination, 0x100),
                Ok(()),
                "source={source:#x} destination={destination:#x}"
            );
        }
        // A zero-length copy has two empty ranges, even at one address.
        assert_eq!(check_copy(0x1000, 0x1000, 0), Ok(()));
    }

    #[test]
    fn copy_ranges_reject_identical_and_partial_overlaps() {
        for (source, destination) in [
            (0x1000, 0x1000),
            (0x1000, 0x1080),
            (0x1080, 0x1000),
            (0x1000, 0x10FF),
            (0x10FF, 0x1000),
        ] {
            assert!(
                matches!(
                    check_copy(source, destination, 0x100),
                    Err(CopyError::Overlap { .. })
                ),
                "source={source:#x} destination={destination:#x}"
            );
        }
    }

    #[test]
    fn copy_range_overlap_handles_empty_and_reversed_ranges() {
        assert!(ranges_overlap(0x1000, 0x1100, 0x1080, 0x1200));
        assert!(ranges_overlap(0x1080, 0x1200, 0x1000, 0x1100));
        assert!(!ranges_overlap(0x1000, 0x1100, 0x1100, 0x1200));
        assert!(!ranges_overlap(0x1005, 0x1005, 0x1000, 0x1100));
        assert!(!ranges_overlap(0x1100, 0x1000, 0, 0x2000));
    }

    #[test]
    fn copy_range_end_arithmetic_cannot_wrap() {
        assert_eq!(
            check_copy(u64::MAX - 3, 0, 4),
            Err(CopyError::SourceOverflow {
                start: u64::MAX - 3,
                len: 4
            })
        );
        assert_eq!(
            check_copy(0, u64::MAX - 3, 4),
            Err(CopyError::DestinationOverflow {
                start: u64::MAX - 3,
                len: 4
            })
        );
        // An end exactly at u64::MAX is representable and does not wrap.
        assert_eq!(check_copy(u64::MAX - 4, 0, 4), Ok(()));
        assert_eq!(check_copy(u64::MAX, u64::MAX, 0), Ok(()));
    }

    // --- neutral memory map / boot-owned ranges (PORT-1) -----------------

    const AREA: MemoryArea = MemoryArea {
        base: 0x10_0000,
        length: 0x20_0000,
        usable: true,
    };

    #[test]
    fn memory_map_accepts_adjacent_and_reserved_areas() {
        let areas = [
            AREA,
            MemoryArea {
                base: 0x30_0000,
                length: 0x1000,
                usable: false,
            },
            MemoryArea {
                base: 0x40_0000,
                length: 0x1000,
                usable: true,
            },
        ];
        assert_eq!(validate_memory_map(&areas), Ok(()));
        // No areas is not itself malformed: nothing is accounted for either.
        assert_eq!(validate_memory_map(&[]), Ok(()));
    }

    #[test]
    fn memory_map_rejects_area_end_overflow() {
        let areas = [MemoryArea {
            base: u64::MAX - 0xFFF,
            length: 0x2000,
            usable: true,
        }];
        assert_eq!(
            validate_memory_map(&areas),
            Err(ValidationError::Overflow {
                base: u64::MAX - 0xFFF,
                length: 0x2000
            })
        );
        // The tightest representable area still fits.
        assert_eq!(checked_end(u64::MAX - 4, 4), Ok(u64::MAX));
    }

    #[test]
    fn memory_map_rejects_empty_areas() {
        let areas = [MemoryArea {
            base: 0x1000,
            length: 0,
            usable: true,
        }];
        assert_eq!(
            validate_memory_map(&areas),
            Err(ValidationError::Empty {
                start: 0x1000,
                end: 0x1000
            })
        );
    }

    #[test]
    fn memory_map_rejects_overlapping_areas() {
        for (a, b) in [(0x1000u64, 0x1800u64), (0x1800, 0x1000)] {
            let areas = [
                MemoryArea {
                    base: a,
                    length: 0x1000,
                    usable: true,
                },
                MemoryArea {
                    base: b,
                    length: 0x1000,
                    usable: false,
                },
            ];
            assert!(
                matches!(
                    validate_memory_map(&areas),
                    Err(ValidationError::Overlap { .. })
                ),
                "a={a:#x} b={b:#x}"
            );
        }
    }

    #[test]
    fn boot_ranges_reject_reversed_and_empty_bounds() {
        assert_eq!(
            check_bounds(0x2000, 0x1000),
            Err(ValidationError::Reversed {
                start: 0x2000,
                end: 0x1000
            })
        );
        assert_eq!(
            check_bounds(0x1000, 0x1000),
            Err(ValidationError::Empty {
                start: 0x1000,
                end: 0x1000
            })
        );
        assert_eq!(check_bounds(0x1000, 0x1001), Ok(()));
        // The same shapes are refused inside a boot-owned range list.
        assert_eq!(
            check_disjoint(&[(0x2000, 0x1000)]),
            Err(ValidationError::Reversed {
                start: 0x2000,
                end: 0x1000
            })
        );
        assert!(matches!(
            check_accounted(0x2000, 0x1000, &[AREA]),
            Err(ValidationError::Reversed { .. })
        ));
    }

    #[test]
    fn boot_owned_ranges_must_be_accounted() {
        // Whole area, a prefix of it, and a single byte inside it all count.
        assert_eq!(check_accounted(0x10_0000, 0x30_0000, &[AREA]), Ok(()));
        assert_eq!(check_accounted(0x10_0000, 0x10_1000, &[AREA]), Ok(()));
        assert_eq!(check_accounted(0x2F_FFFF, 0x30_0000, &[AREA]), Ok(()));
        // Straddling the area's end, living past it, and an empty map are
        // all unaccounted: the loader never described that memory.
        for (start, end) in [
            (0x2F_F000u64, 0x30_1000u64),
            (0x30_0000, 0x30_1000),
            (0, 0x1000),
        ] {
            assert_eq!(
                check_accounted(start, end, &[AREA]),
                Err(ValidationError::Unaccounted { start, end }),
                "start={start:#x} end={end:#x}"
            );
        }
        assert_eq!(
            check_accounted(0x1000, 0x2000, &[]),
            Err(ValidationError::Unaccounted {
                start: 0x1000,
                end: 0x2000
            })
        );
        // A reserved (non-usable) area still accounts for boot-owned memory.
        let reserved = [MemoryArea {
            usable: false,
            ..AREA
        }];
        assert_eq!(check_accounted(0x10_0000, 0x30_0000, &reserved), Ok(()));
        // Adjacent areas cover a range that spans the split: the union is
        // what the loader described, not one entry.
        let split = [
            MemoryArea {
                base: 0x1000,
                length: 0x1000,
                usable: true,
            },
            MemoryArea {
                base: 0x2000,
                length: 0x1000,
                usable: true,
            },
        ];
        assert_eq!(check_accounted(0x1000, 0x3000, &split), Ok(()));
        // A gap between two areas is not covered: the middle bytes are
        // memory the loader never described.
        let gapped = [
            MemoryArea {
                base: 0x1000,
                length: 0x1000,
                usable: true,
            },
            MemoryArea {
                base: 0x3000,
                length: 0x1000,
                usable: true,
            },
        ];
        assert_eq!(
            check_accounted(0x1000, 0x4000, &gapped),
            Err(ValidationError::Unaccounted {
                start: 0x1000,
                end: 0x4000
            })
        );
        assert_eq!(
            check_accounted(0x1800, 0x2800, &gapped),
            Err(ValidationError::Unaccounted {
                start: 0x1800,
                end: 0x2800
            })
        );
    }

    #[test]
    fn real_firmware_maps_account_for_boot_owned_ranges() {
        // Pins the invariant that makes [`check_accounted`] safe to enforce:
        // GRUB/SeaBIOS load the kernel image, the modules and the MBI only
        // into memory the E820 map marks available, and GRUB passes the full
        // E820 map through (usable and reserved entries alike). So the union
        // of the reported areas always covers every boot-owned range — the
        // rule refuses hostile loaders, not real firmware. The shapes below
        // are representative SeaBIOS/QEMU and Core2-era laptop tables (the
        // exact Apple BIOS-emulation table is only verifiable on hardware).
        //
        // GRUB placements from a real boot: kernel linked at 2 MiB
        // (~0x1A51000 bytes of image), MBI in low conventional memory, the
        // installer ISO's `grubpayload` + `payload` modules right after the
        // kernel image.
        const KERNEL: (u64, u64) = (0x20_0000, 0x1C5_1000);
        const MODULES: [(u64, u64); 2] = [(0x1C5_1000, 0x1EB_1000), (0x1EB_1000, 0x3EB_1000)];
        let qemu_256m = [
            MemoryArea {
                base: 0,
                length: 0x9_FC00,
                usable: true,
            },
            MemoryArea {
                base: 0x9_FC00,
                length: 0x400,
                usable: false,
            }, // EBDA
            MemoryArea {
                base: 0xF_0000,
                length: 0x1_0000,
                usable: false,
            }, // BIOS ROM
            MemoryArea {
                base: 0x10_0000,
                length: 0xFEED_E000,
                usable: true,
            },
            MemoryArea {
                base: 0xFFFE_0000,
                length: 0x2_0000,
                usable: false,
            },
        ];
        let owned = [
            (0x9000u64, 0x9200u64), // MBI in low conventional memory
            KERNEL,
            MODULES[0],
            MODULES[1],
        ];
        for &(start, end) in &owned {
            assert_eq!(
                check_accounted(start, end, &qemu_256m),
                Ok(()),
                "QEMU/SeaBIOS map refuses {start:#x}..{end:#x}"
            );
        }

        // MacBook2,1-style table: 2.9 GiB usable above 1 MiB, the GMA950's
        // stolen-RAM hole reserved inside it, ACPI NVS/reclaimable entries
        // (recorded with usable=false), and firmware ROM at the top.
        let macbook21 = [
            MemoryArea {
                base: 0,
                length: 0x9_FC00,
                usable: true,
            },
            MemoryArea {
                base: 0x9_FC00,
                length: 0x400,
                usable: false,
            },
            MemoryArea {
                base: 0xE_0000,
                length: 0x2_0000,
                usable: false,
            },
            MemoryArea {
                base: 0x10_0000,
                length: 0x3F3_EF000,
                usable: true,
            },
            MemoryArea {
                base: 0x3F4_EF000,
                length: 0x1_11000,
                usable: false,
            }, // GMA950 UMA
            MemoryArea {
                base: 0x3F6_00000,
                length: 0x9_00000,
                usable: false,
            }, // ACPI NVS
            MemoryArea {
                base: 0x3FF_00000,
                length: 0x1_00000,
                usable: true,
            },
            MemoryArea {
                base: 0xFEE_00000,
                length: 0x1_00000,
                usable: false,
            },
        ];
        for &(start, end) in &owned {
            assert_eq!(
                check_accounted(start, end, &macbook21),
                Ok(()),
                "MacBook2,1-style map refuses {start:#x}..{end:#x}"
            );
        }

        // A firmware that splits one usable region into adjacent entries the
        // kernel image straddles (or that emits areas in any order) must not
        // change the verdict: coverage is the union, and the walk is order-
        // independent.
        let split = [
            MemoryArea {
                base: 0x10_0000,
                length: 0x10_0000,
                usable: true,
            },
            MemoryArea {
                base: 0,
                length: 0x10_0000,
                usable: true,
            },
        ];
        assert_eq!(check_accounted(0x0, 0x20_0000, &split), Ok(()));
        let descending = [
            MemoryArea {
                base: 0x10_0000,
                length: 0x10_0000,
                usable: true,
            },
            // A lower area emitted after the upper one; together the two
            // cover 0x2000..0x200000 with no gap.
            MemoryArea {
                base: 0x2000,
                length: 0xFE_000,
                usable: true,
            },
        ];
        assert_eq!(check_accounted(0x2000, 0x20_0000, &descending), Ok(()));
    }

    #[test]
    fn boot_owned_ranges_must_be_disjoint() {
        assert_eq!(
            check_disjoint(&[(0x1000, 0x2000), (0x2000, 0x3000), (0x3000, 0x3001)]),
            Ok(())
        );
        assert_eq!(check_disjoint(&[]), Ok(()));
        for ranges in [
            &[(0x1000u64, 0x2000u64), (0x1000, 0x2000)][..],
            &[(0x1000, 0x2000), (0x1FFF, 0x3000)][..],
            &[(0x1000, 0x2000), (0x3000, 0x4000), (0x1800, 0x2800)][..],
        ] {
            assert!(
                matches!(check_disjoint(ranges), Err(ValidationError::Overlap { .. })),
                "ranges={ranges:?}"
            );
        }
    }
}
