//! Per-process user VMA ownership plus bounded ALLOC_P0 anonymous mappings.
//!
//! Each process has exactly one allocator-owned `mmpolicy::VmaSet`: the real
//! page-rounded `PT_LOAD` extents, the stack, and every live anonymous mapping.
//! The scheduler asks this module to publish that list on every switch;
//! `userptr` receives a validation-only snapshot, never a coarse envelope.
//! `mmap`/`munmap` update and republish the same list. A pointer in a loader
//! hole or an unmapped gap is absent from the list before the independent
//! per-page page-table proof runs.
//!
//! Anonymous allocation remains deliberately smaller than POSIX `mmap`: the
//! kernel chooses a monotonically increasing address above the highest loader
//! page, every mapping is private/anonymous/zero-filled/user-RW, and `munmap`
//! names one whole mapping. The high-water allocation window is policy only;
//! it is never a pointer-validation envelope. There are no file mappings,
//! hints, protection changes, partial unmaps, or VMA reuse yet.
//!
//! On termination (`sched::exit`, `exit_current`, `on_user_fault`) the
//! scheduler drains a dying process's live mappings through `teardown_pid`,
//! freeing every mmap data frame exactly once. Surface views receive the same
//! PTE clear/invalidation, but their registry-owned frames are not freed here;
//! the registry releases them after the owner is visibly dead. The empty parent
//! page-table frames are deliberately left allocated: they are shared with the
//! loader's mapping hierarchy. Every parent created here is nevertheless recorded in
//! a bounded per-PID inventory, retained in the tombstone so a future full
//! address-space teardown can reclaim it without guessing ownership.

use core::cell::UnsafeCell;

use mmpolicy::{
    Errno, KERNEL_STACK_BYTES, MAX_PAGES_PER_MAPPING, MAX_SURFACE_PAGES_PER_MAPPING,
    MAX_TABLE_FRAMES_PER_PROCESS, MappingRequest, PAGE_SIZE, RegionKind, UnmapRequest, VmaSet,
};

use crate::memory::{self, FRAME_SIZE, Frame, USER_BASE, USER_END, USER_PAGE_RW};
use crate::userland::process::{KERNEL_STACK_SIZE, MAX_PROCS, decode_pid};
use crate::userland::sched;
use crate::userland::userptr;

use super::{EFAULT, ENOMEM};

/// The allocation policy rounds, aligns, and counts pages with its own page
/// size: it must be the kernel's page size.
const _: () = assert!(PAGE_SIZE == FRAME_SIZE);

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

/// `mmpolicy` owns the parent-frame inventory bound used by `table_frames`.
/// The adjacent 4 MiB anonymous window and 16 MiB surface band span 20 MiB;
/// worst-case page alignment intersects eleven 2 MiB PTs, including their one
/// shared boundary PT. The whole user window is one GiB, so the loader already
/// owns the root, PDPT and PD, and only PT frames are new here. Parents allocated
/// here are cumulative because munmap and process drain never free them. Keeping
/// the arithmetic in `mmpolicy` lets host tests prove the array cannot drift
/// small. `allocate_table` fails with TableLimit/ENOMEM before a twelfth frame
/// is added.

#[derive(Clone, Copy)]
struct ProcessMm {
    initialized: bool,
    root_phys: u64,
    layout: LoaderLayout,
    /// Generation from the PCB that owns this mm state. Used to validate
    /// that a PID reference still matches the current process lifetime.
    /// Stale PIDs (different generation) cannot access this table.
    generation: u32,
    /// Physical addresses of parent table frames allocated by mmap. These are
    /// ownership records only: munmap and process drain never free them,
    /// because loader and mmap mappings can share every parent level.
    table_frames: [u64; MAX_TABLE_FRAMES_PER_PROCESS],
    table_count: usize,
    /// The pure allocation policy: both no-reuse high-water marks, live-page
    /// counts, and the VMA array live in `mmpolicy` so the rules are
    /// host-testable. In particular, `vmas.surface_next()` is the only surface
    /// band cursor; there is no kernel-side duplicate that could drift.
    vmas: VmaSet,
}

impl ProcessMm {
    const EMPTY: Self = Self {
        initialized: false,
        root_phys: 0,
        layout: LoaderLayout::NONE,
        generation: 0,
        table_frames: [0; MAX_TABLE_FRAMES_PER_PROCESS],
        table_count: 0,
        vmas: VmaSet::new(0, 0),
    };

