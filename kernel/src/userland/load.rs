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
use crate::memory::{self, Frame, USER_END, USER_STACK_SIZE, UserMapError, UserPageTable};

/// Why loading failed. Fatal in the boot proof; returned to the future
/// `spawn` syscall once one exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadError {
    BadElf(ElfError),
    Map(UserMapError),
    NoFrames,
    Overflow,
    MissingMapping(u64),
    /// A `PT_LOAD` range would overlap the reserved user stack.
    StackOverlap,
    /// A previous load was never released or destroyed. Never overwritten:
    /// the scratch is single-slot and the second caller is refused.
    ScratchBusy,
}

/// A validated, mapped user process. Frames stay allocated until
/// [`LoadedProcess::destroy`] (or a future scheduler takes ownership).
#[derive(Debug)]
pub(crate) struct LoadedProcess {
    pub space: UserPageTable,
    /// `e_entry` inside the user region.
    pub entry: u64,
    /// Top of the 16 KiB user stack (initial RSP for ring 3).
    pub user_stack_top: u64,
}

impl LoadedProcess {
    /// Return every frame this process owns. Never call while its PML4 is
    /// loaded in CR3; switch back to the kernel map first.
    pub(crate) fn destroy(self) {
        memory::free_user_page_table(&self.space);
    }
}

/// Static scratch for one in-flight user-image load. `load`'s heavy state —
/// the parsed `ElfImage` (672 B), the whole `UserPageTable` (~1.6 KiB) and
/// the `LoadedProcess` the spawn syscall used to materialise in its own
/// frame — made the `NR_SPAWN` path the deepest per-PID kernel-stack user
/// (measured 9,096 B of the 16 KiB stack before this scratch existed). The
/// scratch keeps that state off the per-PID stack entirely, under the same
/// discipline as mm's `MM_SCRATCH`: one boot core, IF=0 (vector 0x80 is an
/// interrupt gate and the boot path never enables interrupts), no caller
/// yields or enables interrupts while the scratch is occupied, and at most
/// one load is in flight — `load` refuses a second one instead of
/// overwriting (`LoadError::ScratchBusy`).
struct LoadedScratch {
    /// `EMPTY` (inert, frees nothing) while the scratch is free;
    /// [`memory::init_user_page_table`] brings it to life in place.
    process: LoadedProcess,
    occupied: bool,
}

struct LoadedScratchCell(UnsafeCell<LoadedScratch>);

// SAFETY: every access is inside `load`/`with_loaded` on the single boot core
// with IF=0. The boot proof and the spawn syscall are the only users; neither
// enables interrupts, yields or starts a second load while the scratch is
// occupied, and no reference escapes the owning scope.
unsafe impl Sync for LoadedScratchCell {}

static LOADED: LoadedScratchCell = LoadedScratchCell(UnsafeCell::new(LoadedScratch {
    process: LoadedProcess {
        space: memory::UserPageTable::EMPTY,
        entry: 0,
        user_stack_top: 0,
    },
    occupied: false,
}));

impl LoadedScratch {
    fn process_mut(&mut self) -> &mut LoadedProcess {
        &mut self.process
    }
}

/// Parse + map the captured ELF into the shared load scratch. The caller then
/// reads the loaded process through [`with_loaded`] and finishes it with
/// [`release_loaded`] (success — the child's frames stay allocated by design,
/// exactly like the old by-value handle) or [`destroy_loaded`] (failure —
/// every page-table and data frame is returned). Fail-closed: an occupied
/// scratch is `ScratchBusy`, never a silent overwrite, and a failed load
/// leaves the scratch empty.
pub(crate) fn load(raw: &[u8]) -> Result<(), LoadError> {
    // SAFETY: single boot core with IF=0 (the int-0x80 gate or the boot path);
    // the borrow stays inside this function and no second load can run.
    let scratch = unsafe { &mut *LOADED.0.get() };
    if scratch.occupied {
        return Err(LoadError::ScratchBusy);
    }
    let image = elf::parse(raw).map_err(LoadError::BadElf)?;
    let space = &mut scratch.process.space;
    if !memory::init_user_page_table(space) {
        return Err(LoadError::NoFrames);
    }
    for seg in image.segments() {
        if let Err(e) = map_segment(space, &image, seg) {
            memory::free_user_page_table(space);
            return Err(e);
        }
    }
    let user_stack_top = match map_user_stack(space) {
        Ok(v) => v,
        Err(e) => {
            memory::free_user_page_table(space);
            return Err(e);
        }
    };
    scratch.process.entry = image.entry;
    scratch.process.user_stack_top = user_stack_top;
    scratch.occupied = true;
    Ok(())
}

