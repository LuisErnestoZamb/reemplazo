//! Issue #90: a surface is limited by the memory and by the addresses that are free
//! at that moment, and by no number of surfaces, of pages, or of times.

mod common;

use std::collections::BTreeSet;

use common::{Blocks, Set, new_set};
use mmpolicy::frames::{FRAMES_PER_BLOCK, FrameList, Memory};
use mmpolicy::{
    Errno, MAPPING_GUARD_BYTES, MAX_TABLE_FRAMES_PER_PROCESS, MAX_WINDOW_SPAN, MappingRequest,
    PAGE_SIZE, PT_SPAN_BYTES, VmaSet, surface_len,
};

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const FULL_SCREEN_BYTES: u64 = 1280 * 800 * 4;
/// What all the surfaces of a process had to fit in, for as long as it ran.
const OLD_BAND: u64 = 16 * 1024 * 1024;

fn whole_window() -> Set {
    new_set(USER_BASE, USER_BASE + MAX_WINDOW_SPAN)
}

fn map(vmas: &mut Set, len: u64) -> u64 {
    let base = vmas.plan_surface(len).expect("a place");
    vmas.insert_surface(base, len).expect("a surface");
    base
}

#[test]
fn surfaces_that_come_and_go_use_their_addresses_again() {
    let mut vmas = whole_window();
    let kept = map(&mut vmas, FULL_SCREEN_BYTES);
    let mut places = BTreeSet::new();
    let mut tables = BTreeSet::new();
    let mut mapped = 0;
    // Two sizes, in turns, so that what is released has not always the size of
    // what comes next.
    for turn in 0..10_000_u64 {
        let len = FULL_SCREEN_BYTES - turn % 2 * 300 * PAGE_SIZE;
        let base = map(&mut vmas, len);
        places.insert(base);
        tables.extend([base / PT_SPAN_BYTES, (base + len - 1) / PT_SPAN_BYTES]);
        mapped += len;
        vmas.release_surface(base, len).unwrap();
    }
    assert!(mapped > 1000 * OLD_BAND, "more than the whole region, too");
    assert_eq!(places.len(), 1, "always the lowest place");
    assert!(tables.len() <= 3, "so the page tables do not grow either");
    assert_eq!(vmas.surface_pages(), 1000);
    assert!(vmas.has_surface(kept, FULL_SCREEN_BYTES));
}

#[test]
fn a_process_has_as_many_surfaces_as_fit_in_its_addresses() {
    let mut vmas = whole_window();
    let mut bases = Vec::new();
    while let Ok(base) = vmas.plan_surface(FULL_SCREEN_BYTES) {
        vmas.insert_surface(base, FULL_SCREEN_BYTES).unwrap();
        bases.push(base);
    }
    let place = FULL_SCREEN_BYTES + MAPPING_GUARD_BYTES;
    assert_eq!(bases.len() as u64, MAX_WINDOW_SPAN / place);
    assert!(bases.len() > 2);
    assert_eq!(vmas.surface_pages(), 1000 * bases.len());
    assert_eq!(
        vmas.plan_surface(FULL_SCREEN_BYTES),
        Err(Errno::NoMemory),
        "the addresses are over"
    );

    // Any one of them that goes leaves its place for another.
    let middle = bases[bases.len() / 2];
    vmas.release_surface(middle, FULL_SCREEN_BYTES).unwrap();
    assert_eq!(map(&mut vmas, FULL_SCREEN_BYTES), middle);
}

#[test]
fn one_surface_may_have_the_whole_window() {
    let (bytes, pages) = surface_len(1281, 800).unwrap();
    assert_eq!((bytes, pages), (4_099_200, 1001));
    let mut vmas = whole_window();
    map(&mut vmas, pages as u64 * PAGE_SIZE);
    assert_eq!(vmas.surface_pages(), 1001);

    let mut vmas = whole_window();
    let most = MAX_WINDOW_SPAN - MAPPING_GUARD_BYTES;
    assert_eq!(vmas.plan_surface(most + PAGE_SIZE), Err(Errno::NoMemory));
    let base = map(&mut vmas, most);
    assert_eq!(base + most, vmas.limit());
    let tables = (base + most - 1) / PT_SPAN_BYTES - base / PT_SPAN_BYTES + 1;
    assert!(tables <= MAX_TABLE_FRAMES_PER_PROCESS as u64);
}

#[test]
fn without_memory_for_the_table_a_surface_is_refused_and_nothing_changes() {
    let limit = USER_BASE + MAX_WINDOW_SPAN;
    let mut vmas: Set = VmaSet::new(USER_BASE, limit, Blocks::new(0));
    let before = vmas.clone();
    let base = vmas.plan_surface(PAGE_SIZE).unwrap();
    assert_eq!(vmas.insert_surface(base, PAGE_SIZE), Err(Errno::NoMemory));
    assert_eq!(vmas, before);

    // A release that cuts a run in two needs a block when the only one is full, and
    // may take what is kept from programs. Not even that: nothing changes.
    vmas.memory_for_test().free = 1;
    let mut last = None;
    while let Ok(base) = vmas.plan_surface(PAGE_SIZE) {
        if vmas.insert_surface(base, PAGE_SIZE).is_err() || base > USER_BASE + PT_SPAN_BYTES {
            break;
        }
        last = Some(base);
    }
    let last = last.expect("neighbours of one length are one run");
    let mut refused = None;
    for base in (USER_BASE + 3 * PAGE_SIZE..last).step_by(4 * PAGE_SIZE as usize) {
        let before = vmas.clone();
        if let Err(errno) = vmas.release_surface(base, PAGE_SIZE) {
            assert_eq!(errno, Errno::NoMemory);
            assert_eq!(vmas, before);
            refused = Some(base);
            break;
        }
    }
    let refused = refused.expect("the block is full at some time");
    vmas.memory_for_test().kept = 1;
    assert_eq!(vmas.release_surface(refused, PAGE_SIZE), Ok(()));
}

