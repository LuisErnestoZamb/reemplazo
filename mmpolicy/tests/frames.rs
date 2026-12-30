//! Issue #90: the list of a process's frames grows by blocks and gives back all.

use std::collections::BTreeMap;

use mmpolicy::frames::{FRAMES_PER_BLOCK, FrameList, Memory};

/// Frames from 1 page on, at most `room` at a time. It panics on a double free
/// and on any access to a frame that is not allocated.
struct Ram {
    room: usize,
    next: u64,
    live: BTreeMap<u64, Vec<u64>>,
}

impl Ram {
    fn new(room: usize) -> Self {
        Self {
            room,
            next: 4096,
            live: BTreeMap::new(),
        }
    }
}

impl Memory for Ram {
    fn alloc(&mut self) -> Option<u64> {
        if self.live.len() == self.room {
            return None;
        }
        let frame = self.next;
        self.next += 4096;
        // Not zeroed, as a frame that had another owner.
        self.live.insert(frame, vec![0xDEAD_BEEF; 512]);
        Some(frame)
    }

    fn free(&mut self, frame: u64) {
        self.live
            .remove(&frame)
            .unwrap_or_else(|| panic!("{frame:#x} is not allocated"));
    }

    fn read(&self, block: u64, index: usize) -> u64 {
        self.live[&block][index]
    }

    fn write(&mut self, block: u64, index: usize, value: u64) {
        self.live.get_mut(&block).expect("a live block")[index] = value;
    }
}

fn record(list: &mut FrameList, ram: &mut Ram, count: usize) -> Vec<u64> {
    (0..count)
        .map(|_| {
            let frame = ram.alloc().expect("room for a frame");
            assert!(list.push(ram, frame));
            frame
        })
        .collect()
}

#[test]
fn every_length_around_a_block_comes_back_whole() {
    assert_eq!(FRAMES_PER_BLOCK, 511);
    for count in [0, 1, 128, 129, 510, 511, 512, 1022, 1023, 5000] {
        let mut ram = Ram::new(usize::MAX);
        let mut list = FrameList::EMPTY;
        record(&mut list, &mut ram, count);
        assert_eq!(
            ram.live.len(),
            count + count.div_ceil(FRAMES_PER_BLOCK),
            "{count} frames"
        );
        list.free_all(&mut ram);
        assert!(ram.live.is_empty(), "{count} frames");
        assert_eq!(list, FrameList::EMPTY);
        // Nothing twice.
        list.free_all(&mut ram);
        list.forget(&mut ram);
    }
}

#[test]
fn forgetting_frees_the_list_and_no_recorded_frame() {
    let mut ram = Ram::new(usize::MAX);
    let mut list = FrameList::EMPTY;
    let frames = record(&mut list, &mut ram, 1200);
    list.forget(&mut ram);
    assert!(ram.live.keys().copied().eq(frames));
    assert_eq!(list, FrameList::EMPTY);
}

#[test]
fn without_memory_for_a_block_nothing_changes() {
    let mut list = FrameList::EMPTY;
    let mut none = Ram::new(0);
    assert!(!list.push(&mut none, 4096));
    assert_eq!(list, FrameList::EMPTY);

    // A full block and one frame more, which has no block to go in.
    let mut ram = Ram::new(FRAMES_PER_BLOCK + 2);
    record(&mut list, &mut ram, FRAMES_PER_BLOCK);
    let extra = ram.alloc().expect("the last frame");
    assert!(!list.push(&mut ram, extra));
    // Its owner frees it, and the list still frees the others.
    ram.free(extra);
    list.free_all(&mut ram);
    assert!(ram.live.is_empty());
}

#[test]
fn a_list_gives_each_frame_by_its_index_and_backwards() {
    for count in [0, 1, 510, 511, 512, 1022, 1023, 5000] {
        let mut ram = Ram::new(usize::MAX);
        let mut list = FrameList::EMPTY;
        let frames = record(&mut list, &mut ram, count);
        assert_eq!((list.len(), list.is_empty()), (count, count == 0));
        for (index, frame) in frames.iter().enumerate() {
            assert_eq!(list.get(&ram, index), Some(*frame));
        }
        assert_eq!(list.get(&ram, count), None);
        assert_eq!(list.get(&ram, usize::MAX), None);
        let backwards: Vec<_> = list.backwards(&ram).collect();
        assert!(
            backwards
                .into_iter()
                .eq(frames.into_iter().enumerate().rev())
        );
        list.free_all(&mut ram);
    }
}

#[test]
fn what_is_taken_out_leaves_a_list_that_goes_on() {
    let mut ram = Ram::new(usize::MAX);
    let mut list = FrameList::EMPTY;
    let mut frames = record(&mut list, &mut ram, 1023);
    for _ in 0..600 {
        let frame = list.pop(&mut ram);
        assert_eq!(frame, frames.pop());
        ram.free(frame.unwrap());
    }
    assert_eq!(ram.live.len(), 423 + 1, "a block without frames is gone");
    frames.extend(record(&mut list, &mut ram, 200));
    assert!((0..623).all(|index| list.get(&ram, index) == Some(frames[index])));
    list.free_all(&mut ram);
    assert_eq!(list.pop(&mut ram), None);
    assert!(ram.live.is_empty());
}