/// Run `f` with the loaded process while the scratch is occupied. `None`
/// before a successful `load` or after it was released or destroyed.
pub(crate) fn with_loaded<R>(f: impl FnOnce(&mut LoadedProcess) -> R) -> Option<R> {
    // SAFETY: single boot core with IF=0; the process reference stays inside
    // the closure's scope and the caller holds the occupied invariant.
    if !unsafe { &mut *LOADED.0.get() }.occupied {
        return None;
    }
    let result = f(unsafe { &mut *LOADED.0.get() }.process_mut());
    Some(result)
}

/// Give the loaded process up without freeing anything (the success path: the
/// child's frames stay allocated and the PCB owns its CR3, mirroring the old
/// by-value handle silently going out of scope).
pub(crate) fn release_loaded() {
    // SAFETY: single boot core with IF=0; the borrow stays inside this
    // function and the scratch has no other user.
    let scratch = unsafe { &mut *LOADED.0.get() };
    scratch.process = LoadedProcess {
        space: memory::UserPageTable::EMPTY,
        entry: 0,
        user_stack_top: 0,
    };
    scratch.occupied = false;
}

/// Tear the loaded process down and free every frame it owns (the failure
/// path that used to destroy the by-value handle).
pub(crate) fn destroy_loaded() {
    // SAFETY: single boot core with IF=0; the borrow stays inside this
    // function and the scratch has no other user.
    let scratch = unsafe { &mut *LOADED.0.get() };
    if scratch.occupied {
        memory::free_user_page_table(&scratch.process.space);
        scratch.process = LoadedProcess {
            space: memory::UserPageTable::EMPTY,
            entry: 0,
            user_stack_top: 0,
        };
        scratch.occupied = false;
    }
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

/// Map one segment's pages. `memsz > filesz` pages stay zeroed (`.bss`).
fn map_segment(
    space: &mut UserPageTable,
    image: &ElfImage<'_>,
    seg: &Segment,
) -> Result<(), LoadError> {
    let seg_end = seg
        .vaddr
        .checked_add(seg.memsz)
        .ok_or(LoadError::Overflow)?;
    if seg_end > USER_END.saturating_sub(USER_STACK_SIZE) {
        return Err(LoadError::StackOverlap);
    }
    let first = seg.vaddr - (seg.vaddr % memory::FRAME_SIZE);
    let last = seg_end.div_ceil(memory::FRAME_SIZE) * memory::FRAME_SIZE;
    let writable = seg.flags & PF_W != 0;
    let mut page = first;
    while page < last {
        let frame = memory::alloc_zeroed().ok_or(LoadError::NoFrames)?;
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

/// Map the user stack (top-down, `USER_STACK_SIZE` bytes of zeroed RW pages).
/// Kernel stacks are not physical-frame allocations owned by the loader: the
/// scheduler reserves one static 16 KiB stack per PID and publishes its top
/// when the PCB is spawned.
fn map_user_stack(space: &mut UserPageTable) -> Result<u64, LoadError> {
    let top = USER_END;
    let bottom = top
        .checked_sub(USER_STACK_SIZE)
        .ok_or(LoadError::Overflow)?;
    let mut page = bottom;
    while page < top {
        let frame = memory::alloc_zeroed().ok_or(LoadError::NoFrames)?;
        if let Err(e) = memory::map_user_page(space, page, frame, true) {
            memory::free(frame);
            return Err(LoadError::Map(e));
        }
        if memory::user_page_frame(space, page)
            .ok_or(LoadError::MissingMapping(page))?
            .0
            != frame
        {
            return Err(LoadError::MissingMapping(page));
        }
        page = page
            .checked_add(memory::FRAME_SIZE)
            .ok_or(LoadError::Overflow)?;
    }
    Ok(top)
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
    let Some(raw) = module::hello_bytes() else {
        crate::logdisk::log(0xE1, b"no user module");
        return;
    };
    let compositor_install = install_user_compositor();
    match load(raw) {
        Ok(()) => {
            // The scratch is single-slot and the boot proof runs before any
            // spawn syscall exists, so the with_loaded arm below cannot see
            // an empty slot; the `None` fallback still fails closed.
            let Some(spawned) = with_loaded(|process| {
                serial_println!(
                    "elf: entry={:#x} user_stack={:#x} bytes={}",
                    process.entry,
                    process.user_stack_top,
                    raw.len()
                );
                serial_println!("ELF_OK"); // machine-checked by `cargo xtask smoke`
                report_user_compositor(compositor_install);
                crate::rtc::trace(0xA3); // ELF parsed+mapped
                crate::logdisk::log(0xA3, b"ELF mapped");
                let cr3 = process.space.root.start_phys();
                let entry = process.entry;
                let ustack = process.user_stack_top;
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
    // An unattended hardware demo must return to the firmware/GRUB
    // one-shot (Debian), never park forever with a blank screen — that
    // stranded the MacBook twice and required a physical power cycle.
    // Wait a few seconds so the final banner stays readable, then reset.
    serial_println!("user: demo finished — rebooting to the previous system");
    crate::power::wait_ms(5_000);
    crate::power::reboot()
}
