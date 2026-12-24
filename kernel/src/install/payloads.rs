//! Multiboot2 installer-module ownership and capture.
//!
//! The modules arrive through the neutral `BootInfo`: the adapter already
//! validated their ranges, and this module copies the two it owns into
//! kernel-owned statics before `memory::init` exists.

use super::*;
use crate::bootinfo::{BootInfo, ModuleKind};
use core::sync::atomic::AtomicBool;

// --- I1b: GRUB boot code on the target (docs/installer.md §4, §8.6) -----

/// `boot.img` is one 512-byte MBR sector by construction (GRUB's
/// `grub-bios-setup` refuses any other size).
pub(super) const GRUB_BOOT_BYTES: usize = 512;
/// Hard cap for `core.img`: p1 is exactly 1 MiB (2048 sectors), the
/// block-list `len` field counts the remaining sectors in 16 bits, and
/// everything must fit the partition whole — so the artifact is bounded
/// by the *consumer* (the installed layout), never by the tag. The
/// measured artifact is ≈148 KiB; drift past 1 MiB is a build error,
/// not a runtime guess.
pub(super) const GRUB_CORE_CAP: usize = 1 << 20;
/// Hard cap for the whole `grubpayload` module: `boot.img ‖ core.img`.
const GRUB_MODULE_CAP: usize = GRUB_BOOT_BYTES + GRUB_CORE_CAP;
/// Hard cap for the kernel payload module (the offline `/KERNEL.ELF`
/// source). Same bound as the network download ([`DOWNLOAD_CAP`]) and
/// well above the ~2.1 MiB kernel, so build drift fails loudly.
const KERNEL_MODULE_CAP: usize = DOWNLOAD_CAP;

/// The two module command lines the installer ISO's GRUB config attaches
/// (`module2 … grubpayload`, `module2 … payload`). The adapter classifies
/// them; this module owns the byte caps.
const GRUB_MODULE_NAME: ModuleKind = ModuleKind::GrubPayload;
const KERNEL_MODULE_NAME: ModuleKind = ModuleKind::KernelPayload;

/// Captured `grubpayload` module: `boot.img` then `core.img` (the split
/// is the first [`GRUB_BOOT_BYTES`], §8.6 documents the layout).
/// Single-use statics, written **once** by [`capture_modules`] before
/// `memory::init` and only read afterwards — the `DOWNLOAD`/`VERIFY`
/// idiom.
static mut GRUB_COPY: [u8; GRUB_MODULE_CAP] = [0; GRUB_MODULE_CAP];
/// Captured `payload` module: the running kernel's own ELF file.
static mut KERNEL_COPY: [u8; KERNEL_MODULE_CAP] = [0; KERNEL_MODULE_CAP];

// --- the KERNEL_COPY range guard -----------------------------------------
//
// `KERNEL_COPY` is a 4 MiB `.bss` static; the 64 KiB `bigstack` lives in the
// same section and in some links sits immediately after it (the production
// link: `KERNEL_COPY` ends exactly where `BIG_STACK` starts). A bigstack
// overflow would therefore silently corrupt the installer's kernel image, so
// the range is registered with the bigstack guard right after the capture and
// re-read before any use.

/// Re-read `KERNEL_COPY` against the registration-time hash (the bigstack
/// guard owns the baseline). A mismatch is `FATAL` + halt: the bytes the
/// installer would write are not the bytes the bootloader handed over, and
/// continuing would install a corrupted kernel. Prints `KERNEL_COPY_OK` on
/// the first successful check (a marker the smoke log can assert).
pub(crate) fn verify_kernel_copy() {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if crate::bigstack::guarded_range_intact()
        && !REPORTED.swap(true, core::sync::atomic::Ordering::Relaxed)
    {
        serial_println!("KERNEL_COPY_OK");
    }
}

/// What [`capture_modules`] found (lengths into the statics; `0` means
/// the module was absent — a disk-boot of the installed system has no
/// modules at all).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Payloads {
    grub_len: usize,
    kernel_len: usize,
    /// This boot runs the desktop, so its `hello` module is the desktop.
    desktop: bool,
}

impl Payloads {
    /// The empty payload set: no installer modules captured (a boot
    /// without them). Returned by [`captured`] so shell-builtin callers
    /// outside the normal flow always have a value.
    pub(crate) const EMPTY: Payloads = Payloads {
        grub_len: 0,
        kernel_len: 0,
        desktop: false,
    };

    /// `(boot.img, core.img)` slices of the captured GRUB module —
    /// `None` when the ISO did not carry it.
    pub(super) fn grub(&self) -> Option<(&'static [u8], &'static [u8])> {
        if self.grub_len < GRUB_BOOT_BYTES {
            return None;
        }
        // SAFETY: `grub_len` was validated by `mbi::check_module`
        // against `GRUB_MODULE_CAP` and written by `capture_modules`;
        // the static outlives every use (kernel lifetime) and nothing
        // writes it after the copy (single core).
        let all =
            unsafe { core::slice::from_raw_parts(addr_of!(GRUB_COPY) as *const u8, self.grub_len) };
        let (boot, core) = all.split_at(GRUB_BOOT_BYTES);
        Some((boot, core))
    }

