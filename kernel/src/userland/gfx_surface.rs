//! Shared pixel surfaces owned by the kernel and mapped write-through to CPL3.
//!
//! The registry, not the process, owns every backing frame. Ring 3 receives a
//! generation-checked opaque handle and a user-RW view in a dedicated no-reuse
//! VA band; it writes pixels with ordinary stores. Sampling never trusts that
//! virtual address: bytes are read from the frames through the supervisor's
//! 4 GiB identity map, so the same mechanism works under an arbitrary CR3.
//!
//! The anonymous ALLOC_P0 budget is unchanged. A process owns at most two
//! surfaces and 1128 surface pages (a full screen and a menu); globally there
//! are ten surfaces and 7896 frames, at most 30.8 MiB, allocated only while a
//! surface lives. Surface VMAs share the existing
//! 16-slot list but charge mmpolicy's separate surface-page counter.

use core::cell::UnsafeCell;

use mmpolicy::{
    MAX_LIVE_SURFACES, MAX_SURFACE_PAGES_PER_MAPPING, MAX_SURFACE_PAGES_PER_PROCESS, PAGE_SIZE,
    surface_handle_decode, surface_handle_encode, surface_handle_generation_is_usable,
};

use crate::gfx::Surface as GfxSurface;
use crate::memory::{self, Frame};

use super::process::MAX_PROCS;
use super::sched;
use super::syscall::mm;
use super::syscall::{EINVAL, ENOENT, ENOMEM, EPERM};
use super::userptr;

// --- Stable syscall numbers (mirrored in `userlib`) -----------------------
/// `gfx_surface_create(width: u64, height: u64) -> handle` (33).
pub const NR_GFX_SURFACE_CREATE: u64 = 33;
/// `gfx_surface_map(handle: i64) -> user_va` (34).
pub const NR_GFX_SURFACE_MAP: u64 = 34;
/// `gfx_surface_read(handle: i64, offset: u64, buf: *mut u8, len: u64)` (35).
pub const NR_GFX_SURFACE_READ: u64 = 35;
/// `gfx_surface_unmap(handle: i64) -> 0` (36): release a live owned surface
/// whether or not it was mapped; a stale handle remains `EINVAL`.
pub const NR_GFX_SURFACE_UNMAP: u64 = 36;
/// `gfx_framebuffer_size() -> (width << 32) | height` (79).
/// Returns ENOENT if no real framebuffer is active.
pub const NR_GFX_FRAMEBUFFER_SIZE: u64 = 79;

const MAX_WIDTH: u64 = 1280;
const MAX_HEIGHT: u64 = 800;
const BYTES_PER_PIXEL: u64 = 4;
/// The shell's two and one for each program it can open, with some to spare.
/// An entry costs about 8 KB of static memory. The entries are shared: unlike
/// the pages below, a process is not sure to find one free.
const MAX_SURFACES: usize = 10;
/// Every process but the idle one at its own limit, so that no process can
/// take from another the pages it may have. This is about pages only.
const MAX_SURFACE_PAGES_GLOBAL: usize = (MAX_PROCS - 1) * MAX_SURFACE_PAGES_PER_PROCESS;

const _: () = assert!(MAX_WIDTH * MAX_HEIGHT * BYTES_PER_PIXEL == 1000 * PAGE_SIZE);
const _: () = assert!(MAX_SURFACE_PAGES_PER_MAPPING == 1000);
const _: () = assert!(MAX_SURFACE_PAGES_GLOBAL == 7896);

/// One registry slot. Zero physical addresses are unused slots; every live
/// prefix entry was returned by memory::alloc_zeroed and is below 4 GiB.
pub(in crate::userland) struct Surface {
    used: bool,
    owner: u32,
    generation: u32,
    pub(in crate::userland) width: u64,
    pub(in crate::userland) height: u64,
    pub(in crate::userland) pixel_len: u64,
    pub(in crate::userland) pages: usize,
    pub(in crate::userland) mapped: bool,
    mapped_base: u64,
    pub(in crate::userland) frames: [u64; MAX_SURFACE_PAGES_PER_MAPPING],
}

impl Surface {
    const fn empty() -> Self {
        Self {
            used: false,
            owner: u32::MAX,
            generation: 0,
            width: 0,
            height: 0,
            pixel_len: 0,
            pages: 0,
            mapped: false,
            mapped_base: 0,
            frames: [0; MAX_SURFACE_PAGES_PER_MAPPING],
        }
    }
}

