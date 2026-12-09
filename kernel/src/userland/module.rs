//! Capture of boot ELF modules (UAL-9 multi-ELF init substrate).
//!
//! GRUB's module frames are **not** reserved in the Multiboot2 memory map,
//! so the bytes must be copied out before `memory::init` hands those frames
//! to the allocator (same rule as `install::capture_modules` and the
//! `sshd` config). The neutral `BootInfo` now also reserves every module
//! range, so the capture is the first of two guarantees.
//!
//! One 4 MiB `.bss` buffer holds every captured ELF module packed
//! sequentially (total cap = `ELF_MODULE_CAP`, no heap, no per-module
//! duplication) plus a fixed metadata table. This is the minimal "multi-ELF"
//! substrate: it captures more than one named ELF module (currently `init`,
//! `hello` and the D-57 ring-3 `sshd3`) so the boot path / spawn can select by
//! kind, while keeping the existing single-`hello` behaviour byte-identical.

use crate::bootinfo::{BootInfo, ModuleKind};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Largest total bytes of ELF modules we will copy out of boot modules.
pub const ELF_MODULE_CAP: usize = 4 * 1024 * 1024;
/// Maximum number of distinct ELF modules captured at boot.
pub const MAX_ELF_MODULES: usize = 4;

/// Backward-compat name (the cap is now the total packed buffer).
pub const HELLO_MODULE_CAP: usize = ELF_MODULE_CAP;

/// One capture buffer, written once before any reader runs.
struct ModuleBuffer(UnsafeCell<[u8; ELF_MODULE_CAP]>);

// SAFETY: the only writer is `capture_elf_modules`, called once on the
// single boot core with interrupts still off; readers run after that call
// and only ever take a shared slice. No concurrent access exists.
unsafe impl Sync for ModuleBuffer {}

static ELF_BUF: ModuleBuffer = ModuleBuffer(UnsafeCell::new([0; ELF_MODULE_CAP]));
/// Next free byte offset inside `ELF_BUF` (written only during capture).
static ELF_USED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Slot {
    kind: ModuleKind,
    off: usize,
    len: usize,
    used: bool,
}

impl Slot {
    const fn empty() -> Self {
        Self {
            kind: ModuleKind::Other,
            off: 0,
            len: 0,
            used: false,
        }
    }
}

struct SlotTable(UnsafeCell<[Slot; MAX_ELF_MODULES]>);

// SAFETY: written once during single-core capture, read-only afterwards.
unsafe impl Sync for SlotTable {}

static SLOTS: SlotTable = SlotTable(UnsafeCell::new([Slot::empty(); MAX_ELF_MODULES]));
static SLOT_COUNT: AtomicUsize = AtomicUsize::new(0);

/// ELF module kinds the kernel knows how to boot/spawn by name. Order is the
/// capture order when both are present; lookup is by kind, not by position.
///
/// `SshdRing3` is the D-57 increment-2 ring-3 sshd: a dedicated boot hands it
/// the network stack and never returns to the boot chain, so a lane can prove
/// the CPL3 service without touching the ring-0 sshd's `:2222` proof.
const ELF_KINDS: [ModuleKind; 3] = [ModuleKind::Init, ModuleKind::Hello, ModuleKind::SshdRing3];

fn slot_for(kind: ModuleKind) -> Option<Slot> {
    let count = SLOT_COUNT.load(Ordering::Relaxed);
    // SAFETY: table populated once during capture before count became > 0;
    // single-core boot, no concurrent writer.
    let slots = unsafe { &*SLOTS.0.get() };
    let mut i = 0;
    while i < count && i < MAX_ELF_MODULES {
        let s = slots[i];
        if s.used && s.kind == kind {
            return Some(s);
        }
        i += 1;
    }
    None
}

