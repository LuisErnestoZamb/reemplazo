//! Physical frame allocator: bitmap over the neutral `BootInfo` memory map.
//!
//! Design notes:
//! - Bitmap is `[AtomicU64; N]`, not `static mut` (project rule); atomics
//!   also make `alloc` safe if an IRQ handler ever races the boot code.
//! - Bits start as *used*; [`init`] frees the memory map's usable regions,
//!   then re-reserves every boot-owned range: low conventional memory, the
//!   kernel image, the loader's own structure and each boot module. The
//!   adapter already proved those ranges disjoint and accounted for.
//! - Frames are 4 KiB; tracked space is 4 GiB because `entry.S` only
//!   identity-maps the first 4 GiB (regions beyond that are ignored).

use crate::bootinfo::BootInfo;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use mmpolicy::budget::{Limits, Plan};

/// Frame size in bytes (x86-64 standard page).
pub const FRAME_SIZE: u64 = 4096;
/// Physical bytes trackable by this allocator (matches the identity map).
const TRACKED_BYTES: u64 = 4 << 30;
const TOTAL_FRAMES: u64 = TRACKED_BYTES / FRAME_SIZE;
const WORD_COUNT: usize = (TOTAL_FRAMES / 64) as usize; // 128 KiB bitmap

/// 1 = used/reserved, 0 = free. Inline `const` block (not a named const:
/// clippy rejects consts with interior mutability) for the array repeat.
/// Initialized to "all used"; [`init`] frees the available regions.
static BITMAP: [AtomicU64; WORD_COUNT] = [const { AtomicU64::new(u64::MAX) }; WORD_COUNT];

/// A 4 KiB physical frame, identified by frame number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame(u64);

impl Frame {
    /// The null frame handle: never allocated (frame 0 is reserved low
    /// memory), so it can only ever name an inert placeholder.
    pub const fn null() -> Self {
        Self(0)
    }

    /// Physical address of the frame's first byte.
    pub fn start_phys(self) -> u64 {
        self.0 * FRAME_SIZE
    }

    /// Build a frame handle from a physical address (page-table entry
    /// decode). Refuses unaligned or untracked (> 4 GiB) addresses.
    /// **Frame 0 is reserved and never allocated** (low memory is reserved
    /// at init), so `from_phys(0)` returns `None` to prevent treating the
    /// null sentinel as a valid frame.
    #[allow(dead_code)] // used by the userland page-table walker
    pub fn from_phys(addr: u64) -> Option<Self> {
        if addr == 0 {
            return None;
        }
        if !addr.is_multiple_of(FRAME_SIZE) || addr >= TRACKED_BYTES {
            return None;
        }
        Some(Self(addr / FRAME_SIZE))
    }
}

/// Free every frame inside the memory map's usable regions, then reserve
/// every boot-owned range: low memory (< 1 MiB, conservatively), the kernel
/// image (incl. `.bss`: stack, page tables, this bitmap), the loader's own
/// structure and each boot module.
///
/// Reserving the module ranges is what makes their ownership explicit:
/// Multiboot2 §3.6.8 lists them as available RAM, so without this the
/// allocator could hand them out. The early captures in `kernel_main` still
/// run first, exactly as before — reservation is now the second, systematic
/// guarantee rather than a per-consumer hope.
///
/// Call once, before handing frames out. Idempotent.
pub fn init(info: &BootInfo) {
    for area in info.memory.iter() {
        if area.usable {
            let start = area.base.get();
            set_range(start, start.saturating_add(area.length), false);
        }
    }
    // Re-reservations (order matters: free first, then reserve).
    set_range(0, 1 << 20, true); // conventional memory below 1 MiB
    for range in info.owned_ranges() {
        // Rounded out to whole frames, so a partially touched frame is never
        // handed to anyone else.
        set_range(range.start.get(), range.end.get(), true);
    }
}

/// A page of usable RAM below 640 KiB that no boot structure touches. [`init`]
/// keeps all of low memory away from the allocator, so it stays free. The first
/// 32 KiB are skipped: BIOS data and real-mode leftovers live there.
pub(crate) fn free_low_page(info: &BootInfo) -> Option<u64> {
    (0x8000..0x8_0000)
        .step_by(FRAME_SIZE as usize)
        .find(|&page| {
            let end = page + FRAME_SIZE;
            info.memory.iter().any(|area| {
                let start = area.base.get();
                area.usable && start <= page && end <= start.saturating_add(area.length)
            }) && info
                .owned_ranges()
                .all(|range| range.end.get() <= page || range.start.get() >= end)
        })
}