struct RegistryState {
    entries: [Surface; MAX_SURFACES],
}

impl RegistryState {
    const fn new() -> Self {
        Self {
            entries: [const { Surface::empty() }; MAX_SURFACES],
        }
    }
}

struct Registry(UnsafeCell<RegistryState>);

// SAFETY: every access is scoped by IrqGuard on the single boot core. No
// reference escapes a syscall closure, and user code cannot run while IF=0.
unsafe impl Sync for Registry {}

static REGISTRY: Registry = Registry(UnsafeCell::new(RegistryState::new()));

/// Save IF and mask interrupts, restoring the previous state on drop.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop reads RFLAGS and cli masks interrupts at CPL0.
        // The stack access is intentional; cli changes IF. The drop restores
        // IF only when it was set on entry, including future kernel callers.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        }
        Self { flags }
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut RegistryState) -> R) -> R {
        // SAFETY: this guard masks interrupts before constructing the sole
        // mutable registry borrow on the single core. The closure cannot yield
        // to userland and the reference does not escape it.
        f(unsafe { &mut *REGISTRY.0.get() })
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        const RFLAGS_IF: u64 = 1 << 9;
        if self.flags & RFLAGS_IF != 0 {
            // SAFETY: IF was set on entry, so sti restores exactly that state.
            unsafe { core::arch::asm!("sti", options(nostack)) };
        }
    }
}

/// Validate tag/index/generation first, then distinguish a live foreign handle
/// (EPERM) from a malformed or stale one (EINVAL).
fn find(state: &RegistryState, handle: i64, pid: u32) -> Result<usize, i64> {
    let Some((index, generation)) = surface_handle_decode(handle) else {
        return Err(EINVAL);
    };
    let Some(entry) = state.entries.get(index) else {
        return Err(EINVAL);
    };
    if !entry.used || entry.generation != generation {
        return Err(EINVAL);
    }
    if entry.owner != pid {
        return Err(EPERM);
    }
    Ok(index)
}

/// Free one slot's frame prefix. Invalid physical records are left allocated
/// rather than guessed at; the public constructors can never create one.
fn release_frames(entry: &mut Surface) {
    let pages = entry.pages.min(MAX_SURFACE_PAGES_PER_MAPPING);
    for phys in entry.frames.iter().copied().take(pages) {
        if phys != 0
            && let Some(frame) = Frame::from_phys(phys)
        {
            memory::free(frame);
        }
    }
    entry.frames.fill(0);
    entry.pages = 0;
}

/// Retire a live handle and its frames exactly once. Marking the slot unused
/// and advancing the generation before releasing frames makes every old handle
/// fail closed even when a later create reuses this slot. Saturation never
/// wraps; crossing the positive-generation cap makes the slot unusable forever.
fn retire(entry: &mut Surface) {
    if !entry.used {
        return;
    }
    entry.used = false;
    entry.generation = entry.generation.saturating_add(1);
    entry.owner = u32::MAX;
    entry.width = 0;
    entry.height = 0;
    entry.pixel_len = 0;
    entry.mapped = false;
    entry.mapped_base = 0;
    release_frames(entry);
}

/// Reclaim surfaces whose owner died. Every termination path, including
/// finish_proofs, goes through sched's single publish_exited helper: it drains
/// mm mappings before publishing Exited, so surface PTEs are already clear when
/// this predicate becomes false. Synthetic scheduler-proof processes cannot
/// issue syscalls. Pids are never re-issued.
fn prune_dead(state: &mut RegistryState) {
    for entry in &mut state.entries {
        if entry.used && !sched::process_is_live(entry.owner) {
            retire(entry);
        }
    }
}

/// Give back the frames of the surfaces whose owner ended. The other calls do
/// it on their own; this is for the moment a process is reaped, so that closing
/// a program returns all of its memory at once.
pub(super) fn release_dead() {
    IrqGuard::new().with_state(prune_dead);
}

/// Resolve a live, owned surface and run `f` under the registry's IF=0 guard.
/// Window syscalls are prune points too: dead owners are reclaimed before the
/// caller's handle is decoded, without changing `find`/`retire` themselves.
pub(in crate::userland) fn with_surface<R>(
    handle: i64,
    pid: u32,
    f: impl FnOnce(&Surface) -> R,
) -> Result<R, i64> {
    let irq = IrqGuard::new();
    irq.with_state(|state| {
        prune_dead(state);
        if pid == 0 {
            return Err(EPERM);
        }
        let index = find(state, handle, pid)?;
        let entry = state.entries.get(index).ok_or(EINVAL)?;
        Ok(f(entry))
    })
}

