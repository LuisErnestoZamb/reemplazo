//! Issue #94: how many mappings a process has is a matter of memory, and
//! neighbours of the same length are one entry of the table.

mod common;

use common::{Blocks, Set, new_set};
use mmpolicy::mappings::RUNS_PER_BLOCK;
use mmpolicy::{
    Errno, MAPPING_GUARD_BYTES, MAX_MAPPING_BYTES, MAX_WINDOW_SPAN, MappingRequest, PAGE_SIZE,
    UnmapRequest, VmaSet,
};

const START: u64 = 0x0000_0080_0000_0000;

fn window() -> Set {
    new_set(START, START + MAX_WINDOW_SPAN)
}

/// The same on a machine with `free` blocks for the table.
fn with_blocks(free: usize) -> Set {
    VmaSet::new(START, START + MAX_WINDOW_SPAN, Blocks::new(free))
}

fn map(set: &mut Set, len: u64) -> Result<u64, Errno> {
    let plan = set.plan(MappingRequest::new(len)?)?;
    set.reserve(plan).map(|mapping| mapping.base)
}

fn unmap(set: &mut Set, base: u64, len: u64) -> Result<(), Errno> {
    let plan = set.find_release(UnmapRequest::new(base, len)?)?;
    set.release(plan)
}

/// What the falsifier of the issue does in ring 3: 4096 blocks of 1 KiB, which
/// `std` takes from chunks of 32 KiB, and large ones of 128 KiB. With the limit of
/// 38 it stopped at 1150 blocks.
#[test]
fn a_program_of_small_pieces_has_all_of_them() {
    let mut set = window();
    for _ in 0..4096 / 31 + 1 {
        map(&mut set, 32 * 1024).expect("a chunk");
    }
    for _ in 0..1000 {
        map(&mut set, 128 * 1024).expect("a large block");
    }
    assert_eq!(
        set.table_size_for_test(),
        (2, 1),
        "one entry for each length"
    );
}

/// Mappings of a single page until the addresses end, in one entry.
#[test]
fn the_addresses_end_before_the_table() {
    let mut set = with_blocks(1);
    let mut count = 0;
    let refused = loop {
        match map(&mut set, PAGE_SIZE) {
            Ok(_) => count += 1,
            Err(errno) => break errno,
        }
    };
    assert_eq!(refused, Errno::NoMemory);
    assert_eq!(count, MAX_WINDOW_SPAN / (PAGE_SIZE + MAPPING_GUARD_BYTES));
    assert_eq!(set.table_size_for_test(), (1, 1));
    while set.drain_next().expect("bookkeeping adds up").is_some() {
        count -= 1;
    }
    assert_eq!(count, 0);
    assert_eq!(set.memory_for_test().free, 1);
}

/// One entry is still many mappings: the guard between two of them belongs to
/// nobody, no access crosses it, and `munmap` names one of them exactly.
#[test]
fn neighbours_stay_mappings_of_their_own() {
    const LEN: u64 = 3 * PAGE_SIZE;
    // Not whole pages: the length that was asked for is part of the name.
    const ASKED: u64 = LEN - 5;
    let mut set = window();
    let bases: Vec<u64> = (0..5).map(|_| map(&mut set, ASKED).unwrap()).collect();
    assert_eq!(set.table_size_for_test(), (1, 1));
    for &base in &bases {
        assert!(set.contains(base, base + LEN));
        assert!(!set.contains(base - 1, base + 1), "the guard below");
        assert!(
            !set.contains(base + LEN - 1, base + LEN + 1),
            "the guard above"
        );
        assert!(!set.contains(base + LEN, base + LEN + 1), "in the guard");
        assert!(
            !set.contains(base, base + LEN + PAGE_SIZE + 1),
            "into the next"
        );
    }
    let end = bases[4] + LEN + MAPPING_GUARD_BYTES;
    assert!(!set.contains(end, end + 1), "after the last");

    let whole = bases[4] + LEN - bases[0];
    for (base, len) in [
        (bases[0], whole),
        (bases[1], LEN),
        (bases[1], ASKED + LEN + MAPPING_GUARD_BYTES),
        (bases[1] + PAGE_SIZE, ASKED),
        (bases[1] - PAGE_SIZE, ASKED),
        (end, ASKED),
    ] {
        let before = set.clone();
        assert_eq!(unmap(&mut set, base, len), Err(Errno::Invalid));
        assert_eq!(set, before);
    }
    unmap(&mut set, bases[2], ASKED).unwrap();
    assert!(!set.contains(bases[2], bases[2] + 1));
    for index in [0, 1, 3, 4] {
        assert!(set.contains(bases[index], bases[index] + LEN));
    }
    assert_eq!(set.table_size_for_test(), (2, 1), "cut in two");
    assert_eq!(map(&mut set, ASKED), Ok(bases[2]));
    assert_eq!(set.table_size_for_test(), (1, 1), "and whole again");
}

