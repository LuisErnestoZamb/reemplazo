//! Where loaded drivers are in memory: the 1 GiB right above the identity map,
//! 16 MiB for each place. Every process shares the kernel's part of the page
//! tables from the second level on, so a driver is there in all of them.
//!
//! Code is read-only, and nothing else can be executed. That needs two switches
//! of the processor which this kernel otherwise leaves off, and the first
//! driver turns on ([`protect_the_kernel`]).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use driver_load::module::{Access, MEMORY_CAP, PAGE};

use crate::memory::{self, Frame};

/// The fifth entry of the second level; the boot fills the first four.
const WINDOW: u64 = 4 << 30;
const WINDOW_ENTRY: usize = 4;
const PLACE: u64 = 16 << 20;
/// What one entry of the third level covers.
const TABLE_SPAN: u64 = 2 << 20;
/// Of each place, the first and the last ones stay empty, so that a driver
/// which runs over its end does not reach its neighbour.
const FIRST_TABLE: usize = 1;
const TABLES_PER_PLACE: usize = (PLACE / TABLE_SPAN) as usize;
const MAX_TABLES: usize = MEMORY_CAP / TABLE_SPAN as usize;

pub(super) const PLACES: usize = 8;

const _: () = assert!(FIRST_TABLE + MAX_TABLES < TABLES_PER_PLACE);
const _: () = assert!(PLACES * TABLES_PER_PLACE <= 512);

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const HUGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

#[repr(C, align(4096))]
struct Table([AtomicU64; 512]);

/// The third level of the window. The kernel's image is mapped where it is, so
/// this is its physical address too.
static DIRECTORY: Table = Table([const { AtomicU64::new(0) }; 512]);

/// One module's memory. Dropping it takes it out of the page tables and gives
/// it back.
pub(super) struct Image {
    place: usize,
    frames: Vec<Frame>,
    tables: Vec<Frame>,
}

impl Image {
    /// `len` bytes of zeroed memory, in whole pages, to write a module in.
    /// `None` without enough memory. Nothing of it can be executed yet.
    pub(super) fn new(place: usize, len: usize) -> Option<Self> {
        let pages = len.div_ceil(PAGE);
        if place >= PLACES || pages == 0 || len > MEMORY_CAP || !directory_is_there() {
            return None;
        }
        let tables = pages.div_ceil(512);
        let mut image = Self {
            place,
            frames: Vec::new(),
            tables: Vec::new(),
        };
        image.frames.try_reserve_exact(pages).ok()?;
        image.tables.try_reserve_exact(tables).ok()?;
        // From here on, dropping the image gives back what it has so far.
        for index in 0..tables {
            let table = memory::alloc_zeroed()?;
            image.tables.push(table);
            let entry = &DIRECTORY.0[place * TABLES_PER_PLACE + FIRST_TABLE + index];
            entry.store(table.start_phys() | PRESENT | WRITABLE, Relaxed);
        }
        for page in 0..pages {
            // Up to 8 MiB: the pointer and the keys do not wait for all of it.
            if page % 64 == 63 {
                crate::power::window();
            }
            image.frames.push(memory::alloc_zeroed()?);
            image.map(page, Access::Write);
        }
        Some(image)
    }

    pub(super) fn address(&self) -> u64 {
        WINDOW + self.place as u64 * PLACE + FIRST_TABLE as u64 * TABLE_SPAN
    }

    pub(super) fn len(&self) -> usize {
        self.frames.len() * PAGE
    }