/// Frames in a machine that keeps `reserve` of them from programs.
struct Machine {
    free: BTreeSet<u64>,
    reserve: usize,
    blocks: std::collections::BTreeMap<u64, Vec<u64>>,
}

impl Machine {
    fn new(frames: u64, reserve: usize) -> Self {
        Self {
            free: (1..=frames).map(|frame| frame * PAGE_SIZE).collect(),
            reserve,
            blocks: Default::default(),
        }
    }

    fn take(&mut self) -> Option<u64> {
        (self.free.len() > self.reserve).then(|| self.free.pop_first())?
    }
}

impl Memory for Machine {
    fn alloc(&mut self) -> Option<u64> {
        let block = self.take()?;
        self.blocks.insert(block, vec![0xDEAD_BEEF; 512]);
        Some(block)
    }

    fn free(&mut self, frame: u64) {
        self.blocks.remove(&frame);
        assert!(self.free.insert(frame), "{frame:#x} is free already");
    }

    fn read(&self, block: u64, index: usize) -> u64 {
        self.blocks[&block][index]
    }

    fn write(&mut self, block: u64, index: usize, value: u64) {
        self.blocks.get_mut(&block).expect("a block")[index] = value;
    }
}

/// What `gfx_surface_create` does with the memory: fill the list, and when that
/// fails free what it has.
fn create(machine: &mut Machine, pages: usize) -> Result<FrameList, Errno> {
    let mut frames = FrameList::EMPTY;
    if frames.fill(machine, pages, Machine::take) {
        return Ok(frames);
    }
    frames.free_all(machine);
    Err(Errno::NoMemory)
}

#[test]
fn a_surface_without_enough_memory_gives_back_every_frame() {
    const FREE: u64 = 1300;
    const RESERVE: usize = 80;
    let mut machine = Machine::new(FREE, RESERVE);
    let for_programs = FREE as usize - RESERVE;
    let (_, screen) = surface_len(1280, 800).unwrap();

    let mut first = create(&mut machine, screen).expect("one screen fits");
    assert_eq!(
        machine.free.len(),
        FREE as usize - screen - screen.div_ceil(FRAMES_PER_BLOCK)
    );
    // The second one ends in the middle, with the first untouched.
    let before = machine.free.clone();
    assert_eq!(create(&mut machine, screen), Err(Errno::NoMemory));
    assert_eq!(machine.free, before);
    first.free_all(&mut machine);
    assert_eq!(machine.free.len(), FREE as usize);

    // Larger than any was before, up to the last frame for programs; the kernel's
    // stay. Each size fails or not at another point: a page or a block.
    for pages in 1001..for_programs + 3 {
        let needed = pages + pages.div_ceil(FRAMES_PER_BLOCK);
        let made = create(&mut machine, pages);
        assert_eq!(made.is_ok(), needed <= for_programs, "{pages} pages");
        if let Ok(mut frames) = made {
            assert_eq!(machine.free.len(), FREE as usize - needed);
            frames.free_all(&mut machine);
        }
        assert_eq!(machine.free.len(), FREE as usize, "{pages} pages");
    }
}

#[test]
fn a_surface_and_a_mapping_never_share_a_page() {
    let mut vmas = whole_window();
    let mut taken: Vec<(u64, u64)> = Vec::new();
    let mut random = 1_u64;
    for turn in 0..3000 {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let len = (1 + (random >> 40) % 50) * PAGE_SIZE;
        if turn % 3 == 2 {
            let (base, len) = taken.swap_remove((random >> 33) as usize % taken.len());
            if vmas.release_surface(base, len).is_err() {
                let request = mmpolicy::UnmapRequest::new(base, len).unwrap();
                let plan = vmas.find_release(request).unwrap();
                vmas.release(plan).unwrap();
            }
            continue;
        }
        let base = if random >> 63 == 0 {
            map(&mut vmas, len)
        } else {
            let plan = vmas.plan(MappingRequest::new(len).unwrap()).unwrap();
            vmas.reserve(plan).unwrap();
            plan.base()
        };
        assert!(
            taken
                .iter()
                .all(|&(other, size)| base + len < other || other + size < base),
            "{base:#x}: a page of guard on each side"
        );
        taken.push((base, len));
    }
    let pages: u64 = taken.iter().map(|(_, len)| len / PAGE_SIZE).sum();
    assert_eq!((vmas.live_pages() + vmas.surface_pages()) as u64, pages);
}