/// Lengths that differ only in what was asked for are not the same name.
#[test]
fn different_lengths_are_not_put_together() {
    let mut set = window();
    let first = map(&mut set, PAGE_SIZE).unwrap();
    let second = map(&mut set, PAGE_SIZE - 1).unwrap();
    assert_eq!(set.table_size_for_test(), (2, 1));
    assert_eq!(unmap(&mut set, second, PAGE_SIZE), Err(Errno::Invalid));
    unmap(&mut set, second, PAGE_SIZE - 1).unwrap();
    unmap(&mut set, first, PAGE_SIZE).unwrap();
    assert_eq!(set.table_size_for_test(), (0, 0));
}

/// Alternate lengths: an entry each, so the table takes blocks while there are
/// some. Then it is `ENOMEM`, nothing changed, and what is released serves again.
#[test]
fn the_table_grows_until_the_memory_ends() {
    const BLOCKS: usize = 5;
    let mut set = with_blocks(BLOCKS);
    let len = |index: usize| (1 + index as u64 % 2) * PAGE_SIZE;
    let mut live = Vec::new();
    loop {
        let before = set.clone();
        match map(&mut set, len(live.len())) {
            Ok(base) => live.push(base),
            Err(errno) => {
                assert_eq!(errno, Errno::NoMemory);
                assert_eq!(set, before, "the refusal changed nothing");
                break;
            }
        }
    }
    assert_eq!(live.len(), BLOCKS * RUNS_PER_BLOCK);
    let last = live.pop().unwrap();
    unmap(&mut set, last, len(live.len())).unwrap();
    assert_eq!(map(&mut set, len(live.len())), Ok(last));
    live.push(last);
    for (index, base) in live.into_iter().enumerate() {
        unmap(&mut set, base, len(index)).unwrap();
    }
    assert_eq!(set.live_pages(), 0);
    assert_eq!(set.memory_for_test().free, BLOCKS, "every block is back");
}

/// A release that cuts an entry in two may need a block. It gets one of those
/// that programs do not, and without any it is `ENOMEM` and changes nothing.
#[test]
fn a_release_in_the_middle_uses_the_kernels_part() {
    let mut set = with_blocks(1);
    let bases: Vec<u64> = (0..2 * RUNS_PER_BLOCK + 1)
        .map(|_| map(&mut set, PAGE_SIZE).unwrap())
        .collect();
    let mut cuts = bases.iter().skip(1).step_by(2);
    for &base in cuts.by_ref().take(RUNS_PER_BLOCK - 1) {
        unmap(&mut set, base, PAGE_SIZE).unwrap();
    }
    assert_eq!(set.table_size_for_test(), (RUNS_PER_BLOCK, 1));
    let &base = cuts.next().unwrap();
    let before = set.clone();
    assert_eq!(unmap(&mut set, base, PAGE_SIZE), Err(Errno::NoMemory));
    assert_eq!(set, before);
    set.memory_for_test().kept = 1;
    assert_eq!(unmap(&mut set, base, PAGE_SIZE), Ok(()));
    assert_eq!(set.table_size_for_test(), (RUNS_PER_BLOCK + 1, 2));

    // The end of a process needs none.
    let mut drained = 0;
    while set.drain_next().expect("bookkeeping adds up").is_some() {
        drained += 1;
    }
    assert_eq!(drained, bases.len() - RUNS_PER_BLOCK);
    assert_eq!(set.table_size_for_test(), (0, 0));
}