    /// All of it, to be written before [`Self::seal`].
    pub(super) fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: `new` mapped `len` bytes from there, writable, to frames that
        // only this image has, and they stay while it is borrowed. No driver
        // runs in it yet: `seal` consumes this access before anything does.
        unsafe { core::slice::from_raw_parts_mut(self.address() as *mut u8, self.len()) }
    }

    /// From now on each page can only be used for what it is.
    pub(super) fn seal(&mut self, access: impl Fn(usize) -> Access) {
        for page in 0..self.frames.len() {
            self.map(page, access(page));
        }
    }

    fn map(&self, page: usize, access: Access) {
        let frame = self.frames[page].start_phys();
        let entry = match access {
            Access::None => 0,
            Access::Read => frame | PRESENT | NO_EXECUTE,
            Access::Write => frame | PRESENT | WRITABLE | NO_EXECUTE,
            Access::Execute => frame | PRESENT,
        };
        self.table(page / 512).0[page % 512].store(entry, Relaxed);
        flush(self.address() + (page * PAGE) as u64);
    }

    fn table(&self, index: usize) -> &Table {
        // SAFETY: `new` got this zeroed frame for a table of 512 entries. It is
        // mapped where it is, belongs to this image until it is dropped, and is
        // only read and written as atomics.
        unsafe { &*(self.tables[index].start_phys() as *const Table) }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        for page in 0..self.frames.len() {
            self.map(page, Access::None);
        }
        for index in 0..self.tables.len() {
            let entry = &DIRECTORY.0[self.place * TABLES_PER_PLACE + FIRST_TABLE + index];
            entry.store(0, Relaxed);
            // Also what the processor remembers of the level above.
            flush(self.address() + index as u64 * TABLE_SPAN);
        }
        for &frame in self.frames.iter().chain(&self.tables) {
            memory::free(frame);
        }
    }
}

fn flush(address: u64) {
    // SAFETY: it only makes this processor forget one translation. The other
    // core never runs kernel code (`second_core`).
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags)) };
}

/// Put [`DIRECTORY`] in the kernel's page tables, the first time.
fn directory_is_there() -> bool {
    let root: u64;
    // SAFETY: reading CR3 has no effect, and this is ring 0.
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags))
    };
    let table = |entry: u64| {
        // SAFETY: CR3 and a present entry that maps no page hold the address of
        // a table. All of them are below 4 GiB, where memory is mapped where it
        // is, and the kernel's own ones are never freed.
        unsafe { &*((entry & ADDRESS) as *const Table) }
    };
    let first = table(root).0[0].load(Relaxed);
    if first & PRESENT == 0 || first & HUGE != 0 {
        return false;
    }
    let place = &table(first).0[WINDOW_ENTRY];
    let ours = (&raw const DIRECTORY) as u64 | PRESENT | WRITABLE;
    // The processor sets "accessed" by itself.
    const ACCESSED: u64 = 1 << 5;
    match place.load(Relaxed) & !ACCESSED {
        0 => {
            place.store(ours, Relaxed);
            true
        }
        entry => entry == ours,
    }
}

/// Make the processor refuse to execute data, and to write what is read-only
/// also in the kernel. `false` if it cannot do the first.
pub(super) fn protect_the_kernel() -> bool {
    const EFER: u32 = 0xC000_0080;
    const EFER_NO_EXECUTE: u32 = 1 << 11;
    const WRITE_PROTECT: u64 = 1 << 16;
    let has = |leaf, bit: u32| crate::cpu::cpuid(leaf, 0).3 & bit != 0;
    if crate::cpu::cpuid(0x8000_0000, 0).0 < 0x8000_0001 || !has(0x8000_0001, 1 << 20) {
        return false;
    }
    // SAFETY: long mode has EFER, and CPUID says that this bit exists in it; no
    // page table has bit 63 set before. With write protection the kernel can
    // still write all of its own memory, which is mapped writable, and checks a
    // program's pages before it writes there (`userptr`).
    unsafe {
        core::arch::asm!(
            "rdmsr",
            "or eax, {bit:e}",
            "wrmsr",
            bit = in(reg) EFER_NO_EXECUTE,
            in("ecx") EFER,
            out("eax") _,
            out("edx") _,
            options(nostack)
        );
        core::arch::asm!(
            "mov {cr0}, cr0",
            "or {cr0}, {bit}",
            "mov cr0, {cr0}",
            cr0 = out(reg) _,
            bit = in(reg) WRITE_PROTECT,
            options(nostack)
        );
    }
    true
}