    /// Allocate and record a parent before it can be linked into the live
    /// hierarchy. Capacity is checked first, so exhaustion cannot create an
    /// untracked frame. The caller reports both allocator and inventory
    /// exhaustion as ENOMEM and releases the mapping's data frames.
    fn allocate_table(&mut self) -> Result<Frame, PrepareError> {
        let slot = self
            .table_frames
            .get_mut(self.table_count)
            .ok_or(PrepareError::TableLimit)?;
        let frame = memory::alloc_zeroed().ok_or(PrepareError::NoFrames)?;
        *slot = frame.start_phys();
        self.table_count += 1;
        Ok(frame)
    }

    /// Clear live mapping state for a dead, never-reissued PID while keeping
    /// its parent-frame provenance available to a future address-space
    /// teardown. No frame is freed here; table ownership is shared with the
    /// loader hierarchy until that future teardown proves otherwise.
    fn reset_live(&mut self) {
        let table_frames = self.table_frames;
        let table_count = self.table_count;
        let generation = self.generation;
        *self = Self::EMPTY;
        self.table_frames = table_frames;
        self.table_count = table_count;
        self.generation = generation;
    }

    fn publish(&self) {
        userptr::set_vmas(self.vmas);
    }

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

        // The coarse PCB extent is used only to derive the no-reuse allocation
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
        let mut vmas = VmaSet::new(window.start(), window.limit());

        // The current loader ABI stages one immutable executable. Re-parse its
        // already validated program headers to recover every real PT_LOAD page
        // extent, then prove each named page exists in this process's own root.
        // A mismatch or malformed image creates no partial ProcessMm state.
        //
        // The image is resolved by `boot_image_bytes()` — the same rule the
        // boot path used to pick what it entered (`init` → `hello` → the D-57
        // ring-3 `sshd3`). Hardcoding `hello` here silently left every other
        // image without VMAs, so its first user-pointer syscall was `EFAULT`.
        let raw = crate::userland::module::boot_image_bytes().ok_or(EFAULT)?;
        let image = crate::userland::elf::parse(raw).map_err(|_| EFAULT)?;
        let mut lowest = u64::MAX;
        let mut highest = 0u64;
        for segment in image.segments() {
            let segment_end = segment.vaddr.checked_add(segment.memsz).ok_or(EFAULT)?;
            let first = segment.vaddr - (segment.vaddr % FRAME_SIZE);
            let last = segment_end
                .div_ceil(FRAME_SIZE)
                .checked_mul(FRAME_SIZE)
                .ok_or(EFAULT)?;
            let mapped_len = last.checked_sub(first).ok_or(EFAULT)?;
            let mut page = first;
            while page < last {
                if walk_current_leaf(root, page, false).is_none() {
                    return Err(EFAULT);
                }
                page = page.checked_add(FRAME_SIZE).ok_or(EFAULT)?;
            }
            vmas.insert_fixed(first, mapped_len, RegionKind::Loader)
                .map_err(|errno| errno.code())?;
            lowest = lowest.min(first);
            highest = highest.max(last);
        }
        // `user_load_bounds` derived these PCB values from the same root. An
        // exact match proves the parsed image and the PCB describe one layout,
        // including the real holes between PT_LOAD extents.
        if lowest != layout.brk_base || highest != layout.brk_end {
            return Err(EFAULT);
        }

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
            table_frames: [0; MAX_TABLE_FRAMES_PER_PROCESS],
            table_count: 0,
            vmas,
        };
        Ok(())
    }
}

struct MmState(UnsafeCell<[ProcessMm; MAX_PROCS]>);

// SAFETY: the only access is through IrqGuard::with_state. That guard disables
// interrupts on the single boot core before borrowing the UnsafeCell and keeps
// the borrow scoped to one closure, so no IRQ/context switch or second mutable
// borrower can overlap it. User code never runs while the borrow is live.
unsafe impl Sync for MmState {}

static STATE: MmState = MmState(UnsafeCell::new([ProcessMm::EMPTY; MAX_PROCS]));

/// PTE capture storage for one surface operation. A full 1280×800 surface has
/// 1000 pages, far beyond ALLOC_P0's 64-page arrays and too large for the
/// 16 KiB kernel stack. Keeping it static makes capture-then-commit possible
/// without changing the anonymous mapping's bounded arrays.
struct SurfacePtes(UnsafeCell<[u64; MAX_SURFACE_PAGES_PER_MAPPING]>);

