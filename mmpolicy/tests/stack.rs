//! The size of a program's stack, its guard and its arguments (issue #95).

use mmpolicy::budget::Reserve;
use mmpolicy::stack::{
    ARGV_PART, HEADER_BYTES, MAX, MAX_RECORD, MIN, PART, Stack, argv_fits, size,
};
use mmpolicy::{MAX_SURFACE_SPAN_BYTES, PAGE_SIZE, STACK_GUARD_BYTES, mapping_window};

const USER_BASE: u64 = 1 << 39;
const USER_END: u64 = USER_BASE + (1 << 30);

fn stack(size: u64) -> Stack {
    Stack::below(USER_END, size, USER_BASE).expect("it fits")
}

#[test]
fn the_size_is_a_part_of_the_free_memory_between_two_bounds() {
    let least = MIN / PAGE_SIZE * PART;
    let most = MAX / PAGE_SIZE * PART;
    for (available, wanted) in [
        (0, MIN),
        (1, MIN),
        (least - 1, MIN),
        (least, MIN),
        (least + PART - 1, MIN),
        (least + PART, MIN + PAGE_SIZE),
        (most - 1, MAX - PAGE_SIZE),
        (most, MAX),
        (most + PART, MAX),
        (u64::MAX, MAX),
    ] {
        assert_eq!(size(available), wanted, "{available} frames");
    }
    // The bounds in the issue's words: 64 KiB up to 16 MiB, 8 MiB from 2 GiB on.
    assert_eq!((MIN, MAX), (64 << 10, 8 << 20));
    assert_eq!((least * PAGE_SIZE, most * PAGE_SIZE), (16 << 20, 2 << 30));
}

#[test]
fn the_size_is_whole_pages_and_grows_with_the_memory() {
    let mut last = 0;
    for available in 0..MAX / PAGE_SIZE * PART + 2 * PART {
        let size = size(available);
        assert!(size.is_multiple_of(PAGE_SIZE));
        assert!((MIN..=MAX).contains(&size) && size >= last);
        // Rounded down: never more than its part, but for the least.
        assert!(size == MIN || size * PART <= available * PAGE_SIZE);
        last = size;
    }
}

/// Map a stack from a machine with `free` frames, of which the kernel keeps
/// `reserve`, as the kernel's loader does. The answer, and the pages mapped.
fn load(size: u64, mut free: u64, reserve: u64) -> (Result<(), &'static str>, Vec<u64>) {
    let reserve = Reserve::from_frames(reserve);
    let mut pages = Vec::new();
    let result = stack(size).map(|page| {
        if reserve.available(free) == 0 {
            return Err("no frames");
        }
        free -= 1;
        pages.push(page);
        Ok(())
    });
    (result, pages)
}

#[test]
fn one_frame_too_few_is_a_refusal_and_not_a_smaller_stack() {
    for size in [MIN, MIN + PAGE_SIZE, MAX] {
        let needed = size / PAGE_SIZE;
        let (result, pages) = load(size, 100 + needed, 100);
        assert_eq!(result, Ok(()));
        let all: Vec<_> = (0..needed)
            .map(|n| USER_END - size + n * PAGE_SIZE)
            .collect();
        assert_eq!(pages, all, "every page once, up to the end");

        for missing in [1, needed] {
            let (result, _) = load(size, 100 + needed - missing, 100);
            assert_eq!(result, Err("no frames"));
        }
    }
    // The least is also asked for when nothing is free, and then refused.
    assert_eq!(load(size(0), 0, 0).0, Err("no frames"));
}

#[test]
fn nothing_can_be_mapped_in_the_guard() {
    let image_end = USER_BASE + 16 * PAGE_SIZE;
    for size in [MIN, MIN + PAGE_SIZE, 1 << 20, MAX] {
        let stack = stack(size);
        assert_eq!(stack.guard() + PAGE_SIZE, stack.base);
        let (_, pages) = load(size, u64::MAX, 0);
        assert!(!pages.contains(&stack.guard()));

        // What `mmap` and the surfaces after it can reach, with a small program
        // and with the largest one that the loader takes.
        for image_end in [image_end, stack.guard()] {
            let window = mapping_window(
                USER_BASE, USER_END, USER_BASE, image_end, stack.base, stack.top,
            )
            .unwrap();
            assert!(window.limit() <= stack.guard());
            let surfaces_end = stack.base - STACK_GUARD_BYTES;
            assert!(surfaces_end <= stack.guard());
            if window.limit() > window.start() {
                assert!(window.limit() + MAX_SURFACE_SPAN_BYTES <= surfaces_end);
            }
        }
    }
}

#[test]
fn a_stack_that_is_not_whole_pages_or_has_no_room_is_refused() {
    for (top, size) in [
        (USER_END, 0),
        (USER_END, MIN + 1),
        (USER_END - 1, MIN),
        (USER_END, USER_END + PAGE_SIZE),
        // The guard does not fit.
        (USER_BASE + MIN + STACK_GUARD_BYTES - PAGE_SIZE, MIN),
    ] {
        assert_eq!(Stack::below(top, size, USER_BASE), None, "{top:#x} {size}");
    }
    assert!(Stack::below(USER_BASE + MIN + STACK_GUARD_BYTES, MIN, USER_BASE).is_some());
}

#[test]
fn the_arguments_are_above_where_the_program_starts() {
    let empty = stack(MIN);
    assert_eq!(empty.start, USER_END - HEADER_BYTES);
    assert!(empty.start.is_multiple_of(16));
    for size in [MIN, MAX] {
        let stack = stack(size);
        let most = (size / ARGV_PART).min(MAX_RECORD - 10);
        for len in [1, 15, 16, 17, 4096, most] {
            assert!(argv_fits(size, 1, len));
            let (strings, started) = stack.with_strings(len);
            assert_eq!(strings + len, USER_END - HEADER_BYTES);
            assert!(started.start <= strings && strings - started.start < 16);
            assert!(started.start.is_multiple_of(16));
            assert_eq!((started.base, started.top), (stack.base, stack.top));
            // At least half of the stack is left to run.
            assert!(started.start - stack.base >= size / 2);
        }
    }
}

#[test]
fn the_arguments_take_a_quarter_of_the_stack_and_fit_in_the_record() {
    // The smallest stack: 16 KiB, however many they are.
    for argc in [1, 503, 16 * 1024] {
        assert!(argv_fits(MIN, argc, 16 * 1024));
        assert!(!argv_fits(MIN, argc, 16 * 1024 + 1));
    }
    // It follows the size of this process's stack.
    let larger = MIN + 4 * PAGE_SIZE;
    assert!(argv_fits(larger, 1, larger / 4));
    assert!(!argv_fits(larger, 1, larger / 4 + 1));
    // In a large one the record's 16-bit offsets are the limit.
    for argc in [1, 503, 20_000] {
        let most = MAX_RECORD - 8 - 2 * argc;
        assert!(argv_fits(MAX, argc, most));
        assert!(!argv_fits(MAX, argc, most + 1));
    }
    // Every argument has its NUL, and no number overflows.
    assert!(!argv_fits(MAX, 2, 1));
    assert!(!argv_fits(MAX, u64::MAX, u64::MAX));
}
