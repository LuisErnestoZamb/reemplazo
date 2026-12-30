//! Kernel side of the userland loader: take the captured `hello` module,
//! run [`super::elf::parse`], build a private address space and prove every
//! mapping. Prints `ELF_OK` only after the whole proof succeeds.
//!
//! Hito 1 is *cooperative*: the returned [`LoadedProcess`] carries the entry
//! and both stacks for the privilege/scheduler milestones to switch to ring 3
//! with `Yield`/`Exit`. This file never loads CR3, touches the GDT or arms a
//! tick — those are owned by `m-privilege` / `m-scheduler`.

use core::cell::UnsafeCell;

use super::elf::{self, ElfError, ElfImage, PF_W, Segment};
use super::module;
use crate::gfx::compositor::CompositorError;
use crate::memory::{self, Frame, USER_BASE, USER_END, UserMapError, UserPageTable};
use mmpolicy::stack::Stack;

/// Why loading failed. Fatal in the boot proof; returned to the future
/// `spawn` syscall once one exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadError {
    BadElf(ElfError),
    Map(UserMapError),
    NoFrames,
    Overflow,
    MissingMapping(u64),
    /// A `PT_LOAD` range would overlap the reserved user stack or the guard page
    /// below it, or there is no place for that stack.
    StackOverlap,
    /// The scratch is not `Free`: a load is still in flight (`Loading`) or a
    /// previous load was never released or destroyed (`Loaded`). Never
    /// overwritten: the scratch is single-slot and the second caller is
    /// refused before it can touch the in-flight inventory.
    ScratchBusy,
}

/// A validated, mapped user process. Frames stay allocated until
/// [`LoadedProcess::destroy`] (or a future scheduler takes ownership).
#[derive(Debug)]
pub(crate) struct LoadedProcess {
    pub space: UserPageTable,
    /// `e_entry` inside the user region.
    pub entry: u64,
    /// Its stack, mapped whole.
    pub stack: Stack,
}

impl LoadedProcess {
    /// The inert handle: `EMPTY` records no frames, so freeing it is a no-op
    /// and both addresses read as zero.
    const fn empty() -> Self {
        Self {
            space: memory::UserPageTable::EMPTY,
            entry: 0,
            stack: Stack::NONE,
        }
    }

    /// Return every frame this process owns. Never call while its PML4 is
    /// loaded in CR3; switch back to the kernel map first.
    pub(crate) fn destroy(mut self) {
        memory::free_user_page_table(&mut self.space);
    }
}

/// The scratch lifecycle — one field, one legal state at a time. The enum is
/// the encoding; the host-side structural pin (`mmpolicy/tests/std_caps.rs`)
/// asserts the `state: LoadState` shape and rejects a revert to loose `bool`s,
/// which can represent an illegal combination.
///
/// | state      | meaning                                               |
/// |------------|-------------------------------------------------------|
/// | `Free`     | nothing loaded; `load` may start                       |
/// | `Loading`  | one `load` in flight; every entry point refuses        |
/// | `Loaded`   | handle owned; `with_loaded` may run                    |
/// | `Poisoned` | no transition constructs it; every entry point refuses |
///
/// `Poisoned` is unreachable by construction: the transitions are `Free →
/// Loading → Loaded` and `Loaded → Free`, and no step can observe an
/// intermediate state because every one of them runs inside one `IrqGuard`.
/// It stays a real variant so the table above and every refusal match are
/// exhaustive, and so a future failure mode gets its own state instead of
/// reusing a live one (the two-latch encoding this replaced could hold that
/// illegal pair; the enum cannot).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadState {
    Free,
    Loading,
    Loaded,
    Poisoned,
}