// SAFETY: SurfacePtes is accessed only inside an mm::IrqGuard critical section,
// on the single boot core. Map, unmap, and teardown never overlap while IF=0,
// and no reference to the array escapes that section.
unsafe impl Sync for SurfacePtes {}

static SURFACE_PTES: SurfacePtes = SurfacePtes(UnsafeCell::new([0; MAX_SURFACE_PAGES_PER_MAPPING]));

/// Scratch storage that would otherwise consume the deepest mm call chains'
/// stack frames. The anonymous arrays hold one in-flight mmap; the policy
/// snapshot is only the surface dry run, never the process's published state.
struct MmScratch {
    mmap_frames: [Option<Frame>; MAX_PAGES_PER_MAPPING],
    mmap_ptes: [u64; MAX_PAGES_PER_MAPPING],
    surface_policy_check: VmaSet,
}

struct MmScratchCell(UnsafeCell<MmScratch>);

// SAFETY: every access is inside an mm::IrqGuard critical section on the single
// boot core. IF=0 excludes IRQs and context switches, sys_mmap and map_surface
// cannot overlap, and no scratch reference escapes its guard. The real VmaSet
// remains in ProcessMm: a dry-run failure touches only scratch, and sys_mmap
// publishes no VMA until its commit succeeds.
unsafe impl Sync for MmScratchCell {}