fn capture_one(kind: ModuleKind, info: &BootInfo) {
    let Some(module) = info.modules.find(kind) else {
        return; // absent module is silent (keeps marker chains)
    };
    let Some((start, end)) = module.loader_bounds() else {
        serial_println!("FATAL: mbi: elf module range outside the 32-bit loader ABI");
        crate::halt();
    };
    let used = ELF_USED.load(Ordering::Relaxed);
    let remaining = ELF_MODULE_CAP.saturating_sub(used);
    let Ok(len) = mbi::check_module(start, end, remaining) else {
        serial_println!("FATAL: mbi: elf module range refused");
        crate::halt();
    };
    let count = SLOT_COUNT.load(Ordering::Relaxed);
    if count >= MAX_ELF_MODULES {
        serial_println!("FATAL: mbi: too many elf modules");
        crate::halt();
    }
    let dst = (ELF_BUF.0.get().cast::<u8>()).wrapping_add(used);
    // The destination is inside our single static buffer: [used, used+len).
    let dst_start = dst as u64;
    let buf_start = ELF_BUF.0.get() as u64;
    if let Err(e) = mbi::check_copy(u64::from(start), dst_start, len as u64) {
        serial_println!("FATAL: mbi: elf module copy refused: {:?}", e);
        crate::halt();
    }
    // Defensive: prove the destination stays inside the buffer.
    if dst_start < buf_start
        || dst_start
            .saturating_sub(buf_start)
            .saturating_add(len as u64)
            > ELF_MODULE_CAP as u64
    {
        serial_println!("FATAL: mbi: elf module copy out of buffer");
        crate::halt();
    }
    // SAFETY: `check_module` proved start != 0, end > start and
    // len <= remaining (so it fits in the buffer at `used`); `check_copy`
    // checked both range ends and proved the ranges disjoint. Both module
    // addresses are inside the first 4 GiB (identity-mapped by entry.S); the
    // destination is this module's single-use static, and we are single-core
    // with interrupts off during capture.
    unsafe { core::ptr::copy_nonoverlapping(start as *const u8, dst, len) };
    // SAFETY: single-core capture, count < MAX_ELF_MODULES.
    unsafe {
        let slots = &mut *SLOTS.0.get();
        slots[count] = Slot {
            kind,
            off: used,
            len,
            used: true,
        };
    }
    ELF_USED.store(used + len, Ordering::Relaxed);
    SLOT_COUNT.store(count + 1, Ordering::Relaxed);
}

/// Capture every known ELF boot module (`init`, `hello`) into the packed
/// buffer. Silent when none are present; a malformed *present* module is
/// fatal — fail closed, like every other parser in this kernel.
///
/// Returns the number of ELF modules captured.
pub(crate) fn capture_elf_modules(info: &BootInfo) -> usize {
    let mut i = 0;
    while i < ELF_KINDS.len() {
        capture_one(ELF_KINDS[i], info);
        i += 1;
    }
    SLOT_COUNT.load(Ordering::Relaxed)
}

/// Backward-compat wrapper: capture the `hello` (and now also `init`) ELF
/// module(s). Returns the `hello` module length when present, else `None`.
pub(crate) fn capture_hello(info: &BootInfo) -> Option<usize> {
    capture_elf_modules(info);
    hello_bytes().map(|b| b.len())
}

/// The captured bytes for an ELF module kind, or `None` when absent.
pub(crate) fn bytes(kind: ModuleKind) -> Option<&'static [u8]> {
    let s = slot_for(kind)?;
    if s.len == 0 {
        return None;
    }
    // SAFETY: buffer populated once during capture before the slot became
    // visible (count incremented last); range is within the static buffer.
    Some(unsafe { core::slice::from_raw_parts((*ELF_BUF.0.get()).as_ptr().add(s.off), s.len) })
}

/// The captured `hello` module bytes, or `None` when this boot has no `hello`.
pub(crate) fn hello_bytes() -> Option<&'static [u8]> {
    bytes(ModuleKind::Hello)
}

/// The captured `init` module bytes, or `None` when this boot has no `init`.
pub(crate) fn init_bytes() -> Option<&'static [u8]> {
    bytes(ModuleKind::Init)
}

/// The captured ring-3 sshd ELF (`sshd3`), or `None` when absent. Its
/// presence IS the boot opt-in: `main.rs` hands the network stack to this
/// service and never resumes the ring-0 chain.
pub(crate) fn sshd3_bytes() -> Option<&'static [u8]> {
    bytes(ModuleKind::SshdRing3)
}

/// The ELF this boot enters as its user process, in the loader's own
/// preference order: `init`, else `hello`, else the D-57 ring-3 `sshd3`.
///
/// The MM layer (`userland/mm.rs`) rebuilds a process's VMA list by
/// re-parsing **this** image and cross-checking it against the PCB's loader
/// bounds, so it must resolve the image exactly as the boot path does. It used
/// to hardcode `hello_bytes()`, which made every boot that enters a different
/// image fail pointer validation with `EFAULT` — the ring-3 sshd (this
/// increment) and, latently, an `init` boot.
pub(crate) fn boot_image_bytes() -> Option<&'static [u8]> {
    init_bytes().or(hello_bytes()).or(sshd3_bytes())
}