/// Set frames in `[start, end)` to used/free.
///
/// `used=true` reserves every frame the range *touches* (conservative);
/// `used=false` frees only frames *fully inside* the range (a straddling
/// frame may hold non-RAM data, so it must stay reserved).
fn set_range(start: u64, end: u64, used: bool) {
    if end <= start {
        return;
    }
    let (first, last_exclusive) = if used {
        (start / FRAME_SIZE, end.div_ceil(FRAME_SIZE))
    } else {
        (start.div_ceil(FRAME_SIZE), end / FRAME_SIZE)
    };
    // Clamp to tracked space: regions may legitimately extend past 4 GiB.
    for n in first.min(TOTAL_FRAMES)..last_exclusive.min(TOTAL_FRAMES) {
        set_frame(n, used);
    }
}

fn set_frame(n: u64, used: bool) {
    // Beyond 4 GiB: untracked, stays used (never handed out).
    let Some(word) = BITMAP.get((n / 64) as usize) else {
        return;
    };
    let mask = 1u64 << (n % 64);
    // Only a frame that changes counts.
    if used {
        if word.fetch_or(mask, Ordering::Relaxed) & mask == 0 {
            FREE.fetch_sub(1, Ordering::Relaxed);
        }
    } else {
        if word.fetch_and(!mask, Ordering::Relaxed) & mask != 0 {
            FREE.fetch_add(1, Ordering::Relaxed);
        }
        FIRST_FREE.fetch_min((n / 64) as usize, Ordering::Relaxed);
    }
}

/// The word of [`BITMAP`] where [`alloc`] starts to look. Without it each frame
/// would cost a walk over all the memory in use, and a window has a thousand.
/// It only saves time: `alloc` looks at the words before it too before it gives
/// up, so nothing has to keep the two in step.
static FIRST_FREE: AtomicUsize = AtomicUsize::new(0);

/// The zero bits of [`BITMAP`], so that nobody has to count them for each frame
/// that a program gets.
static FREE: AtomicU64 = AtomicU64::new(0);

/// The limits of this boot ([`set_limits`]). Until then programs get nothing.
static PROCESS_PAGES: AtomicUsize = AtomicUsize::new(Limits::NONE.process_pages);
static KERNEL_RESERVE: AtomicU64 = AtomicU64::new(Limits::NONE.kernel_reserve);

/// How the memory is divided; change it here. As many full shares as there can
/// be processes is the most careful division: no process can take what another
/// is allowed. One part in 16 for the kernel, because drivers, the disk and the
/// network ask for frames after the boot.
const PLAN: Plan = Plan {
    processes: crate::userland::process::MAX_PROCS as u64,
    kernel_part: 16,
};

/// Compute what programs may have from the memory that is free now. Call it
/// once, when the kernel has its heap and before the first program.
pub fn set_limits() {
    let free = FREE.load(Ordering::Relaxed);
    let limits = Limits::new(free, PLAN);
    PROCESS_PAGES.store(limits.process_pages, Ordering::Relaxed);
    KERNEL_RESERVE.store(limits.kernel_reserve, Ordering::Relaxed);
    serial_println!(
        "memory: a program may have {} KiB, all of them {} KiB",
        limits.process_pages as u64 * (FRAME_SIZE / 1024),
        limits.available(free) * (FRAME_SIZE / 1024)
    );
}

/// Pages that one process may have: its image, its stack and what it maps.
pub fn process_page_limit() -> usize {
    PROCESS_PAGES.load(Ordering::Relaxed)
}

/// Frames that programs may still get, all of them together.
pub fn available_for_programs() -> u64 {
    let limits = Limits {
        process_pages: process_page_limit(),
        kernel_reserve: KERNEL_RESERVE.load(Ordering::Relaxed),
    };
    limits.available(FREE.load(Ordering::Relaxed))
}

fn is_used(n: u64) -> bool {
    match BITMAP.get((n / 64) as usize) {
        Some(word) => word.load(Ordering::Relaxed) & (1u64 << (n % 64)) != 0,
        None => true, // untracked ⇒ conservatively used
    }
}

/// Hand out the lowest free frame. `None` when memory is exhausted.
pub fn alloc() -> Option<Frame> {
    let first = FIRST_FREE.load(Ordering::Relaxed).min(BITMAP.len());
    for wi in (first..BITMAP.len()).chain(0..first) {
        let word = &BITMAP[wi];
        let mut current = word.load(Ordering::Relaxed);
        loop {
            if current == u64::MAX {
                break; // this word is full, next
            }
            let bit = (!current).trailing_zeros();
            let new = current | (1u64 << bit);
            // Relaxed: single boot core + interrupts; CAS guarantees the
            // bit is claimed exactly once either way.
            match word.compare_exchange_weak(current, new, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => {
                    FREE.fetch_sub(1, Ordering::Relaxed);
                    FIRST_FREE.store(wi, Ordering::Relaxed);
                    return Some(Frame((wi as u64) * 64 + u64::from(bit)));
                }
                Err(actual) => current = actual, // raced (or spurious), retry
            }
        }
    }
    None
}