    /// The desktop this boot runs, which the installed disk starts as well.
    /// `None` on an ISO without one.
    pub(super) fn desktop_image(&self) -> Option<&'static [u8]> {
        self.desktop
            .then(crate::userland::module::hello_bytes)
            .flatten()
    }

    /// The kernel image bytes from the `payload` module, or `None` when
    /// absent (the network path carries its own kernel file instead).
    pub(super) fn kernel_image(&self) -> Option<&'static [u8]> {
        if self.kernel_len == 0 {
            return None;
        }
        // The install path is the consumer: verify the range is exactly what
        // the capture wrote (FATAL + halt otherwise) before handing it out.
        verify_kernel_copy();
        // SAFETY: as `grub()`: validated length, single-use static.
        Some(unsafe {
            core::slice::from_raw_parts(addr_of!(KERNEL_COPY) as *const u8, self.kernel_len)
        })
    }
}

/// Copy the installer's boot modules into kernel-owned statics.
///
/// Called from `kernel_main` **before `memory::init`**: GRUB's module
/// memory is not listed as reserved in the multiboot2 memory map, so
/// once frames are handed out the module bytes could be reused by the
/// heap/allocator. Copying first (interrupts still off, single core)
/// makes the installer independent of that. Since PORT-1 the neutral
/// `BootInfo` also *reserves* every module range, so the capture is the
/// first of two guarantees, not the only one.
///
/// Bounds: [`mbi::check_module`] validates every range (non-zero start,
/// `end > start`, length ≤ the module's consumer cap) before anything
/// is dereferenced. A module that is *present but malformed or too
/// large* is `FATAL` + `halt()` — it can only be a broken ISO build,
/// never boot noise. Unknown module kinds are ignored (GRUB may pass
/// other files); duplicates of a recognized kind are refused so the
/// installer can never pick one of two.
pub(crate) fn capture_modules(info: &BootInfo) -> Payloads {
    let mut payloads = Payloads {
        desktop: info.modules.contains(ModuleKind::Desktop),
        ..Payloads::EMPTY
    };
    for module in info.modules.iter() {
        let cap = match module.kind {
            GRUB_MODULE_NAME => GRUB_MODULE_CAP,
            KERNEL_MODULE_NAME => KERNEL_MODULE_CAP,
            _ => continue,
        };
        let Some((start, end)) = module.loader_bounds() else {
            serial_println!("FATAL: mbi: module range outside the 32-bit loader ABI");
            crate::halt();
        };
        let len = match mbi::check_module(start, end, cap) {
            Ok(len) => len,
            Err(e) => {
                serial_println!("FATAL: mbi: module range refused: {:?}", e);
                crate::halt();
            }
        };
        let is_grub = module.kind == GRUB_MODULE_NAME;
        let already = if is_grub {
            payloads.grub_len != 0
        } else {
            payloads.kernel_len != 0
        };
        if already {
            serial_println!("FATAL: mbi: duplicate module (same command line twice)");
            crate::halt();
        }
        let dst = if is_grub {
            addr_of_mut!(GRUB_COPY) as *mut u8
        } else {
            addr_of_mut!(KERNEL_COPY) as *mut u8
        };
        if let Err(e) = mbi::check_copy(u64::from(start), dst as u64, len as u64) {
            serial_println!("FATAL: mbi: module copy refused: {:?}", e);
            crate::halt();
        }
        // SAFETY: `check_module` proved `start != 0`, `end > start`, and
        // `len <= cap` (the destination static's length). `check_copy`
        // checked both range ends and proved source/destination disjoint.
        // Both halves are the loader ABI's 32-bit physical addresses,
        // inside `entry.S`'s identity map. The destination is this
        // function's single-use static and no other writer exists;
        // interrupts are still off and the machine is single-core.
        unsafe { core::ptr::copy_nonoverlapping(start as *const u8, dst, len) };
        if is_grub {
            payloads.grub_len = len;
        } else {
            payloads.kernel_len = len;
        }
    }
    // One line, numbers only (the command lines / lengths come from the
    // bootloader; never print the strings raw).
    if payloads.grub_len != 0 || payloads.kernel_len != 0 {
        serial_println!(
            "mbi: module payloads captured: grub {} B, kernel {} B",
            payloads.grub_len,
            payloads.kernel_len
        );
    }
    // Publish for `captured()`: written once here (interrupts still
    // off, before `memory::init`), read-only afterwards.
    // SAFETY: single core, no concurrent reader exists yet.
    unsafe {
        addr_of_mut!(CAPTURED_PAYLOADS).write(payloads);
    }
    // Register the kernel-image static with the bigstack overflow guard:
    // the range is final now and read-only for the rest of the boot, and the
    // guard re-reads it after every bigstack use (and before the install
    // path consumes it; see `kernel_image`).
    crate::bigstack::guard_range(addr_of!(KERNEL_COPY) as *const u8, KERNEL_MODULE_CAP);
    PAYLOADS_READY.store(true, core::sync::atomic::Ordering::Release);
    payloads
}

/// The captured payload set for callers that run shell builtins
/// outside the normal boot flow (the sshd exec channel). Empty (never
/// the real capture) until [`capture_modules`] ran.
pub(crate) fn captured() -> &'static Payloads {
    if PAYLOADS_READY.load(core::sync::atomic::Ordering::Acquire) {
        // SAFETY: written once by `capture_modules` (single core,
        // interrupts off) before any reader; read-only afterwards.
        unsafe { &*addr_of!(CAPTURED_PAYLOADS) }
    } else {
        &Payloads::EMPTY
    }
}

/// [`captured`]'s backing static (see the capture-safety comment in
/// `capture_modules`).
static mut CAPTURED_PAYLOADS: Payloads = Payloads::EMPTY;
static PAYLOADS_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
