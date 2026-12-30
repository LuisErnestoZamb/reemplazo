//! Opening and closing a program gives all its memory back (issue #42).

use mmpolicy::PAGE_SIZE;
use mmpolicy::teardown::{Loaded, Released, release};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

const USER_BASE: u64 = 1 << 39;
const STACK_PAGES: u64 = 16;
const USER_END: u64 = USER_BASE + (1 << 30);
const PRESENT_USER_RW: u64 = 0b111;
/// The kernel's identity map in entry 0: present, not for ring 3.
const KERNEL_ENTRY: u64 = 0x20_0000 | 0b011;

/// Frames that hand out the lowest free one and fail on every misuse.
struct Memory {
    free: BTreeSet<u64>,
    tables: BTreeMap<u64, Vec<u64>>,
}

impl Memory {
    fn new() -> Self {
        Self {
            free: (1..=400).map(|n| n * PAGE_SIZE).collect(),
            tables: BTreeMap::new(),
        }
    }

    fn alloc(&mut self) -> u64 {
        self.free.pop_first().expect("a free frame")
    }

    fn table(&mut self) -> u64 {
        let frame = self.alloc();
        self.tables.insert(frame, vec![0; 512]);
        frame
    }

    fn free(&mut self, frame: u64) {
        assert_ne!(frame, KERNEL_ENTRY & !0xfff, "the kernel's map was freed");
        assert!(self.free.insert(frame), "{frame:#x} was freed twice");
        self.tables.remove(&frame);
    }

    fn map(&mut self, root: u64, address: u64, page: u64) {
        let mut table = root;
        for shift in [39, 30, 21] {
            let index = ((address >> shift) & 0x1ff) as usize;
            if self.tables[&table][index] == 0 {
                let child = self.table();
                self.tables.get_mut(&table).unwrap()[index] = child | PRESENT_USER_RW;
            }
            table = self.tables[&table][index] & !0xfff;
        }
        let index = ((address >> 12) & 0x1ff) as usize;
        self.tables.get_mut(&table).unwrap()[index] = page | PRESENT_USER_RW;
    }

    fn unmap(&mut self, root: u64, address: u64) {
        let mut table = root;
        for shift in [39, 30, 21] {
            table = self.tables[&table][((address >> shift) & 0x1ff) as usize] & !0xfff;
        }
        self.tables.get_mut(&table).unwrap()[((address >> 12) & 0x1ff) as usize] = 0;
    }

    /// A program of `pages` pages and its stack, as the loader maps them.
    fn load(&mut self, pages: u64) -> (u64, Loaded) {
        self.load_with_stack(pages, STACK_PAGES)
    }

    fn load_with_stack(&mut self, pages: u64, stack_pages: u64) -> (u64, Loaded) {
        let stack_base = USER_END - stack_pages * PAGE_SIZE;
        let root = self.table();
        self.tables.get_mut(&root).unwrap()[0] = KERNEL_ENTRY;
        let image = (0..pages).map(|n| USER_BASE + n * PAGE_SIZE);
        let stack = (0..stack_pages).map(|n| stack_base + n * PAGE_SIZE);
        for address in image.chain(stack) {
            let page = self.alloc();
            self.map(root, address, page);
        }
        let loaded = Loaded {
            user_base: USER_BASE,
            image_end: USER_BASE + pages * PAGE_SIZE,
            stack_base,
        };
        (root, loaded)
    }

    fn end(self, root: u64, loaded: Loaded) -> (Self, Released) {
        let memory = RefCell::new(self);
        let released = release(
            root,
            loaded,
            // Reading a table that was freed panics here.
            |table, index| memory.borrow().tables[&table][index],
            |frame| memory.borrow_mut().free(frame),
        );
        (memory.into_inner(), released)
    }
}

#[test]
fn opening_and_closing_again_and_again_loses_no_frame() {
    let mut memory = Memory::new();
    let before = memory.free.clone();
    for pages in [1, 40, 96, 40, 1] {
        let (root, loaded) = memory.load(pages);
        // Heap and surface pages, far enough to need tables of their own.
        // The kernel takes the pages back when the process ends; the tables
        // stay for the walk.
        let own: Vec<_> = [0, 600, 1200]
            .map(|n| loaded.image_end + n * PAGE_SIZE)
            .into_iter()
            .map(|address| {
                let page = memory.alloc();
                memory.map(root, address, page);
                (address, page)
            })
            .collect();
        for (address, page) in own {
            memory.unmap(root, address);
            memory.free(page);
        }
        let (after, released) = memory.end(root, loaded);
        memory = after;
        assert_eq!(released.kept, 0);
        assert_eq!(memory.free, before);
        assert!(memory.tables.is_empty());
    }
}

#[test]
fn a_page_with_another_owner_is_not_freed() {
    let mut memory = Memory::new();
    let (root, loaded) = memory.load(3);
    let surface = memory.alloc();
    memory.map(root, loaded.image_end + PAGE_SIZE, surface);
    let total = memory.free.len();
    let (memory, released) = memory.end(root, loaded);
    assert_eq!(released.kept, 1);
    assert!(!memory.free.contains(&surface));
    // 3 pages, the stack, two last-level tables and the three above them.
    assert_eq!(released.freed, 3 + 16 + 2 + 3);
    assert_eq!(memory.free.len(), total + released.freed);
}

/// Each process has a stack of its own size (issue #95): with the size of another
/// one, pages would be lost, or freed although they are somebody else's.
#[test]
fn a_stack_of_any_size_is_given_back_whole() {
    let mut memory = Memory::new();
    let before = memory.free.clone();
    for stack_pages in [16, 17, 200, 16] {
        let (root, loaded) = memory.load_with_stack(3, stack_pages);
        let (after, released) = memory.end(root, loaded);
        memory = after;
        assert_eq!(released.kept, 0);
        assert_eq!(memory.free, before);
    }

    let (root, mut loaded) = memory.load_with_stack(3, 200);
    loaded.stack_base = USER_END - 16 * PAGE_SIZE;
    let (_, released) = memory.end(root, loaded);
    assert_eq!(released.kept, 200 - 16);
}

#[test]
fn an_address_space_without_user_pages_is_only_its_root() {
    let mut memory = Memory::new();
    let root = memory.table();
    memory.tables.get_mut(&root).unwrap()[0] = KERNEL_ENTRY;
    let loaded = Loaded {
        user_base: USER_BASE,
        image_end: USER_BASE,
        stack_base: USER_END - STACK_PAGES * PAGE_SIZE,
    };
    let (memory, released) = memory.end(root, loaded);
    assert_eq!(released, Released { freed: 1, kept: 0 });
    assert_eq!(memory.free.len(), 400);
}