/// Return a frame to the pool. Double-free is a caller bug: it only clears
/// an already-clear bit (no corruption, but the frame may be handed out
/// twice later).
pub fn free(frame: Frame) {
    set_frame(frame.0, false);
}

/// Hand out `count` frames in one piece, the lowest there are, and say where
/// they start. They go back one by one, with [`free`]. With interrupts off: the
/// search and the claim are two steps.
pub fn alloc_contiguous(count: u64) -> Option<u64> {
    if count == 0 {
        return None;
    }
    let (mut start, mut len) = (0, 0);
    let mut frame = 0;
    while frame < TOTAL_FRAMES {
        if frame % 64 == 0 && BITMAP[(frame / 64) as usize].load(Ordering::Relaxed) == u64::MAX {
            len = 0;
            frame += 64;
            continue;
        }
        if is_used(frame) {
            len = 0;
        } else {
            if len == 0 {
                start = frame;
            }
            len += 1;
            if len == count {
                (start..=frame).for_each(|n| set_frame(n, true));
                return Some(start * FRAME_SIZE);
            }
        }
        frame += 1;
    }
    None
}

/// Number of frames currently free (cross-checked against [`alloc`] in
/// [`selftest`]). The shell's `meminfo` builtin reports it.
pub fn free_count() -> u64 {
    BITMAP
        .iter()
        .map(|w| u64::from((!w.load(Ordering::Relaxed)).count_ones()))
        .sum()
}

/// Carve a **contiguous** run of frames for the kernel heap.
///
/// [`alloc`] hands out the *lowest free* frame, so addresses arrive in
/// increasing order, but they are not guaranteed contiguous: the kernel
/// image, the mbi and reserved E820 regions punch holes in the free
/// pool. We therefore allocate frames and verify contiguity as we go
/// (a run only extends when `next == run_start + run_len * FRAME_SIZE`;
/// any other address closes the run and starts a new one), remember
/// every run, and keep the **longest** one — the longest contiguous
/// prefix of the allocation sequence. Allocation stops early as soon as
/// one run reaches `target` frames; the search budget is twice that, so
/// a couple of holes cannot starve the carve.
///
/// Frames in the runs that lose are returned to the pool (they were all
/// allocated by this call, so no other owner exists), and the winning
/// run stays marked used — that is what makes the region safe for the
/// heap: exclusive, never handed out twice, identity-mapped RAM
/// (`entry.S` maps the first 4 GiB) that the E820 map lists as
/// available.
///
/// Returns `(start_phys, frames)` of the chosen run, or `None` if the
/// pool has no frames at all.
pub fn carve_contiguous(target: u64) -> Option<(u64, u64)> {
    /// Room for a handful of holes (kernel, mbi, ACPI/E820 reservations).
    const MAX_RUNS: usize = 128;
    // Search budget: twice the target, so holes cost us nothing.
    let budget = target.saturating_mul(2);

    let mut runs = [(0u64, 0u64); MAX_RUNS]; // (start, len) of every run seen
    let mut n_runs = 0usize;
    let mut cur = (0u64, 0u64); // run currently being extended
    let mut taken = 0u64;

    while taken < budget {
        let Some(f) = alloc() else { break };
        taken += 1;
        let phys = f.start_phys();
        if cur.1 != 0 && phys == cur.0 + cur.1 * FRAME_SIZE {
            cur.1 += 1; // contiguous: extend the run
        } else {
            // Not contiguous (or first frame): record the run being closed.
            if n_runs == MAX_RUNS {
                fatal("heap carve: free pool too fragmented");
            }
            runs[n_runs] = cur;
            n_runs += 1;
            cur = (phys, 1);
        }
        if cur.1 >= target {
            break; // long enough — stop allocating
        }
    }
    if n_runs == MAX_RUNS {
        fatal("heap carve: free pool too fragmented");
    }
    runs[n_runs] = cur;
    n_runs += 1;

    // The winning run: the longest recorded (first wins on a tie; a
    // run that reached `target` is necessarily the longest, since every
    // earlier run closed before reaching it).
    let mut best = (0u64, 0u64);
    for &run in &runs[..n_runs] {
        if run.1 > best.1 {
            best = run;
        }
    }
    if best.1 == 0 {
        return None; // pool was empty
    }

    // Give back every frame outside the winning run (all of them were
    // allocated by this call — the runs are disjoint by construction).
    for &(start, len) in &runs[..n_runs] {
        if (start, len) == best || len == 0 {
            continue;
        }
        let mut n = start / FRAME_SIZE;
        let end = (start + len * FRAME_SIZE) / FRAME_SIZE;
        while n < end {
            set_frame(n, false);
            n += 1;
        }
    }
    Some(best)
}