fn live_pages(state: &RegistryState) -> usize {
    state
        .entries
        .iter()
        .filter(|entry| entry.used)
        .fold(0usize, |total, entry| total.saturating_add(entry.pages))
}

fn owner_surfaces(state: &RegistryState, pid: u32) -> usize {
    state
        .entries
        .iter()
        .filter(|entry| entry.used && entry.owner == pid)
        .count()
}

fn owner_pages(state: &RegistryState, pid: u32) -> usize {
    state
        .entries
        .iter()
        .filter(|entry| entry.used && entry.owner == pid)
        .fold(0usize, |total, entry| total.saturating_add(entry.pages))
}

fn sys_create(width: u64, height: u64) -> i64 {
    let irq = IrqGuard::new();
    irq.with_state(|state| {
        prune_dead(state);
        let pid = sched::current_pid();
        if pid == 0 {
            return EPERM;
        }
        if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT {
            return EINVAL;
        }
        let Some(pixel_len) = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(BYTES_PER_PIXEL))
        else {
            return EINVAL;
        };
        let Some(mapped_len) = pixel_len
            .checked_add(PAGE_SIZE - 1)
            .map(|len| len / PAGE_SIZE * PAGE_SIZE)
        else {
            return EINVAL;
        };
        let pages = (mapped_len / PAGE_SIZE) as usize;
        if pages == 0 || pages > MAX_SURFACE_PAGES_PER_MAPPING {
            return EINVAL;
        }
        if owner_surfaces(state, pid) >= MAX_LIVE_SURFACES
            || owner_pages(state, pid).saturating_add(pages) > MAX_SURFACE_PAGES_PER_PROCESS
            || live_pages(state).saturating_add(pages) > MAX_SURFACE_PAGES_GLOBAL
        {
            return ENOMEM;
        }
        let Some(index) = state
            .entries
            .iter()
            .position(|entry| !entry.used && surface_handle_generation_is_usable(entry.generation))
        else {
            // Full slots and permanently generation-exhausted slots are both
            // resource exhaustion; neither may produce a wrapped handle.
            return ENOMEM;
        };
        // The selection above proves this encoding usable. Compute it before
        // allocation as a second fail-closed check, with no published slot or
        // allocated frames to roll back if the registry invariant is broken.
        let Some(handle) = surface_handle_encode(index, state.entries[index].generation) else {
            return ENOMEM;
        };

        // Allocate directly into an unpublished slot. Failure frees exactly
        // this prefix and leaves the slot's generation and every other entry
        // unchanged, so no partially constructed handle can escape.
        let entry = &mut state.entries[index];
        for slot in entry.frames.iter_mut().take(pages) {
            match memory::alloc_zeroed() {
                Some(frame) => {
                    *slot = frame.start_phys();
                    entry.pages += 1;
                }
                None => {
                    release_frames(entry);
                    return ENOMEM;
                }
            }
        }
        entry.used = true;
        entry.owner = pid;
        entry.width = width;
        entry.height = height;
        entry.pixel_len = pixel_len;
        entry.mapped = false;
        entry.mapped_base = 0;
        handle
    })
}

fn sys_map(handle: i64) -> i64 {
    let irq = IrqGuard::new();
    irq.with_state(|state| {
        prune_dead(state);
        let pid = sched::current_pid();
        if pid == 0 {
            return EPERM;
        }
        let index = match find(state, handle, pid) {
            Ok(index) => index,
            Err(errno) => return errno,
        };
        let entry = &mut state.entries[index];
        if entry.mapped || entry.pages == 0 {
            return EINVAL;
        }
        match mm::map_surface(pid, &entry.frames[..entry.pages]) {
            Ok(base) => {
                entry.mapped = true;
                entry.mapped_base = base;
                base as i64
            }
            Err(errno) => errno,
        }
    })
}

