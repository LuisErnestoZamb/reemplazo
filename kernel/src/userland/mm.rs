//! Per-process user VMA ownership plus bounded ALLOC_P0 anonymous mappings.
//!
//! Each process has exactly one allocator-owned `mmpolicy::VmaSet`: the real
//! page-rounded `PT_LOAD` extents, the stack, and every live anonymous mapping.
//! The scheduler asks this module to publish the process on every switch;
//! `userptr` then asks [`contains`] about that same list, so there is no copy of
//! it that could be old, nor a coarse envelope. A pointer in a loader
//! hole or an unmapped gap is absent from the list before the independent
//! per-page page-table proof runs.
//!
//! Anonymous allocation remains deliberately smaller than POSIX `mmap`: the
//! kernel chooses the lowest free place above the highest loader page, with an
//! unmapped page below it, every mapping is private/anonymous/zero-filled/user-RW,
//! and `munmap` names one whole mapping, whose addresses can be given out again. A mapping may have all the memory that is free for
//! programs (`memory::available_for_programs`), so nothing here holds a list of its
//! pages: the page table is that list. Nor is there a limit of mappings (issue
//! #94): their table takes frames of the same memory ([`Frames`]) and gives them
//! back, at the latest when the process ends. The allocation window is
//! policy only; it is never a pointer-validation envelope. There are no file mappings,
//! hints, protection changes, or partial unmaps yet.
//!
//! On termination (`sched::exit`, `exit_current`, `on_user_fault`) the
//! scheduler drains a dying process's live mappings through `teardown_pid`,
//! freeing every mmap data frame exactly once. Surface views receive the same
//! PTE clear/invalidation, but their registry-owned frames are not freed here;
//! the registry releases them after the owner is visibly dead. The empty parent
//! page-table frames stay for now: they are shared with the loader's mapping
//! hierarchy, and the kernel still runs on it when a process ends itself.
//! `memory::free_user_space` frees them with the rest of the address space when
//! the process is reaped. Every parent created here is recorded in a bounded
//! per-PID inventory, which only limits how many there can be.

use core::cell::UnsafeCell;

use mmpolicy::mappings::{self, Block, Memory};
use mmpolicy::{
    Errno, KERNEL_STACK_BYTES, MAX_LOADER_EXTENTS, MAX_SURFACE_PAGES_PER_MAPPING,
    MAX_TABLE_FRAMES_PER_PROCESS, MappingRequest, PAGE_SIZE, RegionKind, STACK_GUARD_BYTES,
    UnmapRequest, VmaSet,
};

use crate::memory::{self, FRAME_SIZE, Frame, USER_BASE, USER_END, USER_PAGE_RW};
use crate::userland::process::{KERNEL_STACK_SIZE, decode_pid};
use crate::userland::sched;
use crate::userland::slots;
use crate::userland::turn;
use crate::userland::userptr;

use super::{EFAULT, ENOMEM};

/// The allocation policy rounds, aligns, and counts pages with its own page
/// size: it must be the kernel's page size.
const _: () = assert!(PAGE_SIZE == FRAME_SIZE);

/// Every program that the loader takes has a place for each of its segments.
const _: () = assert!(MAX_LOADER_EXTENTS == crate::userland::elf::MAX_PHNUM);

/// Host-side stack budgets and the PCB allocator must use one denominator.
const _: () = assert!(KERNEL_STACK_BYTES == KERNEL_STACK_SIZE);

/// The policy's errno values are the kernel's errno values: the syscall ABI
/// must not drift now that the policy lives in its own crate.
const _: () = {
    assert!(Errno::Invalid.code() == super::EINVAL);
    assert!(Errno::Fault.code() == super::EFAULT);
    assert!(Errno::NoMemory.code() == super::ENOMEM);
};

/// Loader facts copied from the PCB. They define the anonymous allocation
/// window only; the validation list is built from the actual ELF extents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::userland) struct LoaderLayout {
    pub brk_base: u64,
    pub brk_end: u64,
    pub stack_base: u64,
    pub stack_end: u64,
}

impl LoaderLayout {
    const NONE: Self = Self {
        brk_base: 0,
        brk_end: 0,
        stack_base: 0,
        stack_end: 0,
    };
}

// Page-table bits mirror memory.rs's private user-space implementation.
const PT_PRESENT: u64 = 1 << 0;
const PT_RW: u64 = 1 << 1;
const PT_USER: u64 = 1 << 2;
const PT_HUGE: u64 = 1 << 7;
const PHYS_MASK: u64 = 0x000f_ffff_ffff_f000;
const LEAF_FLAGS: u64 = PT_PRESENT | PT_USER | PT_RW;

/// The memory of a process's table of mappings: frames of the budget for programs.
struct Frames;

const _: () = assert!(mappings::BLOCK as u64 == FRAME_SIZE);
const _: () = assert!(align_of::<Block>() <= mappings::BLOCK);

impl Memory for Frames {
    fn take(&mut self) -> Option<u64> {
        memory::alloc_zeroed_for_program().map(Frame::start_phys)
    }

    fn take_to_release(&mut self) -> Option<u64> {
        // From the kernel's part when programs get no more. `munmap` gives back a
        // frame or more right after, so programs cannot use that part up.
        memory::alloc_zeroed().map(Frame::start_phys)
    }

    fn give_back(&mut self, block: u64) {
        // The table only has frames of this allocator.
        if let Some(frame) = Frame::from_phys(block) {
            memory::free(frame);
        }
    }