/// (start, end) of the kernel image, from symbols defined in `linker.ld`.
/// Read once by the `bootinfo` adapter, which publishes it as the neutral
/// kernel-image range (physical reservation + kernel virtual range).
pub(crate) fn kernel_range() -> (u64, u64) {
    unsafe extern "C" {
        static kernel_start: u8;
        static kernel_end: u8;
    }
    // `addr_of!` only computes the address; linker symbols are never
    // dereferenced (they may not even have backing memory).
    let start = core::ptr::addr_of!(kernel_start) as u64;
    let end = core::ptr::addr_of!(kernel_end) as u64;
    (start, end)
}

/// Print a fatal memory error and park the CPU (no `format!` — no allocator
/// yet, and `serial_println!` formats straight to the UART).
fn fatal(msg: &str) -> ! {
    serial_println!("FATAL: memory: {msg}");
    crate::halt()
}

fn check_range_used(start: u64, end: u64, what: &str) {
    let mut n = start / FRAME_SIZE;
    let last = end.div_ceil(FRAME_SIZE);
    while n < last {
        if !is_used(n) {
            serial_println!("FATAL: {what} frame {n} ({:#x}) is free", n * FRAME_SIZE);
            crate::halt();
        }
        n += 1;
    }
}

fn must_alloc() -> Frame {
    match alloc() {
        Some(f) => f,
        None => fatal("alloc failed while frames were reported free"),
    }
}

/// Machine-checked allocator test: prints `MEM_OK` on success, otherwise
/// dumps context and parks (so `cargo xtask smoke` fails on the marker).
pub fn selftest(info: &BootInfo) {
    let f0 = free_count();
    serial_println!(
        "memory: {f0} frames free ({} KiB)",
        f0 * (FRAME_SIZE / 1024)
    );
    if f0 == 0 {
        fatal("no free frames after init");
    }

    // Reservations must hold: low memory and every boot-owned range.
    let (ks, ke) = (
        info.kernel_image.virt.start.get(),
        info.kernel_image.virt.end.get(),
    );
    serial_println!("memory: kernel {:#x}..{:#x}", ks, ke);
    check_range_used(0, 1 << 20, "low memory");
    check_range_used(ks, ke, "kernel image");
    check_range_used(
        info.loader.structure.start.get(),
        info.loader.structure.end.get(),
        "loader structure",
    );
    for module in info.modules.iter() {
        check_range_used(
            module.range.start.get(),
            module.range.end.get(),
            "boot module",
        );
    }

    // Exhaustion: every free bit must be handed out exactly once. A missed
    // bit leaves free_count() > 0; a duplicate/never-set bit either loops
    // past f0 or leaves bits behind — both caught below.
    let mut n = 0u64;
    while alloc().is_some() {
        n += 1;
        if n > f0 {
            fatal("allocator returned more frames than were free");
        }
    }
    if n != f0 {
        fatal("exhaustion count != free count (missed or duplicated frame)");
    }
    if free_count() != 0 {
        fatal("free bits remain after exhaustion");
    }

    // Deterministic re-init: same inputs must yield the same state.
    init(info);
    let f1 = free_count();
    if f1 != f0 {
        fatal("re-init changed the free-frame count");
    }

    // alloc/free roundtrip: distinct frames, freed frame reused.
    let a = must_alloc();
    let b = must_alloc();
    if a == b {
        fatal("allocator returned the same frame twice");
    }
    free(a);
    let c = must_alloc();
    if c != a {
        fatal("freed frame was not the next one handed out");
    }
    free(b);
    free(c);
    if free_count() != f0 {
        fatal("free count drifted after alloc/free roundtrip");
    }
    if FREE.load(Ordering::Relaxed) != f0 {
        fatal("the count of free frames is not that of the bitmap");
    }

    serial_println!(
        "memory: sample frame {:#x}..{:#x}",
        a.start_phys(),
        a.start_phys() + FRAME_SIZE
    );
    serial_println!("MEM_OK"); // machine-checked by `cargo xtask smoke`
}

