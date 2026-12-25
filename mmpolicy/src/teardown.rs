//! Which frames of an ended process's address space go back to the allocator.
//!
//! The walk over the page tables, without the hardware: the kernel gives the
//! function that reads an entry and the one that frees a frame.

use crate::PAGE_SIZE;

const PRESENT: u64 = 1 << 0;
const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
const ENTRIES: usize = 512;

/// Where the kernel's loader put the pages it allocated: the program, from
/// `user_base` to `image_end`, and the stack, from `stack_base` on. The user
/// region is the 1 GiB from `user_base`, one page-directory-pointer entry.
#[derive(Debug, Clone, Copy)]
pub struct Loaded {
    pub user_base: u64,
    pub image_end: u64,
    pub stack_base: u64,
}

/// What [`release`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Released {
    /// Frames given back, tables included.
    pub freed: usize,
    /// Pages that were still mapped but are not the loader's.
    pub kept: usize,
}

/// Free the loader's pages, every page table of the user region and `root`.
///
/// By now the anonymous pages are free and the surfaces unmapped. If one is
/// still mapped, its owner (the surface registry, for example) may free it
/// too, so it is kept: a lost frame is better than one with two owners. The
/// tables that later mappings added hang from the same entries and go with the
/// rest. Only the user region's entry of `root` is followed; the other one is
/// the kernel's own map.
///
/// `read` gives entry `index` of the table at a physical address. A table is
/// never read again after `free` got it.
#[inline(never)] // a row of the stack budget gate
pub fn release(
    root: u64,
    loaded: Loaded,
    read: impl Fn(u64, usize) -> u64,
    mut free: impl FnMut(u64),
) -> Released {
    let index = |shift: u32| ((loaded.user_base >> shift) & 0x1ff) as usize;
    let child = |table: u64, index: usize| {
        let entry = read(table, index);
        let mapped = entry & (PRESENT | USER) == PRESENT | USER && entry & HUGE == 0;
        mapped.then_some(entry & ADDRESS)
    };
    let mut out = Released::default();
    let mut give_back = |frame: u64, out: &mut Released| {
        free(frame);
        out.freed += 1;
    };
    if let Some(pdpt) = child(root, index(39)) {
        if let Some(directory) = child(pdpt, index(30)) {
            for i in 0..ENTRIES {
                let Some(table) = child(directory, i) else {
                    continue;
                };
                for j in 0..ENTRIES {
                    let Some(page) = child(table, j) else {
                        continue;
                    };
                    let address = loaded.user_base + ((i * ENTRIES + j) as u64) * PAGE_SIZE;
                    if address < loaded.image_end || address >= loaded.stack_base {
                        give_back(page, &mut out);
                    } else {
                        out.kept += 1;
                    }
                }
                give_back(table, &mut out);
            }
            give_back(directory, &mut out);
        }
        give_back(pdpt, &mut out);
    }
    give_back(root, &mut out);
    out
}