/// Static scratch for one in-flight user-image load. `load`'s heavy state —
/// the `UserPageTable` and the `LoadedProcess` the spawn
/// syscall used to materialise in its own frame — lives here so the
/// `NR_SPAWN` path is not the deepest per-PID kernel-stack user (measured
/// 9,096 B of the 16 KiB stack before this scratch existed).
///
/// What is **not** here (F3-2): the parsed `ElfImage` (672 B) is a local in
/// [`parse_and_map`], so the image still sits on the per-PID stack through
/// that frame — the 1,480 B loader frame measured when this scratch landed is
/// consistent with that, and this scratch never held the image. Only the page
/// table and the process handle are static. `mmpolicy/tests/std_caps.rs`
/// records the same correction (`50f26cb`), including that its transcribed
/// frame constants are a historical record and **not** a release-codegen
/// regression detector: only a release-derived gate detects frame drift.
///
/// Mutual exclusion is established by this code, not assumed: every access
/// goes through [`IrqGuard`] (RFLAGS.IF saved and masked for the access
/// window) and the `state` field below. The boot path runs with interrupts
/// already armed by `arm_interrupts`, so no comment here may claim IF=0 by
/// premise — the guard provides it.
struct LoadedScratch {
    /// `EMPTY` (inert, frees nothing) while the scratch is free;
    /// [`memory::init_user_page_table`] brings it to life in place.
    process: LoadedProcess,
    /// The lifecycle state. `Loading` is latched **before** the first fallible
    /// load-time step and cleared on commit or on the failure cleanup, so a
    /// nested `load` can never see a free slot while the outer one is
    /// half-built. `Loaded` marks a handle owned until [`release_loaded`] (the
    /// frames go to the PCB) or [`destroy_loaded`] (the frames are freed).
    state: LoadState,
}

struct LoadedScratchCell(UnsafeCell<LoadedScratch>);

// SAFETY: `LOADED` is reachable only through `IrqGuard::with_scratch`, whose
// mutable borrow is tied to a live `IrqGuard` (IF saved and masked, single
// boot core), so no two `&mut LoadedScratch` can overlap. No reference
// escapes the guard's scope, and the `state` field refuses a second load while
// one is in flight even if a callback re-enters after the guard is dropped.
unsafe impl Sync for LoadedScratchCell {}

static LOADED: LoadedScratchCell = LoadedScratchCell(UnsafeCell::new(LoadedScratch {
    process: LoadedProcess::empty(),
    state: LoadState::Free,
}));

const RFLAGS_IF: u64 = 1 << 9;