    fn block(&self, block: u64) -> &Block {
        // SAFETY: the table asks only for a frame that it took here and has not
        // given back, so nobody else uses it. It is identity-mapped, as large and
        // aligned as `Block` needs (asserted above), and was zeroed; `Block` is
        // only integers, for which any bytes are a value. Each process has one
        // table and one `Frames`, whose borrow this one has, so nothing changes
        // the frame meanwhile.
        unsafe { &*(block as *const Block) }
    }

    fn block_mut(&mut self, block: u64) -> &mut Block {
        // SAFETY: as in `block`; the borrow of this process's only `Frames` is
        // exclusive, so there is no other reference to any block of its table.
        unsafe { &mut *(block as *mut Block) }
    }
}

pub(in crate::userland) struct ProcessMm {
    initialized: bool,
    root_phys: u64,
    layout: LoaderLayout,
    /// Generation from the PCB that owns this mm state. Used to validate
    /// that a PID reference still matches the current process lifetime.
    /// Stale PIDs (different generation) cannot access this table.
    generation: u32,
    /// Parent tables that mappings needed. `mmpolicy` bounds them, by the
    /// addresses that the window and the surface band can touch in the worst
    /// alignment. The whole user window is one GiB, so the loader already owns
    /// the root, PDPT and PD, and only PT frames are counted here. They are
    /// cumulative: neither munmap nor process drain frees them, because loader
    /// and mmap mappings can share every parent level. Which ones they are is in
    /// the page tables themselves.
    table_count: usize,
    /// The pure allocation policy: the window, the live-page
    /// counts, and the list of mappings live in `mmpolicy` so the rules are
    /// host-testable. In particular, `vmas.surface_next()` is the only surface
    /// band cursor; there is no kernel-side duplicate that could drift.
    vmas: VmaSet<Frames>,
}

impl ProcessMm {
    pub(in crate::userland) const EMPTY: Self = Self {
        initialized: false,
        root_phys: 0,
        layout: LoaderLayout::NONE,
        generation: 0,
        table_count: 0,
        vmas: VmaSet::new(0, 0, Frames),
    };

    /// Allocate and count a parent before it can be linked into the live
    /// hierarchy. The count is checked first. The caller reports both allocator
    /// and inventory exhaustion as ENOMEM and releases the mapping's data
    /// frames.
    fn allocate_table(&mut self) -> Result<Frame, PrepareError> {
        let count = Some(self.table_count)
            .filter(|count| *count < MAX_TABLE_FRAMES_PER_PROCESS)
            .ok_or(PrepareError::TableLimit)?;
        let frame = memory::alloc_zeroed_for_program().ok_or(PrepareError::NoFrames)?;
        self.table_count = count + 1;
        Ok(frame)
    }

    /// Clear live mapping state for a dead, never-reissued PID while keeping
    /// its count of parents. Only the frames of the list of mappings are freed
    /// here: the page tables go with the
    /// whole address space when the process is reaped.
    fn reset_live(&mut self) {
        self.vmas.clear();
        let table_count = self.table_count;
        let generation = self.generation;
        *self = Self::EMPTY;
        self.table_count = table_count;
        self.generation = generation;
    }

    #[inline(never)] // a row of the stack budget gate
    fn initialize(
        &mut self,
        root: Frame,
        layout: LoaderLayout,
        generation: u32,
    ) -> Result<(), i64> {
        if self.initialized {
            return if self.root_phys == root.start_phys() && self.layout == layout {
                Ok(())
            } else {
                Err(EFAULT)
            };
        }

        // The coarse PCB extent is used only to derive the allocation
        // window. It never becomes a validation VMA.
        let window = mmpolicy::mapping_window(
            USER_BASE,
            USER_END,
            layout.brk_base,
            layout.brk_end,
            layout.stack_base,
            layout.stack_end,
        )
        .map_err(|errno| errno.code())?;
        let mut vmas = VmaSet::new(window.start(), window.limit(), Frames);

        // Every program has its own segments, so read them back from its page
        // table: the loader is the only one that has mapped anything between
        // these bounds yet. Each run of present pages is one extent, and the
        // holes between segments stay invalid.
        let mut run = None;
        let mut page = layout.brk_base;
        while page < layout.brk_end {
            let next = page.checked_add(FRAME_SIZE).ok_or(EFAULT)?;
            if walk_current_leaf(root, page, false).is_some() {
                run.get_or_insert(page);
            } else if let Some(first) = run.take() {
                vmas.insert_fixed(first, page - first, RegionKind::Loader)
                    .map_err(|errno| errno.code())?;
            }
            page = next;
        }
        // The PCB's end is the end of its last segment.
        let first = run.ok_or(EFAULT)?;
        vmas.insert_fixed(first, layout.brk_end - first, RegionKind::Loader)
            .map_err(|errno| errno.code())?;

        let mut stack_page = layout.stack_base;
        while stack_page < layout.stack_end {
            if walk_current_leaf(root, stack_page, true).is_none() {
                return Err(EFAULT);
            }
            stack_page = stack_page.checked_add(FRAME_SIZE).ok_or(EFAULT)?;
        }
        vmas.insert_fixed(
            layout.stack_base,
            layout.stack_end - layout.stack_base,
            RegionKind::Stack,
        )
        .map_err(|errno| errno.code())?;

        *self = Self {
            initialized: true,
            root_phys: root.start_phys(),
            layout,
            generation,
            // This slot's previous process went away with its whole address
            // space. Counting its parent tables against this one would make
            // `mmap` fail after a few processes had used the slot.
            table_count: 0,
            vmas,
        };
        Ok(())
    }
}