/// Any order of mapping and releasing, against a plain list: the same places are
/// taken, the table has no more entries than it needs, and all memory comes back.
#[test]
fn any_order_agrees_with_a_plain_list() {
    let mut set = window();
    let mut live: Vec<(u64, u64)> = Vec::new();
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let mut most_blocks = 0;
    for step in 0..12_000 {
        // It grows, then shrinks, and again.
        let grow = if step / 3000 % 2 == 0 { 3 } else { 1 };
        if live.is_empty() || random(4) < grow {
            let len = [1, 2, 2, 5][random(4)] * PAGE_SIZE;
            let mut expected = START + MAPPING_GUARD_BYTES;
            for &(base, other) in &live {
                if expected + len + MAPPING_GUARD_BYTES <= base {
                    break;
                }
                expected = base + other + MAPPING_GUARD_BYTES;
            }
            assert_eq!(map(&mut set, len), Ok(expected), "step {step}");
            let at = live.partition_point(|&(base, _)| base < expected);
            live.insert(at, (expected, len));
        } else {
            let (base, len) = live.remove(random(live.len()));
            unmap(&mut set, base, len).unwrap();
            assert!(!set.contains(base, base + 1));
        }
        let joined = live
            .windows(2)
            .filter(|two| two[0].1 == two[1].1)
            .filter(|two| two[0].0 + two[0].1 + MAPPING_GUARD_BYTES == two[1].0)
            .count();
        let (runs, blocks) = set.table_size_for_test();
        assert_eq!(runs, live.len() - joined, "step {step}");
        most_blocks = most_blocks.max(blocks);
        if step % 100 == 0 {
            assert!(
                live.iter()
                    .all(|&(base, len)| set.contains(base, base + len))
            );
        }
    }
    assert!(most_blocks > 3, "{most_blocks}");
    for &(base, len) in &live {
        let step = set.drain_next().unwrap().expect("a live mapping");
        assert_eq!((step.base(), step.end()), (base, base + len));
    }
    assert_eq!(set.drain_next(), Ok(None));
    assert_eq!(set.table_size_for_test(), (0, 0));
    assert_eq!(set.live_pages(), 0);
}

/// A set that is thrown away gives back its table, whatever is in it.
#[test]
fn clear_gives_back_every_block() {
    let mut set = with_blocks(8);
    for index in 0..500 {
        map(&mut set, (1 + index % 2) * PAGE_SIZE).unwrap();
    }
    set.hostile_override_for_test(PAGE_SIZE + 1, 0);
    assert_eq!(set.drain_next(), Err(Errno::Fault));
    set.clear();
    assert_eq!(set.memory_for_test().free, 8);
    assert!(!set.contains(START + PAGE_SIZE, START + PAGE_SIZE + 1));
}

/// `mem_map_aligned`: the mapping itself is at the multiple, so it is one like the
/// others and has no limit of its own either.
#[test]
fn aligned_mappings_are_ordinary_ones() {
    const ALIGN: u64 = 64 * 1024;
    let mut set = window();
    let request = MappingRequest::aligned(PAGE_SIZE, ALIGN).unwrap();
    let mut bases = Vec::new();
    for _ in 0..200 {
        let plan = set.plan(request).unwrap();
        assert!(plan.base().is_multiple_of(ALIGN));
        bases.push(set.reserve(plan).unwrap().base);
    }
    assert!(bases.is_sorted_by(|a, b| a < b));
    assert_eq!(set.live_pages(), 200, "no padding");
    // The holes between them are free for others.
    assert_eq!(map(&mut set, PAGE_SIZE), Ok(START + PAGE_SIZE));
    for base in bases {
        unmap(&mut set, base, PAGE_SIZE).unwrap();
    }

    for align in [0, 3, PAGE_SIZE + 1] {
        assert_eq!(
            MappingRequest::aligned(PAGE_SIZE, align),
            Err(Errno::Invalid)
        );
    }
    assert_eq!(
        MappingRequest::aligned(PAGE_SIZE, 1),
        MappingRequest::new(PAGE_SIZE)
    );
    assert_eq!(MappingRequest::aligned(0, ALIGN), Err(Errno::Invalid));
    assert_eq!(
        MappingRequest::aligned(u64::MAX, ALIGN),
        Err(Errno::Invalid)
    );
    assert_eq!(
        MappingRequest::aligned(PAGE_SIZE, 1 << 63),
        Err(Errno::Invalid)
    );
    // It is within the length of a mapping, but not within the window.
    let far = MappingRequest::aligned(PAGE_SIZE, MAX_MAPPING_BYTES).unwrap();
    assert_eq!(set.plan(far), Err(Errno::NoMemory));
}