static MM_SCRATCH: MmScratchCell = MmScratchCell(UnsafeCell::new(MmScratch {
    mmap_frames: [None; MAX_PAGES_PER_MAPPING],
    mmap_ptes: [0; MAX_PAGES_PER_MAPPING],
    surface_policy_check: VmaSet::new(0, 0),
}));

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

    fn with_state<R>(&self, f: impl FnOnce(&mut [ProcessMm; MAX_PROCS]) -> R) -> R {
        // SAFETY: `self` proves this thread executed cli before the borrow and
        // restores IF only after the closure returns. STATE has no other access
        // path; the closure-scoped &mut cannot overlap an IRQ or context switch.
        f(unsafe { &mut *STATE.0.get() })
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

fn free_frames(frames: &[Option<Frame>; MAX_PAGES_PER_MAPPING]) {
    for frame in frames.iter().flatten() {
        memory::free(*frame);
    }
}

fn rollback_committed(
    start: u64,
    committed: usize,
    ptes: &[u64; MAX_PAGES_PER_MAPPING],
    frames: &[Option<Frame>; MAX_PAGES_PER_MAPPING],
) {
    for index in 0..committed {
        let Some(pte) = ptes.get(index).copied() else {
            continue;
        };
        if pte != 0 {
            write_entry_phys(pte, 0);
        }
        if let Some(delta) = (index as u64).checked_mul(FRAME_SIZE)
            && let Some(page) = start.checked_add(delta)
        {
            invalidate(page);
        }
    }
    free_frames(frames);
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

/// Publish `pid`'s one real VMA list for pointer validation.
///
/// Called by the scheduler with the destination PCB's own root and loader
/// facts. First publication builds the list; later switches republish the
/// allocator's live state, including holes left by `munmap`. Every failure
/// clears the snapshot instead of retaining a previous process's access.
///
/// Indexes the per-PID table by slot (lower 8 bits of pid) and validates
/// that the stored generation matches the live PCB's generation.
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
    irq.with_state(|state| {
        let Some(mm) = state.get_mut(slot) else {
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
        mm.publish();
    });
}

/// `mmap(len) -> address`: allocate one bounded anonymous user-RW mapping.
pub(super) fn sys_mmap(len: u64) -> i64 {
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
    let request = match MappingRequest::new(len) {
        Ok(request) => request,
        Err(errno) => return errno.code(),
    };
    let Some(layout) = sched::current_bounds() else {
        return EFAULT;
    };

    irq.with_state(|state| {
        let Some(mm) = state.get_mut(slot_idx) else {
            return super::EPERM;
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if mm.initialized && mm.generation != generation {
            return super::EPERM;
        }
        if let Err(errno) = mm.initialize(root, layout, generation) {
            return errno;
        }
        // The plan is the policy's preflight: a free VMA slot, the live-page
        // budget, and the allocation window are all checked before any frame
        // or page table is touched. The address is the high-water mark, so it
        // is never one that was used before.
        let plan = match mm.vmas.plan(request) {
            Ok(plan) => plan,
            Err(errno) => return errno.code(),
        };
        let start = plan.base();
        let end = plan.end();
        let pages = plan.pages();

        // Collision preflight: never replace a loader, stack, or prior heap
        // mapping. The window is empty by construction, but prove it anyway.
        let mut page = start;
        while page < end {
            let collision = walk_current_leaf(root, page, false).is_some();
            let Some(next_page) = page.checked_add(FRAME_SIZE) else {
                return EFAULT;
            };
            if collision && mmpolicy::ranges_overlap(start, end, page, next_page) {
                return EFAULT;
            }
            page = next_page;
        }

        // SAFETY: this closure runs under IrqGuard on the single boot core, so
        // no other mmap or surface dry run can borrow MM_SCRATCH. The reference
        // stays inside this closure; clearing both arrays discards only the
        // previous completed operation's scratch, never live process state.
        let scratch = unsafe { &mut *MM_SCRATCH.0.get() };
        scratch.mmap_frames.fill(None);
        scratch.mmap_ptes.fill(0);
        for frame_slot in scratch.mmap_frames.iter_mut().take(pages) {
            match memory::alloc_zeroed() {
                Some(frame) => *frame_slot = Some(frame),
                None => {
                    free_frames(&scratch.mmap_frames);
                    return ENOMEM;
                }
            }
        }

        // Prepare every leaf before committing any of them. A failure frees
        // all data frames. Any empty parents already created stay linked but
        // are all in this process's bounded table inventory; none is freed or
        // left untracked, including the inventory-exhaustion error path.
        for index in 0..pages {
            let Some(page) = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| start.checked_add(delta))
            else {
                free_frames(&scratch.mmap_frames);
                return EFAULT;
            };
            let Some(pte) = scratch.mmap_ptes.get_mut(index) else {
                free_frames(&scratch.mmap_frames);
                return EFAULT;
            };
            match mm.prepare_current_leaf(root, page) {
                Ok(address) if address != 0 => *pte = address,
                Ok(_) | Err(PrepareError::InvalidTables | PrepareError::AlreadyMapped) => {
                    free_frames(&scratch.mmap_frames);
                    return EFAULT;
                }
                Err(PrepareError::NoFrames | PrepareError::TableLimit) => {
                    free_frames(&scratch.mmap_frames);
                    return ENOMEM;
                }
            }
        }

        // Commit is infallible: all frames and all empty PTE addresses were
        // validated above. Each new mapping gets a TLB invalidation before it
        // can become visible to ring 3 again.
        for index in 0..pages {
            let (Some(frame), Some(pte)) = (
                scratch.mmap_frames.get(index).copied().flatten(),
                scratch.mmap_ptes.get(index).copied(),
            ) else {
                rollback_committed(start, index, &scratch.mmap_ptes, &scratch.mmap_frames);
                return EFAULT;
            };
            write_entry_phys(pte, frame.start_phys() | LEAF_FLAGS);
            if let Some(page) = (index as u64)
                .checked_mul(FRAME_SIZE)
                .and_then(|delta| start.checked_add(delta))
            {
                invalidate(page);
            } else {
                rollback_committed(start, index + 1, &scratch.mmap_ptes, &scratch.mmap_frames);
                return EFAULT;
            }
        }

        // Read every effective mapping back before publishing the VMA. The
        // backing frame must be the exact frame allocated for this page, not
        // merely some present RW mapping. On any mismatch, clear exactly the
        // PTEs committed above and free each frame once; adjacent allocations
        // are untouched.
        for index in 0..pages {
            let (Some(page), Some(expected)) = (
                (index as u64)
                    .checked_mul(FRAME_SIZE)
                    .and_then(|delta| start.checked_add(delta)),
                scratch.mmap_frames.get(index).copied().flatten(),
            ) else {
                rollback_committed(start, pages, &scratch.mmap_ptes, &scratch.mmap_frames);
                return EFAULT;
            };
            let valid = walk_current_leaf(root, page, true)
                .is_some_and(|(actual, _)| actual == expected)
                && memory::current_user_page_flags(page)
                    .is_some_and(|flags| flags & USER_PAGE_RW != 0);
            if !valid {
                rollback_committed(start, pages, &scratch.mmap_ptes, &scratch.mmap_frames);
                return EFAULT;
            }
        }

        // Publish the mapping in the policy's bookkeeping. The plan was
        // re-checked against this VMA set, so the reservation cannot fail
        // here; if it ever did, the pages committed above are rolled back
        // exactly like any other failure.
        if let Err(errno) = mm.vmas.reserve(plan) {
            rollback_committed(start, pages, &scratch.mmap_ptes, &scratch.mmap_frames);
            return errno.code();
        }
        mm.publish();
        start as i64
    })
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

    irq.with_state(|state| {
        let Some(mm) = state.get_mut(slot_idx) else {
            return super::EPERM;
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if !mm.initialized || mm.generation != generation || mm.root_phys != root.start_phys() {
            return EFAULT;
        }
        // The release must name one whole mapping: its exact base and the
        // length originally requested for it. A duplicate, partial, or
        // wrong-length munmap is refused by the policy.
        let release = match mm.vmas.find_release(request) {
            Ok(release) => release,
            Err(errno) => return errno.code(),
        };
        let pages = release.pages();
        let end = release.end();

        // Validate and capture every frame/PTE before the first destructive
        // write. The commit below therefore has no partial-unmap error path.
        let mut releases = [None; MAX_PAGES_PER_MAPPING];
        let mut page = address;
        for slot in releases.iter_mut().take(pages) {
            if page >= end {
                return EFAULT;
            }
            let Some((frame, pte)) = walk_current_leaf(root, page, true) else {
                return EFAULT;
            };
            *slot = Some((frame, pte, page));
            let Some(next_page) = page.checked_add(FRAME_SIZE) else {
                return EFAULT;
            };
            page = next_page;
        }
        if page != end {
            return EFAULT;
        }

        // Drop the mapping from the policy's bookkeeping before the
        // destructive commit. The release was validated against the live VMA
        // above, and the IRQ guard keeps the state consistent while the
        // frames are released below.
        if let Err(errno) = mm.vmas.release(release) {
            return errno.code();
        }

        // Every prefix slot and every checked page address was populated by
        // the preflight above. Consequently this loop cannot discover a new
        // error halfway through: it only clears those captured PTEs, invalidates
        // their addresses, and frees each captured frame exactly once.
        for (frame, pte, page) in releases.iter().take(pages).flatten() {
            write_entry_phys(*pte, 0);
            invalidate(*page);
            memory::free(*frame);
        }
        // Removal is now visible to the pointer validator: the just-freed
        // range is a hole in the one real list, not merely a cleared PTE.
        mm.publish();

        0
    })
}

/// Map registry-owned surface frames into `pid`'s dedicated, no-reuse VA band.
///
/// The caller retains frame ownership throughout. Every PTE is prepared before
/// the first one is committed, every committed leaf is read back against the
/// exact physical frame, and every failure clears only the PTEs committed by
/// this call. No surface frame is ever freed here.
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
    irq.with_state(|state| {
        let Some(mm) = state.get_mut(slot_idx) else {
            return Err(super::EPERM);
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if mm.initialized && mm.generation != generation {
            return Err(super::EPERM);
        }
        mm.initialize(root, layout, generation)?;

        let start = mm.vmas.surface_next();
        let band_end = layout.stack_base.min(USER_END);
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

        // Run the pure policy against a snapshot first. The real set cannot
        // change under this IF=0 span, and both calls receive this same start
        // and length from the one policy-owned cursor, so the dry run and real
        // insertion refuse identically. The later insertion must succeed;
        // should that invariant ever break, the PTE rollback below is exact.
        // SAFETY: the same single-core IF=0 exclusion as sys_mmap applies. This
        // is only a scratch snapshot: a failed dry run cannot modify mm.vmas,
        // and the reference ends before the real insertion below.
        let scratch = unsafe { &mut *MM_SCRATCH.0.get() };
        let policy_check = &mut scratch.surface_policy_check;
        *policy_check = mm.vmas;
        policy_check
            .insert_surface(start, mapped_len)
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
        mm.publish();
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
    irq.with_state(|state| {
        let Some(mm) = state.get_mut(slot_idx) else {
            return Err(super::EPERM);
        };
        // Fail-closed: refuse stale PID references (generation mismatch)
        if !mm.initialized || mm.generation != generation || mm.root_phys != root.start_phys() {
            return Err(super::EINVAL);
        }
        if !mm.vmas.regions().iter().any(|region| {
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
        mm.publish();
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
/// at most once: frames are identified by a captured-window walk (mirroring
/// `sys_munmap`'s capture-then-clear-then-free order) and the mmap readback
/// already proved every captured leaf is the exact allocated frame. A page
/// whose leaf cannot be walked is left untouched (its frame leaks, bounded
/// by the policy caps) rather than guessed at. Empty parent page-table
/// frames are never freed: they are shared with the loader's mapping
/// hierarchy. They leak with the rest of the address space until a full
/// teardown exists.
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
    let mut freed = 0usize;
    irq.with_state(|state| {
        let Some(mm) = state.get_mut(slot_idx) else {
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
        // `mov cr3` — and `install_context` writes CR3 unconditionally on
        // every switch — invalidates the whole TLB: stale translations of the
        // drained space cannot survive the next switch. The space is also
        // never loaded again: the process becomes a tombstone and pids are
        // not re-issued after userland starts (`next_pid` only ever grows;
        // the boot-time `reset()` that rewinds it runs before any mmap
        // exists).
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

        // Drain the live VMAs one mapping at a time, mirroring `sys_munmap`:
        // capture every page's (frame, PTE, VA) before the first destructive
        // write, drop the mapping from the policy's bookkeeping, then clear
        // the captured PTEs, invalidate, and free each captured frame exactly
        // once. The slot reset below discards the remaining bookkeeping, so
        // the frames freed here are exactly the pages the policy still
        // counted at entry.
        // The condition re-peeks at the top of every iteration, so a mapping
        // popped in the body is never revisited and an empty set ends the
        // drain.
        while let Some(region) = mm
            .vmas
            .regions()
            .iter()
            .copied()
            .find(|region| region.is_anonymous())
        {
            // Peek the first live mapping in slot order without mutating
            // anything. The IrqGuard keeps the set unmutated until the pop
            // below, so the popped step is provably this region.
            // A live mapping's length is a page multiple by policy (checked
            // again by `drain_next`), so the page count is exact; the capture
            // array bound keeps a corrupted count from writing out of bounds.
            let pages = usize::try_from(region.mapped_len() / FRAME_SIZE).unwrap_or(0);

            // Capture before any destructive write (the bookkeeping pop and
            // the PTE clears both happen after this). A walk failure stops
            // the capture; the commit below then frees exactly the captured
            // prefix and the rest of this mapping leaks (bounded, and its
            // frames stay allocated, so no freed frame is ever referenced).
            let mut captured = [None; MAX_PAGES_PER_MAPPING];
            let mut page = region.base();
            for slot in captured.iter_mut().take(pages) {
                let Some((frame, pte)) = walk_current_leaf(root, page, true) else {
                    break; // suffix of this mapping cannot be identified
                };
                *slot = Some((frame, pte, page));
                match page.checked_add(FRAME_SIZE) {
                    Some(next) => page = next,
                    None => break,
                }
            }

            // Drop exactly the peeked mapping from the bookkeeping. A failed
            // or mismatched pop means the bookkeeping does not add up: stop
            // draining (progress is guaranteed — the slot reset below ends
            // the loop) rather than freeing from an unaccounted state.
            let popped =
                matches!(mm.vmas.drain_next(), Ok(Some(step)) if step.base() == region.base());

            // Commit: clear every captured PTE, invalidate only when this
            // address space is the loaded CR3 (see above), and free each
            // captured frame exactly once. Parent table frames are never
            // freed here — they are shared with the loader's hierarchy.
            for (frame, pte, page) in captured.iter().take(pages).flatten() {
                write_entry_phys(*pte, 0);
                if cr3_is_current {
                    invalidate(*page);
                }
                memory::free(*frame);
                freed += 1;
            }
            if !popped {
                break;
            }
        }

        // Surface views need the same capture/pop/clear discipline, but their
        // frames are registry-owned. In particular, this loop must never call
        // memory::free: the dead-owner lazy prune in gfx_surface does that once
        // after the process is visibly Exited. Clearing these PTEs first is what
        // makes that later frame release safe under an arbitrary future CR3.
        while let Some(region) = mm
            .vmas
            .regions()
            .iter()
            .copied()
            .find(|region| region.is_surface())
        {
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
        // inventory remains in this tombstone for a future full address-space
        // teardown; no parent is freed here. On a non-current kill the published
        // snapshot describes the killer and must stay untouched; on self-death
        // it names this dying root and is cleared fail-closed.
        mm.reset_live();
        if cr3_is_current {
            userptr::clear();
        }
    });
    freed
}