/// PTE capture storage for one surface operation. A full 1280×800 surface has
/// 1000 pages, too large for the 16 KiB kernel stack. Keeping it static makes
/// capture-then-commit possible.
struct SurfacePtes(UnsafeCell<[u64; MAX_SURFACE_PAGES_PER_MAPPING]>);

// SAFETY: SurfacePtes is accessed only inside an mm::IrqGuard critical section,
// on the single boot core. Map, unmap, and teardown never overlap while IF=0,
// and no reference to the array escapes that section.
unsafe impl Sync for SurfacePtes {}

static SURFACE_PTES: SurfacePtes = SurfacePtes(UnsafeCell::new([0; MAX_SURFACE_PAGES_PER_MAPPING]));

/// Save IF and mask interrupts, restoring the previous state on drop.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop reads RFLAGS and cli masks interrupts in ring 0.
        // The stack access is intentional (therefore no `nostack`); cli changes
        // IF (therefore no `preserves_flags`). Syscall entry is already CPL0.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }

    /// The bookkeeping of the process in `slot`. `self` has interrupts off until
    /// the closure returns; nothing else borrows it.
    fn with_state<R>(&self, slot: usize, f: impl FnOnce(Option<&mut ProcessMm>) -> R) -> R {
        slots::with_mm(slot, f)
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        const RFLAGS_IF: u64 = 1 << 9;
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set on entry, so sti restores exactly that state.
            // No memory or stack operands are involved.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

fn current_root() -> Option<Frame> {
    let cr3: u64;
    // SAFETY: reading CR3 is legal at CPL0 and has no memory/stack side effect.
    // Every caller holds IrqGuard, so the selected address space cannot change.
    unsafe { core::arch::asm!("mov {value}, cr3", value = out(reg) cr3, options(nomem, nostack)) };
    Frame::from_phys(cr3 & PHYS_MASK)
}

fn read_entry(table: Frame, index: usize) -> u64 {
    let ptr = (table.start_phys() + (index * 8) as u64) as *const u64;
    // SAFETY: every index is masked to 0..512, so this aligned 8-byte read is
    // inside an allocator-owned 4 KiB table frame. memory.rs guarantees such
    // frames are below 4 GiB and supervisor identity-mapped. IrqGuard keeps the
    // live table stable for the duration of the walk.
    unsafe { core::ptr::read_volatile(ptr) }
}

fn write_entry_phys(entry_phys: u64, value: u64) {
    let ptr = entry_phys as *mut u64;
    // SAFETY: entry_phys is either a validated table Frame plus a masked
    // 0..512 index, or an address returned by prepare_current_leaf /
    // walk_current_leaf. It therefore names an aligned u64 inside an owned,
    // identity-mapped table frame. Frames are retained even when empty, and
    // IrqGuard prevents concurrent table mutation during this volatile write.
    unsafe { core::ptr::write_volatile(ptr, value) };
}

fn invalidate(page: u64) {
    // SAFETY: page is a checked, page-aligned user virtual address in the
    // currently loaded CR3. invlpg changes only that TLB entry; the instruction
    // does not access the Rust stack or alter integer flags.
    unsafe {
        core::arch::asm!("invlpg [{page}]", page = in(reg) page, options(nostack, preserves_flags))
    };
}

#[derive(Clone, Copy)]
enum PrepareError {
    NoFrames,
    TableLimit,
    InvalidTables,
    AlreadyMapped,
}

impl ProcessMm {
    /// Create missing parents and return the physical address of an empty leaf.
    /// No leaf is written here, so failure needs no data-page rollback. Each new
    /// parent is recorded before being linked. On any later failure the caller
    /// frees this mapping's data frames, while the empty parents stay linked and
    /// inventoried for a future address-space teardown; they are never freed here.
    fn prepare_current_leaf(&mut self, root: Frame, page: u64) -> Result<u64, PrepareError> {
        if !(USER_BASE..USER_END).contains(&page) || !page.is_multiple_of(FRAME_SIZE) {
            return Err(PrepareError::InvalidTables);
        }
        let mut table = root;
        for shift in [39, 30, 21] {
            let index = ((page >> shift) & 0x1ff) as usize;
            let entry = read_entry(table, index);
            if entry & PT_PRESENT != 0 {
                if entry & (PT_USER | PT_RW) != (PT_USER | PT_RW) || entry & PT_HUGE != 0 {
                    return Err(PrepareError::InvalidTables);
                }
                table = Frame::from_phys(entry & PHYS_MASK).ok_or(PrepareError::InvalidTables)?;
                continue;
            }
            if entry != 0 {
                return Err(PrepareError::InvalidTables);
            }
            let child = self.allocate_table()?;
            let child_phys = child.start_phys();
            write_entry_phys(
                table.start_phys() + (index * 8) as u64,
                child_phys | PT_PRESENT | PT_USER | PT_RW,
            );
            table = child;
        }
        let index = ((page >> 12) & 0x1ff) as usize;
        if read_entry(table, index) != 0 {
            return Err(PrepareError::AlreadyMapped);
        }
        Ok(table.start_phys() + (index * 8) as u64)
    }
}

/// Validate a present user leaf and return its frame plus physical PTE address.
fn walk_current_leaf(root: Frame, page: u64, writable: bool) -> Option<(Frame, u64)> {
    if !(USER_BASE..USER_END).contains(&page) || !page.is_multiple_of(FRAME_SIZE) {
        return None;
    }
    let required = PT_PRESENT | PT_USER | if writable { PT_RW } else { 0 };
    let mut table = root;
    for shift in [39, 30, 21] {
        let entry = read_entry(table, ((page >> shift) & 0x1ff) as usize);
        if entry & required != required || entry & PT_HUGE != 0 {
            return None;
        }
        table = Frame::from_phys(entry & PHYS_MASK)?;
    }
    let index = ((page >> 12) & 0x1ff) as usize;
    let entry = read_entry(table, index);
    if entry & required != required {
        return None;
    }
    let frame = Frame::from_phys(entry & PHYS_MASK)?;
    Some((frame, table.start_phys() + (index * 8) as u64))
}

/// Give a new zeroed frame to `page` of the loaded address space and read it back.
/// After an error the page is as it was; empty parents may stay (see
/// [`ProcessMm::prepare_current_leaf`]).
fn map_anonymous_page(mm: &mut ProcessMm, root: Frame, page: u64) -> Result<(), i64> {
    let frame = memory::alloc_zeroed_for_program().ok_or(ENOMEM)?;
    let pte = match mm.prepare_current_leaf(root, page) {
        Ok(address) if address != 0 => address,
        Ok(_) | Err(PrepareError::InvalidTables | PrepareError::AlreadyMapped) => {
            memory::free(frame);
            return Err(EFAULT);
        }
        Err(PrepareError::NoFrames | PrepareError::TableLimit) => {
            memory::free(frame);
            return Err(ENOMEM);
        }
    };
    write_entry_phys(pte, frame.start_phys() | LEAF_FLAGS);
    invalidate(page);
    // The backing frame must be the exact frame allocated for this page, not
    // merely some present RW mapping.
    let valid = walk_current_leaf(root, page, true).is_some_and(|(actual, _)| actual == frame)
        && memory::current_user_page_flags(page).is_some_and(|flags| flags & USER_PAGE_RW != 0);
    if !valid {
        write_entry_phys(pte, 0);
        invalidate(page);
        memory::free(frame);
        return Err(EFAULT);
    }
    Ok(())
}

/// Clear the anonymous pages from `start` to `end` and free each one's frame
/// once: a page is cleared before its frame goes back, so a second pass finds
/// nothing. It ends at the first page that is not mapped, and says how many it
/// freed. `loaded` is whether `root` is the address space in CR3. `between` runs
/// after each page, with nothing of this module borrowed by this function.
fn unmap_anonymous(root: Frame, start: u64, end: u64, loaded: bool, between: impl Fn()) -> usize {
    let mut freed = 0;
    for page in (start..end).step_by(FRAME_SIZE as usize) {
        let Some((frame, pte)) = walk_current_leaf(root, page, true) else {
            break;
        };
        write_entry_phys(pte, 0);
        if loaded {
            invalidate(page);
        }
        memory::free(frame);
        freed += 1;
        between();
    }
    freed
}

/// Roll back surface PTEs without touching their frames. The registry retains
/// frame ownership on every mapping failure, exactly as it does after unmap.
fn rollback_surface_committed(start: u64, committed: usize, ptes: &[u64]) {
    for (index, pte) in ptes.iter().copied().take(committed).enumerate() {
        if pte != 0 {
            write_entry_phys(pte, 0);
        }
        if let Some(delta) = (index as u64).checked_mul(FRAME_SIZE)
            && let Some(page) = start.checked_add(delta)
        {
            invalidate(page);
        }
    }
}

/// Does `start..end` fit in one mapping of `pid`, as its list is now? Not to be
/// called while this module works on that list.
pub(in crate::userland) fn contains(pid: u32, start: u64, end: u64) -> bool {
    let (slot, generation) = decode_pid(pid);
    slot != 0
        && IrqGuard::new().with_state(slot as usize, |mm| {
            mm.is_some_and(|mm| {
                mm.initialized && mm.generation == generation && mm.vmas.contains(start, end)
            })
        })
}

/// Let `userptr` validate the pointers of `pid` against its one real VMA list.
///
/// Called by the scheduler with the destination PCB's own root and loader
/// facts. First publication builds the list. Every failure
/// leaves no process published instead of retaining a previous one's access.
///
/// Indexes the per-PID table by slot (lower 8 bits of pid) and validates
/// that the stored generation matches the live PCB's generation.
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn publish_process(pid: u32, root_phys: u64, layout: Option<LoaderLayout>) {
    let Some(layout) = layout.filter(|_| pid != 0) else {
        userptr::clear();
        return;
    };
    let Some(root) = Frame::from_phys(root_phys & PHYS_MASK) else {
        userptr::clear();
        return;
    };
    let (slot_decoded, generation) = decode_pid(pid);
    if slot_decoded == 0 {
        userptr::clear();
        return;
    }
    let slot = match usize::try_from(slot_decoded) {
        Ok(s) => s,
        Err(_) => {
            userptr::clear();
            return;
        }
    };
    let irq = IrqGuard::new();
    irq.with_state(slot, |mm| {
        let Some(mm) = mm else {
            userptr::clear();
            return;
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        // If already initialized with a different generation, this is a stale PID.
        // If not initialized, proceed to initialize (fresh process or recycled slot).
        if mm.initialized && mm.generation != generation {
            userptr::clear();
            return;
        }
        if mm.initialize(root, layout, generation).is_err() {
            userptr::clear();
            return;
        }
        userptr::publish(pid);
    });
}

/// `mmap(len) -> address` and `mem_map_aligned`: allocate one bounded anonymous
/// user-RW mapping.
#[inline(never)] // a row of the stack budget gate
pub(super) fn sys_mmap(request: Result<MappingRequest, Errno>) -> i64 {
    let irq = IrqGuard::new();
    let pid = sched::current_pid();
    if pid == 0 {
        return super::EPERM;
    }
    let (slot_decoded, generation) = decode_pid(pid);
    if slot_decoded == 0 {
        return super::EPERM;
    }
    let slot_idx = match usize::try_from(slot_decoded) {
        Ok(s) => s,
        Err(_) => return super::EPERM,
    };
    let Some(root) = current_root() else {
        return EFAULT;
    };
    let request = match request {
        Ok(request) => request,
        Err(errno) => return errno.code(),
    };
    let Some(layout) = sched::current_bounds() else {
        return EFAULT;
    };

    // Do not start what cannot end. Each frame is asked for again below.
    if request.pages() as u64 > memory::available_for_programs() {
        return ENOMEM;
    }

    // The policy has addresses for it, and memory to note them. They are taken
    // before the first page, because other threads of the process may map
    // meanwhile. They may be those of a released mapping: `sys_munmap` clears
    // its entries before anybody else runs, and an entry that is still there
    // would be refused below (`AlreadyMapped`).
    let reserved = irq.with_state(slot_idx, |mm| {
        let Some(mm) = mm else {
            return Err(super::EPERM);
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if mm.initialized && mm.generation != generation {
            return Err(super::EPERM);
        }
        mm.initialize(root, layout, generation)?;
        let plan = mm.vmas.plan(request).map_err(|errno| errno.code())?;
        mm.vmas.reserve(plan).map_err(|errno| errno.code())?;
        userptr::publish(pid);
        Ok((plan.base(), plan.end()))
    });
    let (start, end) = match reserved {
        Ok(range) => range,
        Err(errno) => return errno,
    };

    // Clearing much memory takes a while, so the timer and the others get in.
    // Nothing of this module is borrowed then. A process that is ended
    // meanwhile ends when this call is over (`Operation`), so its root stays
    // the loaded one here. Until its page is there, an address of the mapping
    // is a page fault for the program and EFAULT for a system call, and
    // `munmap` refuses the mapping.
    let operation = turn::Operation::begin();
    for page in (start..end).step_by(FRAME_SIZE as usize) {
        crate::power::window();
        turn::share();
        let mapped = if turn::dying() {
            Err(EFAULT)
        } else {
            irq.with_state(slot_idx, |mm| {
                map_anonymous_page(mm.ok_or(EFAULT)?, root, page)
            })
        };
        if let Err(errno) = mapped {
            // Give all of it back. Nobody else maps before the pages are gone:
            // the timer comes in between them, and switches to nobody. Should
            // the machine not have one frame to cut the list, the addresses
            // stay taken, without pages: the process cannot use them.
            irq.with_state(slot_idx, |mm| {
                if let Some(mm) = mm
                    && let Ok(request) = UnmapRequest::new(start, request.requested_len())
                    && let Ok(release) = mm.vmas.find_release(request)
                {
                    let _ = mm.vmas.release(release);
                }
            });
            unmap_anonymous(root, start, page, true, crate::power::window);
            return errno;
        }
    }
    drop(operation);
    start as i64
}

/// `munmap(address, len) -> 0`: release exactly one mapping from `sys_mmap`.
///
/// `#[inline(never)]`: the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) models the `munmap` chain
/// (`dispatch_inner → sys_munmap`) and measures its frame from the
/// disassembly. A release build that inlines this body into `dispatch_inner`
/// erases the call edge and the symbol, which makes the gate red rather than
/// wrong: a call target it cannot see cannot be measured. This is the pin that
/// keeps the modeled edge real; `munmap` is not hot.
#[inline(never)]
pub(super) fn sys_munmap(address: u64, len: u64) -> i64 {
    let irq = IrqGuard::new();
    let pid = sched::current_pid();
    if pid == 0 {
        return super::EPERM;
    }
    let (slot_decoded, generation) = decode_pid(pid);
    if slot_decoded == 0 {
        return super::EPERM;
    }
    let slot_idx = match usize::try_from(slot_decoded) {
        Ok(s) => s,
        Err(_) => return super::EPERM,
    };
    let Some(root) = current_root() else {
        return EFAULT;
    };
    let request = match UnmapRequest::new(address, len) {
        Ok(request) => request,
        Err(errno) => return errno.code(),
    };

    let found = irq.with_state(slot_idx, |mm| {
        let Some(mm) = mm else {
            return Err(super::EPERM);
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if !mm.initialized || mm.generation != generation || mm.root_phys != root.start_phys() {
            return Err(EFAULT);
        }
        // The release must name one whole mapping: its exact base and the
        // length originally requested for it. A duplicate, partial, or
        // wrong-length munmap is refused by the policy.
        mm.vmas.find_release(request).map_err(|errno| errno.code())
    });
    let release = match found {
        Ok(release) => release,
        Err(errno) => return errno,
    };
    let end = release.end();

    // Every page is checked before the first destructive write. The commit
    // below therefore has no partial-unmap error path. A long mapping takes a
    // while, so the timer comes in, here and below: it switches to nobody, and
    // nothing of this module is borrowed.
    for page in (address..end).step_by(FRAME_SIZE as usize) {
        if walk_current_leaf(root, page, true).is_none() {
            return EFAULT;
        }
        crate::power::window();
    }

    // Drop the mapping from the policy's bookkeeping, which is what the pointer
    // validator sees, before the destructive commit. Without memory for that
    // nothing has changed (ENOMEM). Its addresses are free for
    // another mapping from here on, but no other thread runs until this call is
    // over, and by then the pages are gone and their translations too.
    let released = irq.with_state(slot_idx, |mm| {
        let mm = mm.ok_or(EFAULT)?;
        mm.vmas.release(release).map_err(|errno| errno.code())
    });
    if let Err(errno) = released {
        return errno;
    }
    unmap_anonymous(root, address, end, true, crate::power::window);
    0
}

/// Give back the anonymous pages of the process in `slot`, one mapping at a
/// time: drop it from the policy's bookkeeping, then clear, invalidate and free
/// each of its pages. How many it freed.
fn drain_anonymous(irq: &IrqGuard, slot: usize, between: impl Fn()) -> usize {
    let loaded = current_root();
    let next = |mm: Option<&mut ProcessMm>| {
        let mm = mm.filter(|mm| mm.initialized)?;
        let root = Frame::from_phys(mm.root_phys)?;
        // An error means the bookkeeping does not add up:
        // stop, and free nothing from an unaccounted state. What is still in
        // the page table is counted as kept when the process is reaped.
        let step = mm.vmas.drain_next().ok()??;
        Some((root, step))
    };
    let mut freed = 0;
    while let Some((root, step)) = irq.with_state(slot, next) {
        // `invlpg` is for the loaded address space only; see `teardown_pid`.
        let is_loaded = loaded == Some(root);
        freed += unmap_anonymous(root, step.base(), step.end(), is_loaded, &between);
    }
    freed
}

/// Give back the anonymous pages of `pid`, which is about to end: none of its
/// threads runs again. The timer comes in meanwhile, so the scheduler must not
/// be in the middle of a change. [`teardown_pid`] does the rest.
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn drain(pid: u32) {
    let slot = decode_pid(pid).0 as usize;
    if slot != 0 {
        drain_anonymous(&IrqGuard::new(), slot, crate::power::window);
    }
}

/// Map registry-owned surface frames into `pid`'s dedicated, no-reuse VA band.
///
/// The caller retains frame ownership throughout. Every PTE is prepared before
/// the first one is committed, every committed leaf is read back against the
/// exact physical frame, and every failure clears only the PTEs committed by
/// this call. No surface frame is ever freed here.
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn map_surface(pid: u32, frames: &[u64]) -> Result<u64, i64> {
    if pid == 0 {
        return Err(super::EPERM);
    }
    let (slot_decoded, generation) = decode_pid(pid);
    if slot_decoded == 0 {
        return Err(super::EPERM);
    }
    let slot_idx = usize::try_from(slot_decoded).map_err(|_| super::EPERM)?;
    if frames.is_empty() || frames.len() > MAX_SURFACE_PAGES_PER_MAPPING {
        return Err(super::EINVAL);
    }
    let pages = frames.len();
    let mapped_len = (pages as u64)
        .checked_mul(FRAME_SIZE)
        .ok_or(super::EINVAL)?;
    // Validate every registry frame before touching a page table. Frame handles
    // also prove the physical address is below the 4 GiB identity-map ceiling.
    for phys in frames {
        if *phys == 0 || Frame::from_phys(*phys).is_none() {
            return Err(super::EINVAL);
        }
    }

    let irq = IrqGuard::new();
    let Some(root) = current_root() else {
        return Err(EFAULT);
    };
    let Some(layout) = sched::current_bounds() else {
        return Err(EFAULT);
    };
    irq.with_state(slot_idx, |mm| {
        let Some(mm) = mm else {
            return Err(super::EPERM);
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if mm.initialized && mm.generation != generation {
            return Err(super::EPERM);
        }
        mm.initialize(root, layout, generation)?;

        let start = mm.vmas.surface_next();
        let band_end = layout.stack_base.min(USER_END) - STACK_GUARD_BYTES;
        if start < mm.vmas.limit()
            || band_end < mm.vmas.limit()
            || !start.is_multiple_of(FRAME_SIZE)
        {
            return Err(EFAULT);
        }
        let end = start.checked_add(mapped_len).ok_or(ENOMEM)?;
        if start > band_end || end > band_end {
            return Err(ENOMEM);
        }

        // Ask the pure policy first. The set cannot
        // change under this IF=0 span, and the insertion below receives this same
        // start and length, so it must succeed;
        // should that invariant ever break, the PTE rollback below is exact.
        mm.vmas
            .check_surface(start, mapped_len)
            .map_err(|errno| errno.code())?;

        // Never replace a loader, stack, anonymous, or earlier surface leaf.
        let mut page = start;
        while page < end {
            if walk_current_leaf(root, page, false).is_some() {
                return Err(EFAULT);
            }
            page = page.checked_add(FRAME_SIZE).ok_or(EFAULT)?;
        }

        // SAFETY: this closure runs under IrqGuard on the single boot core, so
        // no other map/unmap/teardown can borrow SURFACE_PTES. The reference
        // stays inside this closure and frames.len() is at most the array cap.
        let ptes = unsafe { &mut *SURFACE_PTES.0.get() };
        ptes.fill(0);

        // Prepare all 1..=1000 leaf addresses before committing any of them.
        // New empty parents remain inventoried on failure; no data frame is
        // allocated or freed by this surface mapping path.
        for (index, slot) in ptes.iter_mut().take(pages).enumerate() {
            let page = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| start.checked_add(delta))
                .ok_or(EFAULT)?;
            match mm.prepare_current_leaf(root, page) {
                Ok(address) if address != 0 => *slot = address,
                Ok(_) | Err(PrepareError::InvalidTables | PrepareError::AlreadyMapped) => {
                    return Err(EFAULT);
                }
                Err(PrepareError::NoFrames | PrepareError::TableLimit) => {
                    return Err(ENOMEM);
                }
            }
        }

        // Commit and invalidate each new translation. All arithmetic and frame
        // handles were validated above; the rollback is defensive fail-closed
        // handling for a violated internal invariant, never a user-triggered
        // partial mapping.
        for (index, slot) in ptes.iter().copied().take(pages).enumerate() {
            let Some(frame) = frames.get(index).and_then(|phys| Frame::from_phys(*phys)) else {
                rollback_surface_committed(start, index, ptes);
                return Err(EFAULT);
            };
            if slot == 0 {
                rollback_surface_committed(start, index, ptes);
                return Err(EFAULT);
            }
            write_entry_phys(slot, frame.start_phys() | LEAF_FLAGS);
            let Some(page) = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| start.checked_add(delta))
            else {
                rollback_surface_committed(start, index + 1, ptes);
                return Err(EFAULT);
            };
            invalidate(page);
        }

        // Prove every effective mapping names the exact registry frame and is
        // writable by ring 3 before publishing its VMA.
        for (index, expected) in frames.iter().copied().enumerate() {
            let Some(page) = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| start.checked_add(delta))
            else {
                rollback_surface_committed(start, pages, ptes);
                return Err(EFAULT);
            };
            let valid = Frame::from_phys(expected).is_some_and(|expected| {
                walk_current_leaf(root, page, true).is_some_and(|(actual, _)| actual == expected)
            }) && memory::current_user_page_flags(page)
                .is_some_and(|flags| flags & USER_PAGE_RW != 0);
            if !valid {
                rollback_surface_committed(start, pages, ptes);
                return Err(EFAULT);
            }
        }

        if let Err(errno) = mm.vmas.insert_surface(start, mapped_len) {
            rollback_surface_committed(start, pages, ptes);
            return Err(errno.code());
        }
        userptr::publish(pid);
        Ok(start)
    })
}

/// Remove one surface view after proving every PTE still names the exact
/// registry frame. The captured PTEs are cleared and invalidated, but the
/// frames are deliberately not freed: `gfx_surface` frees them after this
/// success, while the lazy dead-owner prune frees them after process teardown.
pub(in crate::userland) fn unmap_surface(pid: u32, base: u64, frames: &[u64]) -> Result<(), i64> {
    if pid == 0 {
        return Err(super::EPERM);
    }
    let (slot_decoded, generation) = decode_pid(pid);
    if slot_decoded == 0 {
        return Err(super::EPERM);
    }
    let slot_idx = usize::try_from(slot_decoded).map_err(|_| super::EPERM)?;
    if frames.is_empty() || frames.len() > MAX_SURFACE_PAGES_PER_MAPPING {
        return Err(super::EINVAL);
    }
    let pages = frames.len();
    let mapped_len = (pages as u64)
        .checked_mul(FRAME_SIZE)
        .ok_or(super::EINVAL)?;
    let irq = IrqGuard::new();
    let Some(root) = current_root() else {
        return Err(super::EINVAL);
    };
    irq.with_state(slot_idx, |mm| {
        let Some(mm) = mm else {
            return Err(super::EPERM);
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if !mm.initialized || mm.generation != generation || mm.root_phys != root.start_phys() {
            return Err(super::EINVAL);
        }
        if !mm.vmas.fixed().any(|region| {
            region.is_surface() && region.base() == base && region.mapped_len() == mapped_len
        }) {
            return Err(super::EINVAL);
        }

        // SAFETY: the same single-core IF=0 exclusion as map_surface applies;
        // this mutable capture cannot alias another surface operation.
        let ptes = unsafe { &mut *SURFACE_PTES.0.get() };
        ptes.fill(0);
        for (index, slot) in ptes.iter_mut().take(pages).enumerate() {
            let Some(page) = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| base.checked_add(delta))
            else {
                return Err(super::EINVAL);
            };
            let Some(expected) = frames
                .get(index)
                .filter(|phys| **phys != 0)
                .and_then(|phys| Frame::from_phys(*phys))
            else {
                return Err(super::EINVAL);
            };
            let Some((actual, pte)) = walk_current_leaf(root, page, true) else {
                return Err(super::EINVAL);
            };
            if actual != expected {
                return Err(super::EINVAL);
            }
            *slot = pte;
        }

        // Nothing below can discover a new error: all pages and exact frames
        // were captured above. Remove the validator's VMA first, then clear
        // only the captured PTEs. Frame release belongs to the registry.
        mm.vmas
            .release_surface(base, mapped_len)
            .map_err(|_| super::EINVAL)?;
        for (index, pte) in ptes.iter().copied().take(pages).enumerate() {
            write_entry_phys(pte, 0);
            if let Some(page) = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| base.checked_add(delta))
            {
                invalidate(page);
            }
        }
        Ok(())
    })
}

/// Release every live mmap frame owned by `pid` and reset its live mm state.
/// The separate parent-table inventory is retained in the PID's tombstone.
///
/// Called by the scheduler's termination paths before the process becomes a
/// tombstone: `sys_mmap` maps its pages through `prepare_current_leaf` +
/// `write_entry_phys`, bypassing `memory::map_user_page`/`record_page`, so
/// the loader's `PCB.frames` never records them and neither `free_user_page_table`
/// nor the PCB-frame teardown sees them. Without this drain every exiting
/// process would permanently leak its live mmap frames.
///
/// Returns the number of data frames freed. Each live page's frame is freed
/// at most once: its page is cleared first, and the mmap readback already
/// proved every leaf is the exact allocated frame. From a page whose leaf
/// cannot be walked on, a mapping is left untouched rather than guessed at. Empty
/// parent page-table frames are never freed: they are shared with the loader's mapping
/// hierarchy, and go with the rest of the address space when the process is
/// reaped (`memory::free_user_space`).
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn teardown_pid(pid: u32) -> usize {
    if pid == 0 {
        // PID0 is the ring-0 idle context and can never own mappings
        // (`sys_mmap` refuses it); its slot stays untouched.
        return 0;
    }
    let (slot_decoded, _generation) = decode_pid(pid);
    if slot_decoded == 0 {
        return 0;
    }
    let slot_idx = match usize::try_from(slot_decoded) {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let irq = IrqGuard::new();
    // Read CR3 once, under the guard, before mutating anything: this decides
    // both the walk root and whether `invlpg` is legal below.
    let loaded = current_root();
    // Nothing is left when `drain` was here before.
    let freed = drain_anonymous(&irq, slot_idx, || ());
    irq.with_state(slot_idx, |mm| {
        let Some(mm) = mm else {
            return;
        };
        if !mm.initialized {
            // The process never mapped anything: the slot already holds the
            // empty bookkeeping state, so there is nothing to drain.
            return;
        }
        // `invlpg` only reaches the currently loaded CR3, so it is used only
        // when the dying process's address space is the loaded one (the
        // self-exit/fault paths; a killed non-current process skips it). That
        // is safe because this CPU has no PCID (Merom: no CR4.PCIDE) and the
        // kernel never enables CR4.PGE or creates global pages, so *every*
        // `mov cr3` invalidates the whole TLB. `install_context` skips it only
        // when that address space is loaded already, and this one is not: its
        // translations went when it was left. It is also never loaded again:
        // the process becomes a tombstone, and its root is freed, and may be
        // another's, only once it is reaped. (Issue #69: with a second
        // processor this needs a message to the one that has it loaded.)
        let current = loaded.filter(|frame| frame.start_phys() == mm.root_phys);
        let cr3_is_current = current.is_some();
        // The walk root is the process's own address space, taken from the
        // bookkeeping rather than CR3: on the kill path (`sched::exit` for a
        // non-current pid) the loaded CR3 belongs to somebody else. The walk
        // and the PTE writes go through the kernel identity map, so they do
        // not depend on which CR3 is loaded.
        let root = match current {
            Some(frame) => frame,
            None => match Frame::from_phys(mm.root_phys) {
                Some(frame) => frame,
                // The bookkeeping names no valid table root: nothing can be
                // walked or freed. Discard the dead live-mapping bookkeeping;
                // unidentified data frames are lost, bounded by the policy
                // caps, while the recorded parent provenance stays available.
                None => {
                    mm.reset_live();
                    return;
                }
            },
        };

        // Surface views need the same pop/clear discipline, but their
        // frames are registry-owned. In particular, this loop must never call
        // memory::free: the dead-owner lazy prune in gfx_surface does that once
        // after the process is visibly Exited. Clearing these PTEs first is what
        // makes that later frame release safe under an arbitrary future CR3.
        while let Some(region) = mm.vmas.first_surface() {
            let pages = usize::try_from(region.mapped_len() / FRAME_SIZE).unwrap_or(0);
            if pages == 0 || pages > MAX_SURFACE_PAGES_PER_MAPPING {
                break;
            }
            // SAFETY: teardown holds this module's IrqGuard, excluding every
            // other borrower of SURFACE_PTES on the single boot core. The
            // reference remains scoped to this surface iteration.
            let ptes = unsafe { &mut *SURFACE_PTES.0.get() };
            let mut captured = 0usize;
            let mut page = region.base();
            while captured < pages {
                let Some((_, pte)) = walk_current_leaf(root, page, true) else {
                    break;
                };
                let Some(slot) = ptes.get_mut(captured) else {
                    break;
                };
                *slot = pte;
                captured += 1;
                let Some(next) = page.checked_add(FRAME_SIZE) else {
                    break;
                };
                page = next;
            }

            let popped = matches!(
                mm.vmas.release_surface(region.base(), region.mapped_len()),
                Ok(released) if released.base() == region.base()
            );
            for (index, pte) in ptes.iter().copied().take(captured).enumerate() {
                write_entry_phys(pte, 0);
                if cr3_is_current
                    && let Some(page) = (index as u64)
                        .checked_mul(FRAME_SIZE)
                        .and_then(|delta| region.base().checked_add(delta))
                {
                    invalidate(page);
                }
                // No memory::free here: only the registry owns surface frames.
            }
            if !popped {
                break;
            }
        }

        // The process is dead and its pid is never re-issued, so the whole VMA
        // list resets: fixed loader/stack entries are ownership records only
        // and were never drained as anonymous frames. The bounded parent
        // inventory remains in this tombstone; `memory::free_user_space` frees
        // the parents when the process is reaped, not here. On a non-current kill
        // the killer is published and must stay so; on self-death it is this
        // process, and nobody is from here on.
        mm.reset_live();
        if cr3_is_current {
            userptr::clear();
        }
    });
    freed
}