/// Save IF and mask interrupts, restoring the caller's IF on drop. Same
/// discipline as `mm::IrqGuard`: a guard entered with IF already clear
/// restores IF=0, so nesting (the scheduler's own guard, `boot_proof`) is
/// safe and can never accidentally re-enable interrupts.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn lock() -> Self {
        let flags: u64;
        // SAFETY: `pushfq`/`pop` reads RFLAGS without changing it and `cli`
        // masks maskable interrupts on this single core. No `nostack` —
        // `pushfq` touches the stack. No `preserves_flags`: `cli` changes IF.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }

    /// The only path to `LOADED`: the scratch borrow cannot outlive `self`,
    /// so a `&mut LoadedScratch` cannot escape the critical section.
    fn with_scratch<R>(&self, f: impl FnOnce(&mut LoadedScratch) -> R) -> R {
        // SAFETY: `self` proves IF=0 was entered on the single boot core and
        // it restores the caller's IF only after `f` returns; the borrow stays
        // inside the closure. No other code path names the cell.
        f(unsafe { &mut *LOADED.0.get() })
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set when the guard was created, so re-enabling
            // restores exactly the caller's interrupt state.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

/// Parse + map the captured ELF into the shared load scratch. The caller then
/// reads the loaded process through [`with_loaded`] and finishes it with
/// [`release_loaded`] (success — the child's frames stay allocated until it is reaped,
/// exactly like the old by-value handle) or [`destroy_loaded`] (failure —
/// every page-table and data frame is returned).
///
/// `stack_size` is that of its stack ([`memory::stack_size_now`]), which it gets
/// whole or not at all: with too little memory the answer is `NoFrames`.
///
/// Fail-closed: any scratch that is not `Free` is `ScratchBusy`, never a
/// silent overwrite, and a failed load frees exactly the frames it registered
/// and leaves the scratch `Free`.
#[inline(never)] // a row of the stack budget gate
pub(crate) fn load(raw: &[u8], stack_size: u64) -> Result<(), LoadError> {
    let guard = IrqGuard::lock();
    guard.with_scratch(|scratch| {
        // Nested-entry refusal: `Loading` is an unfinished load, `Loaded` an
        // unreleased handle, `Poisoned` a state no transition produces. Only
        // `Free` may start, and the refused call touches nothing.
        if scratch.state != LoadState::Free {
            return Err(LoadError::ScratchBusy);
        }
        // Latch BEFORE the first operation that can fail, so re-entry cannot
        // overwrite `process.space` under the load that is still running.
        scratch.state = LoadState::Loading;
        if let Err(error) = parse_and_map(scratch, raw, stack_size) {
            // Exact-once cleanup: `parse_and_map` registers every table and
            // page frame in `process.space` as it maps it, so one walk of that
            // inventory returns precisely the partial state and nothing else.
            memory::free_user_page_table(&mut scratch.process.space);
            scratch.process = LoadedProcess::empty();
            scratch.state = LoadState::Free;
            return Err(error);
        }
        scratch.state = LoadState::Loaded;
        Ok(())
    })
}

/// The fallible half of [`load`], separated so every error funnels through the
/// caller's single cleanup. Precondition: the scratch is latched `Loading`.
fn parse_and_map(
    scratch: &mut LoadedScratch,
    raw: &[u8],
    stack_size: u64,
) -> Result<(), LoadError> {
    let image = elf::parse(raw).map_err(LoadError::BadElf)?;
    let stack = Stack::below(USER_END, stack_size, USER_BASE).ok_or(LoadError::StackOverlap)?;
    let space = &mut scratch.process.space;
    if !memory::init_user_page_table(space) {
        return Err(LoadError::NoFrames);
    }
    for seg in image.segments() {
        map_segment(space, &image, seg, stack.guard())?;
    }
    map_user_stack(space, stack)?;
    scratch.process.entry = image.entry;
    scratch.process.stack = stack;
    Ok(())
}

/// Run `f` with the loaded process while the scratch is `Loaded`. `None` for
/// every other state: `Free` (nothing loaded), `Loading` (a load in flight)
/// and `Poisoned` (illegal latch pair) all refuse.
///
/// The guard stays alive for the whole closure, so no interrupt handler or
/// context switch can reach [`release_loaded`]/[`destroy_loaded`] (or a nested
/// [`load`]) while the `&mut LoadedProcess` is borrowed. Contract for `f`: it
/// runs with IF masked and must not block waiting for an interrupt-driven
/// event — no `hlt`, no sleep, no interrupt-completed I/O. Every current
/// caller does bounded work: UART polling, one PIO log sector, page-table
/// writes and scheduler bookkeeping.
pub(crate) fn with_loaded<R>(f: impl FnOnce(&mut LoadedProcess) -> R) -> Option<R> {
    let guard = IrqGuard::lock();
    guard.with_scratch(|scratch| {
        if scratch.state != LoadState::Loaded {
            return None;
        }
        Some(f(&mut scratch.process))
    })
}

/// Give the loaded process up without freeing any frame of it (the success
/// path: the child's frames stay allocated and the PCB owns its CR3). Only the
/// loader's list of those frames goes back. `Loaded → Free`; inert in
/// every other state, so a repeated release cannot clobber another load.
pub(crate) fn release_loaded() {
    let guard = IrqGuard::lock();
    guard.with_scratch(|scratch| {
        if scratch.state != LoadState::Loaded {
            return;
        }
        memory::release_user_page_table(&mut scratch.process.space);
        scratch.process = LoadedProcess::empty();
        scratch.state = LoadState::Free;
    });
}

/// Tear the loaded process down and free every frame it owns (the failure
/// path that used to destroy the by-value handle). `Loaded → Free`; inert when
/// the scratch is `Free` (a repeated destroy frees nothing twice) or
/// `Loading` (the in-flight loader owns its partial inventory).
pub(crate) fn destroy_loaded() {
    let guard = IrqGuard::lock();
    guard.with_scratch(|scratch| {
        if scratch.state != LoadState::Loaded {
            return;
        }
        memory::free_user_page_table(&mut scratch.process.space);
        scratch.process = LoadedProcess::empty();
        scratch.state = LoadState::Free;
    });
}

/// Copy the file-backed part of one segment into a freshly zeroed page.
/// The parser proved `offset + filesz <= module.len()`, so the source range
/// is inside the captured static; the destination is the exclusive frame.
fn copy_file_part(
    image: &ElfImage<'_>,
    seg: &Segment,
    page: u64,
    frame: Frame,
) -> Result<(), LoadError> {
    let seg_file_end = seg.vaddr.saturating_add(seg.filesz);
    let page_end = page.saturating_add(memory::FRAME_SIZE);
    let start = seg.vaddr.max(page);
    let end = seg_file_end.min(page_end);
    if start >= end {
        return Ok(());
    }
    let src_in_file = seg
        .offset
        .checked_add(start - seg.vaddr)
        .ok_or(LoadError::Overflow)?;
    let count = (end - start) as usize;
    // SAFETY: `start..end` is the intersection of the validated file range
    // with this page, so `src_in_file..src_in_file+count` lies inside
    // `image.bytes()`; the destination lies inside `frame` (4 KiB, owned,
    // identity-mapped), and the two regions cannot alias.
    unsafe {
        core::ptr::copy_nonoverlapping(
            image.bytes().as_ptr().add(src_in_file as usize),
            (frame.start_phys() + (start - page)) as *mut u8,
            count,
        )
    };
    Ok(())
}

/// Map one segment's pages, all below `limit`. `memsz > filesz` pages stay
/// zeroed (`.bss`).
fn map_segment(
    space: &mut UserPageTable,
    image: &ElfImage<'_>,
    seg: &Segment,
    limit: u64,
) -> Result<(), LoadError> {
    let seg_end = seg
        .vaddr
        .checked_add(seg.memsz)
        .ok_or(LoadError::Overflow)?;
    if seg_end > limit {
        return Err(LoadError::StackOverlap);
    }
    let first = seg.vaddr - (seg.vaddr % memory::FRAME_SIZE);
    let last = seg_end.div_ceil(memory::FRAME_SIZE) * memory::FRAME_SIZE;
    let writable = seg.flags & PF_W != 0;
    let mut page = first;
    while page < last {
        // The timer tick touches neither this scratch nor the frames.
        crate::power::window();
        let frame = memory::alloc_zeroed_for_program().ok_or(LoadError::NoFrames)?;
        if let Err(e) = copy_file_part(image, seg, page, frame) {
            memory::free(frame);
            return Err(e);
        }
        if let Err(e) = memory::map_user_page(space, page, frame, writable) {
            memory::free(frame);
            return Err(LoadError::Map(e));
        }
        // Read the entry back through the page tables (not through the
        // virtual address — CR3 is still the kernel's). Every level must
        // carry U/S, exactly as x86-64 requires for ring 3 access.
        let mapped = memory::user_page_frame(space, page).ok_or(LoadError::MissingMapping(page))?;
        if mapped.0 != frame || mapped.1 & 0b100 == 0 {
            return Err(LoadError::MissingMapping(page));
        }
        page = page
            .checked_add(memory::FRAME_SIZE)
            .ok_or(LoadError::Overflow)?;
    }
    Ok(())
}

/// Map all of the user stack, zeroed RW pages, and make sure that the page below
/// it is not mapped, so that a program that needs more faults there instead of
/// writing on something else.
/// Kernel stacks are not physical-frame allocations owned by the loader: the
/// scheduler reserves one static 16 KiB stack per PID and publishes its top
/// when the PCB is spawned.
fn map_user_stack(space: &mut UserPageTable, stack: Stack) -> Result<(), LoadError> {
    stack.map(|page| {
        // As in `map_segment`: a stack may have two thousand pages.
        crate::power::window();
        let frame = memory::alloc_zeroed_for_program().ok_or(LoadError::NoFrames)?;
        if let Err(e) = memory::map_user_page(space, page, frame, true) {
            memory::free(frame);
            return Err(LoadError::Map(e));
        }
        match memory::user_page_frame(space, page) {
            Some((mapped, _)) if mapped == frame => Ok(()),
            _ => Err(LoadError::MissingMapping(page)),
        }
    })?;
    if memory::user_page_frame(space, stack.guard()).is_some() {
        return Err(LoadError::StackOverlap);
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) enum UserCompositorInstall {
    Installed,
    AlreadyInstalled,
    Refused(CompositorError),
}

/// Install the optional window service before the ELF is loaded. An existing
/// compositor is reused and reported through a non-marker serial line: a second
/// install would refuse the one-shot back buffer even though the service is
/// already available.
pub(crate) fn install_user_compositor() -> UserCompositorInstall {
    if crate::gfx::with_compositor(|_| ()).is_some() {
        return UserCompositorInstall::AlreadyInstalled;
    }
    match crate::gfx::install_compositor() {
        Ok(()) => UserCompositorInstall::Installed,
        Err(CompositorError::BackBufferUnavailable) => {
            // The check above proved no compositor exists, and this synchronous
            // boot path cannot install one between the check and this refusal.
            // A taken back buffer without an owner is therefore an invariant
            // violation, not an optional service being absent.
            serial_println!(
                "FATAL: gfx: ring-3 compositor inconsistent: BackBufferUnavailable without an installed compositor"
            );
            crate::halt();
        }
        Err(error) => UserCompositorInstall::Refused(error),
    }
}

/// Report after the ELF proof so the successful-install diagnostic is ordered
/// between `ELF_OK` and `USER_RUN_OK`. Ordinary refusals stay non-fatal: the
/// existing window syscalls answer `ENOSYS` while no compositor is installed.
pub(crate) fn report_user_compositor(install: UserCompositorInstall) {
    match install {
        UserCompositorInstall::Installed => {
            serial_println!("gfx: ring-3 compositor installed");
        }
        UserCompositorInstall::AlreadyInstalled => {
            serial_println!("gfx: ring-3 compositor already installed");
        }
        UserCompositorInstall::Refused(error) => {
            serial_println!("gfx: ring-3 compositor unavailable: {:?}", error);
        }
    }
}

/// Boot proof: silent without a `hello` module (diskless/installed boots
/// keep their marker chains), prints `ELF_OK` only when the image parsed and
/// every user page/stack mapping was verified. The PCB's static kernel stack
/// is reserved by the scheduler rather than allocated from physical frames.
/// `FATAL: elf:` + halt for a present but malformed module.
pub(crate) fn boot_proof(mirror: bool) {
    // M1: the user process is about to be watched on the panel. Desktop mode
    // passes `false` (packet 52 B2): the compositor owns the whole panel from
    // ring-3 entry — `console_band_rows()` is `None`, no mirrored console band
    // is painted over its frame, and the cursor clamp is not band-limited.
    // The RAM text console and every readback of it stay live either way.
    if mirror {
        crate::fb::enable_mirror();
    }
    // UAL-9 multi-ELF init: boot the `init` module when present, else the
    // legacy `hello` module. This keeps every existing single-ELF lane
    // byte-identical (they stage only `hello`) while allowing an init ELF to
    // own first boot when staged alongside other captured ELF modules.
    let Some(raw) = module::init_bytes().or(module::hello_bytes()) else {
        crate::logdisk::log(0xE1, b"no user module");
        return;
    };
    let compositor_install = install_user_compositor();
    match load(raw, memory::stack_size_now()) {
        Ok(()) => {
            // `load` latched the `Loaded` state, so this call is refused only
            // if the transition itself broke; the arm fails closed instead of
            // entering ring 3 without a process.
            let Some(spawned) = with_loaded(|process| {
                serial_println!(
                    "elf: entry={:#x} user_stack={:#x} bytes={}",
                    process.entry,
                    process.stack.top,
                    raw.len()
                );
                serial_println!("ELF_OK"); // machine-checked by `cargo xtask smoke`
                report_user_compositor(compositor_install);
                crate::rtc::trace(0xA3); // ELF parsed+mapped
                crate::logdisk::log(0xA3, b"ELF mapped");
                let cr3 = process.space.root.start_phys();
                let entry = process.entry;
                let ustack = process.stack;
                crate::userland::sched::spawn_with_stack(entry, cr3, ustack)
                    .map(|pid| (pid, cr3, entry))
            }) else {
                serial_println!("FATAL: elf: load scratch empty at boot proof");
                crate::halt();
            };
            let Some((pid, cr3, entry)) = spawned else {
                serial_println!("FATAL: elf: no PCB for the hello process");
                crate::halt();
            };
            // The PCB owns the child's frames now (cr3 is live); the scratch
            // handle is dead weight, so release it without freeing anything.
            release_loaded();
            crate::userland::sched::set_level(pid, mmpolicy::priority::Level::Front);
            super::driver_work::spawn();
            #[cfg(feature = "lane-account")]
            crate::driver_host::proof::spawn();
            let kstack = match crate::userland::sched::stack_top_for_pid(pid) {
                Some(top) => top,
                None => {
                    serial_println!("FATAL: elf: no kernel stack for pid {pid}");
                    crate::halt();
                }
            };
            // SAFETY: the frame and RSP0 name the same scheduler-owned stack;
            // cr3 comes from the page table we just built. Interrupts are
            // masked on the boot path.
            serial_println!("USER_RUN_OK pid={pid} entry={entry:#x}");
            crate::logdisk::log(0xA6, b"PCB spawned");
            // Transfer console ownership from PID0 (kernel) to the spawned UI process.
            // The kernel shell owns the console by default but never exits; without
            // this transfer, the user process's first console_dims() would fail with
            // EPERM. The transfer is fail-closed: we only transfer if OWNER is NO_OWNER
            // or PID0, never from another live process.
            let current_owner = crate::userland::console::owner();
            match current_owner {
                Some(0) | None => {
                    crate::userland::console::set_owner(pid);
                }
                Some(_) => {
                    // Another process owns the console - this would be a logic error
                    // in the boot sequence, but we fail closed rather than steal.
                    serial_println!("FATAL: console already owned by another process");
                    crate::halt();
                }
            }
            let frame = match crate::userland::sched::first_frame(pid) {
                Some(f) => f,
                None => {
                    serial_println!("FATAL: elf: no frame for pid {pid}");
                    crate::halt();
                }
            };
            // Compute the instruction immediately after the call below:
            // `lea rax,[rip+0]` returns its own next address; the call
            // is the very next instruction, so add the length of the
            // indirect call encoding (call rax = 2 bytes here padded).
            // We instead take the address of this module's resume stub,
            // which re-enters the shell loop via the saved context.
            let resume = resume_address();
            unsafe { crate::userland::sched::enter_user(frame, cr3, kstack, resume) };
        }
        Err(e) => {
            report_user_compositor(compositor_install);
            serial_println!("FATAL: elf: {:?}", e);
            crate::logdisk::log(0xE2, b"ELF load failed");
            crate::halt();
        }
    }
}

/// Address used as PID0's resume RIP. The idle frame returns here and
/// the stub halts with a clear marker — hito 1's full shell handoff is
/// milestone 2 work; the standard smoke keeps ELF_OK + KEYBOARD_OK by
/// using `boot_proof()` (parse + map only).
pub(crate) fn resume_address() -> u64 {
    idle_resume as *const () as u64
}

extern "C" fn idle_resume() -> ! {
    serial_println!("USER_RETURN_OK — user process exited");
    crate::logdisk::log(0xA7, b"user exited");
    crate::pstate::log_state();
    // An unattended hardware demo must return to the firmware/GRUB
    // one-shot (Debian), never park forever with a blank screen — that
    // stranded the MacBook twice and required a physical power cycle.
    // Wait a few seconds so the final banner stays readable, then reset.
    serial_println!("user: demo finished — rebooting to the previous system");
    // Interrupts on only now: the wait counts PIT ticks, which stand still at
    // IF=0, and the tick's service pump must not run inside the log's disk
    // write above.
    // SAFETY: ring 0 on PID0's stack with no scheduler borrow live; the IDT
    // and PIC have been set up since before ring 3 was entered.
    unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
    crate::power::wait_ms(5_000);
    crate::power::reboot()
}