/// Copy bytes from physical surface frames into an already validated destination.
///
/// # Safety
/// `dst` must be valid for `len` writes and remain live for this call. The
/// caller must hold the registry's IF=0 critical section, keeping every source
/// frame allocated. `offset + len` must be inside `entry.pixel_len`. The copy
/// is overlap-safe because a user destination may itself name this surface.
unsafe fn sample_to_raw(
    entry: &Surface,
    offset: u64,
    dst: *mut u8,
    len: usize,
) -> Result<usize, i64> {
    let mut copied = 0usize;
    while copied < len {
        let absolute = offset.checked_add(copied as u64).ok_or(EINVAL)?;
        let page_index = usize::try_from(absolute / PAGE_SIZE).map_err(|_| EINVAL)?;
        let page_offset = (absolute % PAGE_SIZE) as usize;
        let Some(phys) = entry.frames.get(page_index).copied() else {
            return Err(EINVAL);
        };
        if phys == 0 || Frame::from_phys(phys).is_none() {
            return Err(EINVAL);
        }
        let chunk = (len - copied).min(PAGE_SIZE as usize - page_offset);
        let source = phys.checked_add(page_offset as u64).ok_or(EINVAL)?;
        // SAFETY: the caller's contract validates dst for the whole write;
        // copied < len and chunk <= len-copied keep this chunk in that range.
        // source names a live, identity-mapped frame prefix established above,
        // and ptr::copy permits source/destination overlap.
        unsafe {
            core::ptr::copy(source as *const u8, dst.add(copied), chunk);
        }
        copied += chunk;
    }
    Ok(copied)
}

/// Resolve user pixels for the compositor and copy complete rows by physical
/// frame address. `false` means unavailable and makes the compositor suppress
/// the hardware flush; the surface's user VA is never read or retained.
pub(in crate::userland) fn blit_user_surface(
    handle: i64,
    owner: u32,
    dst: &mut GfxSurface<'_>,
    x: i32,
    y: i32,
    width: usize,
    height: usize,
) -> bool {
    with_surface(handle, owner, |entry| {
        if !entry.mapped || entry.pages == 0 || entry.pages > MAX_SURFACE_PAGES_PER_MAPPING {
            return false;
        }
        let (Ok(expected_width), Ok(expected_height)) =
            (u64::try_from(width), u64::try_from(height))
        else {
            return false;
        };
        if width == 0
            || height == 0
            || entry.width != expected_width
            || entry.height != expected_height
        {
            return false;
        }
        let Some(pixel_len) = entry
            .width
            .checked_mul(entry.height)
            .and_then(|pixels| pixels.checked_mul(BYTES_PER_PIXEL))
        else {
            return false;
        };
        if pixel_len == 0 || pixel_len != entry.pixel_len {
            return false;
        }
        let Some(required_pages) = pixel_len
            .checked_add(PAGE_SIZE - 1)
            .map(|len| len / PAGE_SIZE)
            .and_then(|pages| usize::try_from(pages).ok())
        else {
            return false;
        };
        if required_pages == 0 || entry.pages != required_pages {
            return false;
        }
        let Some(frames) = entry.frames.get(..entry.pages) else {
            return false;
        };
        if frames
            .iter()
            .any(|&phys| phys == 0 || Frame::from_phys(phys).is_none())
        {
            return false;
        }

        // Validate the complete destination before the first write. These are
        // checked rectangle bounds, not the surface's untrusted user mapping.
        let (Ok(dst_x), Ok(dst_y)) = (usize::try_from(x), usize::try_from(y)) else {
            return false;
        };
        let (Some(right), Some(bottom)) = (dst_x.checked_add(width), dst_y.checked_add(height))
        else {
            return false;
        };
        if right > dst.width() || bottom > dst.height() {
            return false;
        }
        let Some(row_bytes) = width.checked_mul(BYTES_PER_PIXEL as usize) else {
            return false;
        };
        for row_index in 0..height {
            // The timer tick never touches the surfaces or their owners.
            crate::power::window();
            let Some(destination_y) = dst_y.checked_add(row_index) else {
                return false;
            };
            let Some(destination) = dst
                .row_mut(destination_y)
                .and_then(|row| row.get_mut(dst_x..right))
            else {
                return false;
            };
            if destination.len() != width {
                return false;
            }
            let Some(offset) = u64::try_from(row_index)
                .ok()
                .and_then(|row| row.checked_mul(row_bytes as u64))
            else {
                return false;
            };
            // SAFETY: the checked destination row is exactly `row_bytes` long;
            // the registry IF=0 guard keeps every prevalidated source frame
            // live, and offset+row_bytes stays inside the exact pixel extent.
            // `sample_to_raw` splits at physical page boundaries and never
            // reads the user VA.
            match unsafe {
                sample_to_raw(
                    entry,
                    offset,
                    destination.as_mut_ptr().cast::<u8>(),
                    row_bytes,
                )
            } {
                Ok(copied) if copied == row_bytes => {}
                _ => return false,
            }
        }
        true
    })
    .unwrap_or(false)
}

