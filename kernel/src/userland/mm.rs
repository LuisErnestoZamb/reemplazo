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
//! back, at the latest when the process ends. The views of shared surfaces are in
//! the same window and the same table. The allocation window is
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

use mmpolicy::frames::FrameList;
use mmpolicy::mappings::{self, Block, Memory};
use mmpolicy::{
    Errno, KERNEL_STACK_BYTES, MAX_LOADER_EXTENTS, MAX_TABLE_FRAMES_PER_PROCESS, MappingRequest,
    PAGE_SIZE, RegionKind, UnmapRequest, VmaSet,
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
    /// addresses that the window can touch in the worst alignment. The whole user
    /// window is one GiB, so the loader already owns
    /// the root, PDPT and PD, and only PT frames are counted here. They are
    /// cumulative: neither munmap nor process drain frees them, because loader
    /// and mmap mappings can share every parent level. Which ones they are is in
    /// the page tables themselves.
    table_count: usize,
    /// The pure allocation policy: the window, the live-page
    /// counts, and the list of mappings live in `mmpolicy` so the rules are
    /// host-testable.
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

/// Give a new zeroed frame to `page` of the loaded address space, as [`map_page`]
/// does. After an error the frame is free again.
fn map_anonymous_page(mm: &mut ProcessMm, root: Frame, page: u64) -> Result<(), i64> {
    let frame = memory::alloc_zeroed_for_program().ok_or(ENOMEM)?;
    let mapped = map_page(mm, root, page, frame);
    if mapped.is_err() {
        memory::free(frame);
    }
    mapped
}

/// Map `frame` at `page` of the loaded address space, where nothing may be mapped,
/// and read it back. After an error the page is as it was and the frame still the
/// caller's; empty parents may stay (see [`ProcessMm::prepare_current_leaf`]).
fn map_page(mm: &mut ProcessMm, root: Frame, page: u64, frame: Frame) -> Result<(), i64> {
    let pte = match mm.prepare_current_leaf(root, page) {
        Ok(address) if address != 0 => address,
        Ok(_) | Err(PrepareError::InvalidTables | PrepareError::AlreadyMapped) => {
            return Err(EFAULT);
        }
        Err(PrepareError::NoFrames | PrepareError::TableLimit) => return Err(ENOMEM),
    };
    write_entry_phys(pte, frame.start_phys() | LEAF_FLAGS);
    invalidate(page);
    // The backing frame must be the exact frame meant for this page, not
    // merely some present RW mapping.
    let valid = walk_current_leaf(root, page, true).is_some_and(|(actual, _)| actual == frame)
        && memory::current_user_page_flags(page).is_some_and(|flags| flags & USER_PAGE_RW != 0);
    if !valid {
        write_entry_phys(pte, 0);
        invalidate(page);
        return Err(EFAULT);
    }
    Ok(())
}

/// Clear the pages from `start` to `end` and give each one's frame to `freed`
/// once: a page is cleared before that, so a second pass finds
/// nothing. It ends at the first page that is not mapped, and says how many it
/// cleared. `loaded` is whether `root` is the address space in CR3. `between` runs
/// after each page, with nothing of this module borrowed by this function.
fn clear_pages(
    root: Frame,
    start: u64,
    end: u64,
    loaded: bool,
    freed: impl Fn(Frame),
    between: impl Fn(),
) -> usize {
    let mut cleared = 0;
    for page in (start..end).step_by(FRAME_SIZE as usize) {
        let Some((frame, pte)) = walk_current_leaf(root, page, true) else {
            break;
        };
        write_entry_phys(pte, 0);
        if loaded {
            invalidate(page);
        }
        freed(frame);
        cleared += 1;
        between();
    }
    cleared
}

/// [`clear_pages`] for anonymous memory, whose frames are free afterwards.
fn unmap_anonymous(root: Frame, start: u64, end: u64, loaded: bool, between: impl Fn()) -> usize {
    clear_pages(root, start, end, loaded, memory::free, between)
}

/// [`clear_pages`] for the view of a surface: its frames are the registry's.
fn unmap_view(root: Frame, start: u64, end: u64, loaded: bool, between: impl Fn()) {
    clear_pages(root, start, end, loaded, |_| (), between);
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
/// Indexes the per-PID table by slot (from the PID) and validates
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

/// Take every mapping out of the process in `slot`, one at a
/// time: drop it from the policy's bookkeeping, then clear and invalidate
/// each of its pages, and free the frames of the anonymous ones. How many it freed.
/// Those of a surface are the registry's, which frees them once after the process
/// is visibly Exited; no address space may still have them then.
fn drain_mappings(irq: &IrqGuard, slot: usize, between: impl Fn()) -> usize {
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
        if step.is_surface() {
            unmap_view(root, step.base(), step.end(), is_loaded, &between);
        } else {
            freed += unmap_anonymous(root, step.base(), step.end(), is_loaded, &between);
        }
    }
    freed
}

/// Take the mappings of `pid` out, which is about to end: none of its
/// threads runs again. The timer comes in meanwhile, so the scheduler must not
/// be in the middle of a change. [`teardown_pid`] does the rest.
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn drain(pid: u32) {
    let slot = decode_pid(pid).0 as usize;
    if slot != 0 {
        drain_mappings(&IrqGuard::new(), slot, crate::power::window);
    }
}

/// Map registry-owned surface frames into `pid`, the current process, at the lowest
/// free place of its window.
///
/// The caller retains frame ownership throughout. Every committed leaf is read back
/// against the exact physical frame, and every failure clears exactly the PTEs
/// committed by this call. No surface frame is ever freed here.
///
/// The timer comes in between the pages, as in [`sys_mmap`], but no other thread:
/// so the place stays free until it is noted at the end.
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn map_surface(pid: u32, frames: &FrameList) -> Result<u64, i64> {
    let (slot, generation) = decode_pid(pid);
    if slot == 0 {
        return Err(super::EPERM);
    }
    let slot = slot as usize;
    let mapped_len = surface_bytes(frames)?;
    let irq = IrqGuard::new();
    let root = current_root().ok_or(EFAULT)?;
    let layout = sched::current_bounds().ok_or(EFAULT)?;
    let start = irq.with_state(slot, |mm| {
        // Fail-closed: refuse stale PID references (generation mismatch)
        let mm = mm
            .filter(|mm| !mm.initialized || mm.generation == generation)
            .ok_or(super::EPERM)?;
        mm.initialize(root, layout, generation)?;
        mm.vmas
            .plan_surface(mapped_len)
            .map_err(|errno| errno.code())
    })?;
    let end = start + mapped_len;

    // From the last page to the first, the order in which the list is read. A page
    // that is mapped already is never replaced (`EFAULT`).
    let mut first = end;
    let mut failed = None;
    for (index, phys) in frames.backwards(&memory::ListBlocks) {
        crate::power::window();
        let page = start + index as u64 * FRAME_SIZE;
        let mapped = Frame::from_phys(phys)
            .filter(|_| phys != 0)
            .ok_or(EFAULT)
            .and_then(|frame| {
                irq.with_state(slot, |mm| map_page(mm.ok_or(EFAULT)?, root, page, frame))
            });
        if let Err(errno) = mapped {
            failed = Some(errno);
            break;
        }
        first = page;
    }
    // Its place in the table may need a frame, so this can still be ENOMEM.
    let noted = failed.map_or_else(
        || {
            irq.with_state(slot, |mm| {
                let inserted = mm.ok_or(EFAULT)?.vmas.insert_surface(start, mapped_len);
                inserted.map_err(|errno| errno.code())
            })
        },
        Err,
    );
    if let Err(errno) = noted {
        unmap_view(root, first, end, true, crate::power::window);
        return Err(errno);
    }
    userptr::publish(pid);
    Ok(start)
}

/// The bytes that the view of a surface with these frames takes.
fn surface_bytes(frames: &FrameList) -> Result<u64, i64> {
    (frames.len() as u64)
        .checked_mul(FRAME_SIZE)
        .filter(|len| *len != 0)
        .ok_or(super::EINVAL)
}

/// Remove one surface view after proving every PTE still names the exact
/// registry frame. The PTEs are cleared and invalidated, but the
/// frames are deliberately not freed: `gfx_surface` frees them after this
/// success, while the lazy dead-owner prune frees them after process teardown.
/// After an error nothing has changed.
#[inline(never)] // a row of the stack budget gate
pub(in crate::userland) fn unmap_surface(
    pid: u32,
    base: u64,
    frames: &FrameList,
) -> Result<(), i64> {
    let (slot, generation) = decode_pid(pid);
    if slot == 0 {
        return Err(super::EPERM);
    }
    let slot = slot as usize;
    let mapped_len = surface_bytes(frames)?;
    let irq = IrqGuard::new();
    let root = current_root().ok_or(super::EINVAL)?;
    irq.with_state(slot, |mm| {
        let mm = mm.ok_or(super::EPERM)?;
        // Fail-closed: refuse stale PID references (generation mismatch)
        let live =
            mm.initialized && mm.generation == generation && mm.root_phys == root.start_phys();
        (live && mm.vmas.has_surface(base, mapped_len))
            .then_some(())
            .ok_or(super::EINVAL)
    })?;
    for (index, phys) in frames.backwards(&memory::ListBlocks) {
        crate::power::window();
        let page = base + index as u64 * FRAME_SIZE;
        let actual = walk_current_leaf(root, page, true).map(|(frame, _)| frame);
        if actual.is_none() || actual != Frame::from_phys(phys) {
            return Err(super::EINVAL);
        }
    }

    // Remove the validator's VMA first, as in `sys_munmap`: without memory for that
    // nothing has changed (ENOMEM). Frame release belongs to the registry.
    irq.with_state(slot, |mm| {
        let released = mm.ok_or(EFAULT)?.vmas.release_surface(base, mapped_len);
        released.map_err(|errno| errno.code())
    })?;
    unmap_view(root, base, base + mapped_len, true, crate::power::window);
    Ok(())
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
    // The PTEs of surfaces are clear too from here on: that is what makes the later
    // release of their frames safe under an arbitrary future CR3.
    let freed = drain_mappings(&irq, slot_idx, || ());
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
        let cr3_is_current = loaded.is_some_and(|frame| frame.start_phys() == mm.root_phys);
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