/// User address-space machinery. Scoped `allow(dead_code)` because the
/// integrator adds `mod userland;` (the only consumer) after this branch.
#[allow(dead_code)]
mod user_space {
    use super::*;
    use mmpolicy::frames::{FrameList, Memory};

    // --- User address spaces (hito U1) -------------------------------------
    //
    // The boot map in `entry.S` identity-maps the first 4 GiB with 2 MiB pages
    // and PML4[0] as the only top-level entry. A process gets a *new* PML4 whose
    // entry 0 is a copy of that kernel entry with U/S cleared (so kernel RAM is
    // reachable from ring 0 but never from ring 3), and whose entry 1 owns a
    // private PDPT/PD/PT hierarchy for user pages. All table frames come from
    // the allocator below and are returned by `free_user_page_table` on exit.
    //
    // No heap is involved: the frames of a process that is being loaded are in
    // a list that grows by frames of its own (`mmpolicy::frames`). Afterwards
    // the page tables are what says which frames it has.

    /// First user virtual address (PML4[1], 512 GiB). Mirrors
    /// `userland::elf::USER_BASE` — keep both in sync.
    pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
    /// End of the user region: one PDPT entry (1 GiB) above [`USER_BASE`].
    pub const USER_END: u64 = USER_BASE + (1 << 30);
    const _: () = assert!(USER_END - USER_BASE == mmpolicy::USER_REGION_BYTES);
    /// 16 KiB of zeroed, writable user stack at the top of that region.
    pub const USER_STACK_SIZE: u64 = 64 * 1024;

    /// Root + PDPT + PD + PT frames that the loader may use for one process: all
    /// that the user region can have. Its data pages are what is limited
    /// ([`process_page_limit`]).
    const MAX_USER_TABLES: usize = 3 + mmpolicy::MAX_TABLE_FRAMES_PER_PROCESS;

    const PT_PRESENT: u64 = 1 << 0;
    const PT_RW: u64 = 1 << 1;
    const PT_USER: u64 = 1 << 2;
    const PT_HUGE: u64 = 1 << 7;
    const PHYS_MASK: u64 = 0x000f_ffff_ffff_f000;

    /// Effective R/W bit returned by [`current_user_page_flags`]. It is set
    /// only when every level of the mapping permits writes.
    pub const USER_PAGE_RW: u64 = PT_RW;