fn sys_read(handle: i64, offset: u64, buf: u64, len: u64) -> i64 {
    let irq = IrqGuard::new();
    irq.with_state(|state| {
        prune_dead(state);
        let pid = sched::current_pid();
        if pid == 0 {
            return EPERM;
        }
        if len > userptr::MAX_IO_LEN as u64 {
            return EINVAL;
        }
        let len = len as usize;
        let index = match find(state, handle, pid) {
            Ok(index) => index,
            Err(errno) => return errno,
        };
        let entry = &state.entries[index];
        if offset
            .checked_add(len as u64)
            .is_none_or(|end| end > entry.pixel_len)
        {
            return EINVAL;
        }
        if let Err(errno) = userptr::validate_write(buf, len) {
            return errno;
        }
        // SAFETY: validate_write proved the complete user destination writable
        // under this same IF=0 dispatch. The registry guard keeps the source
        // frames live, and the checked offset+len is inside the pixel extent.
        match unsafe { sample_to_raw(entry, offset, buf as *mut u8, len) } {
            Ok(copied) => copied as i64,
            Err(errno) => errno,
        }
    })
}

/// Return the real framebuffer dimensions as (width << 32) | height.
/// Returns ENOENT if no real framebuffer is active.
fn sys_framebuffer_size() -> i64 {
    let irq = IrqGuard::new();
    irq.with_state(|_state| {
        if let Some(fb) = crate::fb::fb() {
            ((fb.width as u64) << 32 | fb.height as u64) as i64
        } else {
            ENOENT
        }
    })
}

/// Release a live owned surface whether or not it was mapped. The mapped path
/// clears its PTEs and VMA before retiring the handle and freeing the frames;
/// the never-mapped path has no PTEs to clear. Both paths retire exactly once,
/// so a stale handle still fails in `find` with `EINVAL`.
fn sys_unmap(handle: i64) -> i64 {
    let irq = IrqGuard::new();
    irq.with_state(|state| {
        prune_dead(state);
        let pid = sched::current_pid();
        if pid == 0 {
            return EPERM;
        }
        let index = match find(state, handle, pid) {
            Ok(index) => index,
            Err(errno) => return errno,
        };
        let entry = &mut state.entries[index];
        if !entry.mapped {
            // A surface that was created but never mapped holds a registry slot,
            // its frames and the page budgets, and no other operation can release
            // it. Retire it here so the owner has exactly one release path.
            retire(entry);
            return 0;
        }
        // mm clears and invalidates every captured PTE before this registry
        // free. On any refusal it changes nothing, so the handle remains live.
        match mm::unmap_surface(pid, entry.mapped_base, &entry.frames[..entry.pages]) {
            Ok(()) => {
                retire(entry);
                0
            }
            Err(errno) => errno,
        }
    })
}

/// Dispatch one shared-surface syscall. `None` means "not mine", preserving
/// the chain's final ENOSYS fallthrough for every unknown number.
/// Dispatch boundary: `#[inline(never)]` keeps this frame out of
/// `dispatch_inner`'s prologue, so the release-derived stack gate
/// (`xtask/src/stack_budget.rs`) measures one dispatcher per frame
/// instead of summing every inlined arm into one bloated function.
#[inline(never)]
pub fn dispatch_gfx_surface(nr: u64, args: [u64; 6]) -> Option<i64> {
    let ret = match nr {
        NR_GFX_SURFACE_CREATE => sys_create(args[0], args[1]),
        NR_GFX_SURFACE_MAP => sys_map(args[0] as i64),
        NR_GFX_SURFACE_READ => sys_read(args[0] as i64, args[1], args[2], args[3]),
        NR_GFX_SURFACE_UNMAP => sys_unmap(args[0] as i64),
        NR_GFX_FRAMEBUFFER_SIZE => sys_framebuffer_size(),
        _ => return None,
    };
    Some(ret)
}