    /// Why a user mapping was refused.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum UserMapError {
        /// Address outside `[USER_BASE, USER_END)`.
        NotUserAddress,
        /// More page tables than one process may have.
        TableLimit,
        /// The frame allocator could not provide a fresh 4 KiB frame.
        NoFrames,
        /// More data pages than one process may have.
        PageLimit,
        /// A page-table entry already pointed somewhere: refuse to leak the
        /// frame the caller just allocated.
        AlreadyMapped,
        /// A table entry held a physical address this allocator cannot own.
        UntrackedFrame,
    }

    /// One process's page tables and the frames backing them.
    #[derive(Debug)]
    pub struct UserPageTable {
        /// Physical address of the new PML4; load it into CR3 on switch.
        pub root: Frame,
        /// Every frame below, tables and data pages, `root` included.
        owned: FrameList,
        n_tables: usize,
        n_pages: usize,
    }

    /// The blocks of a [`FrameList`], through the identity map.
    struct Blocks;

    impl Memory for Blocks {
        fn alloc(&mut self) -> Option<u64> {
            alloc_zeroed_for_program().map(Frame::start_phys)
        }

        fn free(&mut self, frame: u64) {
            // The list only has frames of this allocator.
            if let Some(frame) = Frame::from_phys(frame) {
                free(frame);
            }
        }

        fn read(&self, block: u64, index: usize) -> u64 {
            Frame::from_phys(block).map_or(0, |block| read_entry(block, index))
        }

        fn write(&mut self, block: u64, index: usize, value: u64) {
            if let Some(block) = Frame::from_phys(block) {
                write_entry(block, index, value);
            }
        }
    }

    /// Hand out a zeroed frame. Used for page tables (so no stale entries can
    /// ever make a user page appear present) and for user data/stack pages (so
    /// a fresh process cannot read the previous owner's bytes).
    pub fn alloc_zeroed() -> Option<Frame> {
        let frame = alloc()?;
        // SAFETY: `alloc` returned this frame exclusively; it is inside the
        // tracked 4 GiB and the boot map identity-maps every such frame as
        // supervisor RW. Single-core boot, no other owner writes it.
        unsafe { core::ptr::write_bytes(frame.start_phys() as *mut u8, 0, FRAME_SIZE as usize) };
        Some(frame)
    }

    /// [`alloc_zeroed`] for a program: its pages, its page tables, its surfaces.
    /// `None` while there is only what the kernel keeps for itself.
    pub fn alloc_zeroed_for_program() -> Option<Frame> {
        if available_for_programs() == 0 {
            return None;
        }
        alloc_zeroed()
    }

    /// Read a 64-bit page-table entry through the identity map.
    fn read_entry(table: Frame, index: usize) -> u64 {
        let ptr = (table.start_phys() as usize + index * 8) as *const u64;
        // SAFETY: `table` is an allocated, identity-mapped frame and every
        // caller supplies `index < 512` (masked or bounded), so this 8-byte
        // read stays inside it. Writers exclusively own unpublished tables;
        // live-table readers run on the single core with IF=0, preventing a
        // context switch, teardown, or concurrent mutation during the walk.
        unsafe { core::ptr::read_volatile(ptr) }
    }

    /// Write a 64-bit page-table entry through the identity map.
    fn write_entry(table: Frame, index: usize, value: u64) {
        let ptr = (table.start_phys() as usize + index * 8) as *mut u64;
        // SAFETY: same ownership/bounds contract as `read_entry`; the frame is
        // exclusively ours and the entry is 8-byte aligned inside it.
        unsafe { core::ptr::write_volatile(ptr, value) };
    }

    /// CR3's physical base — the live PML4. Reading CR3 avoids depending on
    /// an assembler symbol (`pml4`) that another milestone owns.
    fn current_pml4() -> Option<Frame> {
        let cr3: u64;
        // SAFETY: `mov %cr3, reg` is a privileged read, and we are in ring 0
        // since `entry.S` switched to long mode. No side effects, no stack use.
        unsafe {
            core::arch::asm!("mov {value}, cr3", value = out(reg) cr3, options(nomem, nostack))
        };
        Frame::from_phys(cr3 & PHYS_MASK)
    }

    impl UserPageTable {
        /// An inert table set: it owns no frame, so
        /// [`free_user_page_table`] over it frees nothing and no walk can
        /// succeed. [`init_user_page_table`] brings one to life in place.
        pub const EMPTY: Self = Self {
            root: Frame::null(),
            owned: FrameList::EMPTY,
            n_tables: 0,
            n_pages: 0,
        };

        fn push_table(&mut self, frame: Frame) -> Result<(), UserMapError> {
            if self.n_tables >= MAX_USER_TABLES {
                return Err(UserMapError::TableLimit);
            }
            self.own(frame)?;
            self.n_tables += 1;
            Ok(())
        }

        fn record_page(&mut self, frame: Frame) -> Result<(), UserMapError> {
            if self.n_pages >= process_page_limit() {
                return Err(UserMapError::PageLimit);
            }
            self.own(frame)?;
            self.n_pages += 1;
            Ok(())
        }

        /// On an error the frame is still the caller's.
        fn own(&mut self, frame: Frame) -> Result<(), UserMapError> {
            if self.owned.push(&mut Blocks, frame.start_phys()) {
                Ok(())
            } else {
                Err(UserMapError::NoFrames)
            }
        }
    }

    /// Create a new process PML4 **in `out`**: copy the kernel identity map
    /// from CR3 into entry 0 with U/S cleared, then let [`map_user_page`]
    /// build the private PML4[1] hierarchy on demand. Returns false when a
    /// frame is unavailable; `out`, which must own nothing, then still owns
    /// nothing. It is built in place, in the loader's static scratch, and not
    /// on the per-PID kernel stack.
    pub fn init_user_page_table(out: &mut UserPageTable) -> bool {
        let Some(root) = alloc_zeroed_for_program() else {
            return false;
        };
        let Some(kernel_pml4) = current_pml4() else {
            free(root);
            return false;
        };
        let kernel_entry = read_entry(kernel_pml4, 0);
        if kernel_entry & PT_PRESENT == 0 {
            free(root);
            return false;
        }
        // Lower levels of the boot map are already supervisor-only (2 MiB PDE
        // value 0x83); clearing U/S here makes the entire identity map
        // inaccessible from ring 3 at the top level as well.
        write_entry(root, 0, kernel_entry & !PT_USER);
        if out.push_table(root).is_err() {
            free(root);
            return false;
        }
        out.root = root;
        true
    }

    /// Walk `parent` and return (creating if absent) the child table for one
    /// virtual-address level. New tables are user-accessible at every level.
    fn child_table(
        space: &mut UserPageTable,
        parent: Frame,
        index: usize,
    ) -> Result<Frame, UserMapError> {
        let entry = read_entry(parent, index);
        if entry & PT_PRESENT != 0 {
            return Frame::from_phys(entry & PHYS_MASK).ok_or(UserMapError::UntrackedFrame);
        }
        let frame = alloc_zeroed_for_program().ok_or(UserMapError::NoFrames)?;
        if let Err(error) = space.push_table(frame) {
            // `push_table` refused it, so this fresh table is in no
            // inventory and `parent`'s entry is still absent (that write is
            // below): free it here or the frame leaks. It is freed exactly
            // once — on success it lives only in `owned` and the caller's
            // teardown returns it.
            free(frame);
            return Err(error);
        }
        write_entry(
            parent,
            index,
            frame.start_phys() | PT_PRESENT | PT_RW | PT_USER,
        );
        Ok(frame)
    }

    /// Map one 4 KiB `frame` at `virt` as a user page. `writable` controls R/W;
    /// U/S is set at PML4, PDPT, PD and PT (x86-64 requires it at *every*
    /// level). Kernel identity mappings are in PML4[0] and stay supervisor-only.
    pub fn map_user_page(
        space: &mut UserPageTable,
        virt: u64,
        frame: Frame,
        writable: bool,
    ) -> Result<(), UserMapError> {
        if !(USER_BASE..USER_END).contains(&virt) || !virt.is_multiple_of(FRAME_SIZE) {
            return Err(UserMapError::NotUserAddress);
        }
        let pdpt = child_table(space, space.root, ((virt >> 39) & 0x1ff) as usize)?;
        let pd = child_table(space, pdpt, ((virt >> 30) & 0x1ff) as usize)?;
        let pt = child_table(space, pd, ((virt >> 21) & 0x1ff) as usize)?;
        let leaf = (virt >> 12) & 0x1ff;
        if read_entry(pt, leaf as usize) & PT_PRESENT != 0 {
            return Err(UserMapError::AlreadyMapped);
        }
        // First of all: a page that is refused stays the caller's, so no entry
        // may name it.
        space.record_page(frame)?;
        write_entry(
            pt,
            leaf as usize,
            frame.start_phys() | PT_PRESENT | PT_USER | (if writable { PT_RW } else { 0 }),
        );
        Ok(())
    }

    /// Walk one 4 KiB user mapping from `root` through the identity map.
    /// Returns the backing frame, the leaf flags, and the flags effective
    /// across all four levels. Large pages are deliberately outside the user
    /// loader's mapping model and fail closed.
    fn walk_user_page(root: Frame, virt: u64) -> Option<(Frame, u64, u64)> {
        if !(USER_BASE..USER_END).contains(&virt) || !virt.is_multiple_of(FRAME_SIZE) {
            return None;
        }
        let mut table = root;
        let mut effective = 0xfff;
        for shift in [39, 30, 21] {
            let index = ((virt >> shift) & 0x1ff) as usize;
            let entry = read_entry(table, index);
            if entry & (PT_PRESENT | PT_USER) != (PT_PRESENT | PT_USER) || entry & PT_HUGE != 0 {
                return None;
            }
            effective &= entry;
            table = Frame::from_phys(entry & PHYS_MASK)?;
        }
        let entry = read_entry(table, ((virt >> 12) & 0x1ff) as usize);
        if entry & (PT_PRESENT | PT_USER) != (PT_PRESENT | PT_USER) {
            return None;
        }
        effective &= entry;
        Some((
            Frame::from_phys(entry & PHYS_MASK)?,
            entry & 0xfff,
            effective & 0xfff,
        ))
    }

    /// Walk the hierarchy for `virt` without switching CR3. Returns the backing
    /// frame and the leaf flags; `None` when any level is absent or non-user.
    /// The boot proof uses this to assert that every segment/stack page really
    /// is present and U/S=1 before printing `ELF_OK`.
    pub fn user_page_frame(space: &UserPageTable, virt: u64) -> Option<(Frame, u64)> {
        walk_user_page(space.root, virt).map(|(frame, leaf, _)| (frame, leaf))
    }

    /// Inspect one page in the **currently loaded** address space. The
    /// returned low flags are the intersection of all levels: in particular,
    /// [`USER_PAGE_RW`] is clear if any level is read-only.
    ///
    /// No page-table pointer is retained. The caller runs at CPL0 on the
    /// single core with IF=0 (the syscall gate), so CR3 and the live tables
    /// cannot change during the walk. Every table frame is allocator-owned,
    /// below 4 GiB, and reachable through the current map's supervisor
    /// identity half.
    pub fn current_user_page_flags(virt: u64) -> Option<u64> {
        let root = current_pml4()?;
        walk_user_page(root, virt).map(|(_, _, effective)| effective)
    }

    /// Derive the loader's PT_LOAD mapping envelope from a not-yet-running
    /// process's tables, excluding its stack. Sparse segments retain one
    /// coarse envelope for the legacy two-VMA ABI; per-page validation still
    /// rejects every hole inside it.
    ///
    /// The scheduler calls this with IF=0 before publishing the PCB. The new
    /// tables therefore cannot be mutated or freed during the walk, and no
    /// reference to them escapes this function.
    pub fn user_load_bounds(root_phys: u64, user_stack_top: u64) -> Option<(u64, u64)> {
        let stack_base = user_stack_top.checked_sub(USER_STACK_SIZE)?;
        if stack_base < USER_BASE || user_stack_top > USER_END {
            return None;
        }
        let root = Frame::from_phys(root_phys & PHYS_MASK)?;
        let pml4_entry = read_entry(root, ((USER_BASE >> 39) & 0x1ff) as usize);
        if pml4_entry & (PT_PRESENT | PT_USER) != (PT_PRESENT | PT_USER)
            || pml4_entry & PT_HUGE != 0
        {
            return None;
        }
        let pdpt = Frame::from_phys(pml4_entry & PHYS_MASK)?;
        let pdpt_entry = read_entry(pdpt, ((USER_BASE >> 30) & 0x1ff) as usize);
        if pdpt_entry & (PT_PRESENT | PT_USER) != (PT_PRESENT | PT_USER)
            || pdpt_entry & PT_HUGE != 0
        {
            return None;
        }
        let pd = Frame::from_phys(pdpt_entry & PHYS_MASK)?;

        let mut base = u64::MAX;
        let mut end = 0;
        for pd_index in 0..512 {
            let pd_entry = read_entry(pd, pd_index);
            if pd_entry & PT_PRESENT == 0 {
                continue;
            }
            if pd_entry & PT_USER == 0 || pd_entry & PT_HUGE != 0 {
                return None;
            }
            let pt = Frame::from_phys(pd_entry & PHYS_MASK)?;
            for pt_index in 0..512 {
                let entry = read_entry(pt, pt_index);
                if entry & PT_PRESENT == 0 {
                    continue;
                }
                if entry & PT_USER == 0 {
                    return None;
                }
                Frame::from_phys(entry & PHYS_MASK)?;
                let virt = USER_BASE + ((pd_index * 512 + pt_index) as u64) * FRAME_SIZE;
                if virt >= stack_base {
                    continue;
                }
                base = base.min(virt);
                end = end.max(virt + FRAME_SIZE);
            }
        }
        (end > base).then_some((base, end))
    }

    /// Is this the page-table root loaded now?
    pub fn is_loaded(root_phys: u64) -> bool {
        current_pml4().is_some_and(|root| root.start_phys() == root_phys)
    }

    /// Give back the memory of a process that ended ([`mmpolicy::teardown`]):
    /// the program that ended at `image_end`, its stack and its page tables.
    /// `None`, with nothing freed, when `root_phys` is no table or is the one
    /// loaded now.
    ///
    /// `#[inline(always)]`: the stack budget gate measures `reap`, the only
    /// caller, together with this.
    #[inline(always)]
    pub fn free_user_space(root_phys: u64, image_end: u64) -> Option<mmpolicy::teardown::Released> {
        let root = Frame::from_phys(root_phys)?;
        if current_pml4()? == root {
            return None;
        }
        let loaded = mmpolicy::teardown::Loaded {
            user_base: USER_BASE,
            image_end,
            stack_base: USER_END - USER_STACK_SIZE,
        };
        Some(mmpolicy::teardown::release(
            root_phys,
            loaded,
            // Page-table entries only hold frames of this allocator. Another
            // address reads as an empty table.
            |table, index| Frame::from_phys(table).map_or(0, |table| read_entry(table, index)),
            |frame| {
                if let Some(frame) = Frame::from_phys(frame) {
                    free(frame);
                }
            },
        ))
    }

    /// Return every frame this table owns (including its root), once: it owns
    /// nothing afterwards. Never call on a table still loaded in CR3: switch
    /// back to the kernel PML4 first.
    pub fn free_user_page_table(space: &mut UserPageTable) {
        space.owned.free_all(&mut Blocks);
        *space = UserPageTable::EMPTY;
    }

    /// The process exists, and from now on its page tables say which frames it
    /// has ([`free_user_space`]): give back only what the list of them took.
    pub fn release_user_page_table(space: &mut UserPageTable) {
        space.owned.forget(&mut Blocks);
        *space = UserPageTable::EMPTY;
    }
}

// Consumers arrive with the integrator's `mod userland;`; keep the public
// names at `memory::*` so both the loader and m-privilege use one API.
#[allow(unused_imports)]
pub use user_space::*;
