//! ALLOC_P0: the first real `alloc`-using ring-3 runtime proof.
//!
//! This is not Rust `std`. It links `core` + `alloc`, a page-backed
//! `GlobalAlloc`, and the existing userlib syscall ABI. Every allocation is a
//! distinct kernel mapping; realloc allocates/copies/unmaps and dealloc really
//! releases pages. No static byte array is used as a pretend heap.
//!
//! Two independent proofs live in this binary:
//!
//! 1. **The allocator proof** — `Vec`/`String` growth, reallocation, drop,
//!    and the sentinel neighbours that must survive both.
//! 2. **The policy proof** — the *exact* errno every hostile ALLOC_P0
//!    request must produce (`mmap(0)`, an over-cap `mmap`, a double /
//!    partial / wrong-length / unaligned / foreign `munmap`), the "a freed
//!    address is never handed out again" rule, and the `EFAULT` the
//!    kernel's per-page user-pointer validation must return for a
//!    munmap-ed hole and for a write just outside a live mapping.
//!
//! Every failure prints `ALLOC_P0_FAIL: <case>` and exits nonzero;
//! `ALLOC_P0_OK` is printed only when every case passed.
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

core::arch::global_asm!(include_str!("../start.S"), options(att_syntax));

const PAGE_SIZE: usize = 4096;
const TOKEN: &[u8] = b"gpui-std-future ";

/// The kernel's per-mapping cap comes directly from the policy crate, so this
/// hostile probe cannot drift when `MAX_PAGES_PER_MAPPING` changes. The kernel
/// checks the **requested** length against `MAX_MAPPING_BYTES` *before* rounding
/// it up to a page multiple, so one byte over the cap is `EINVAL` — never
/// `ENOMEM`.
///
/// The errno values themselves come from `userlib` (`EINVAL = -1`,
/// `EFAULT = -2`), which mirrors `kernel/src/userland/syscall.rs`; the
/// kernel asserts at compile time that the pure policy crate
/// (`mmpolicy::Errno`) produces exactly the same numbers.
const MAX_MAPPING_BYTES: usize = mmpolicy::MAX_MAPPING_BYTES as usize;

/// A page-aligned address that can never name a live mapping: it is far
/// below the user region (`USER_BASE = 0x0000_0080_0000_0000`) and outside
/// every window the allocator may hand out.
const FOREIGN_ADDRESS: u64 = 0x0000_0000_1000_0000;

struct PageAllocator;

#[global_allocator]
static ALLOCATOR: PageAllocator = PageAllocator;

// SAFETY: for every supported Layout, alloc returns null or a unique,
// page-aligned mapping of at least layout.size() bytes. The mapping remains
// live until dealloc receives that same pointer and Layout. Kernel mmap
// returns page-aligned storage, satisfying every alignment up to PAGE_SIZE;
// larger alignments and arithmetic overflow return null. realloc's trait
// default allocates new storage before copying and releasing the old mapping.
unsafe impl GlobalAlloc for PageAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(mapped_len) = mapping_len(layout) else {
            return core::ptr::null_mut();
        };
        match userlib::mmap(mapped_len) {
            Ok(ptr) => ptr.as_ptr(),
            Err(_) => core::ptr::null_mut(),
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let Some(mapped_len) = mapping_len(layout) else {
            fail("dealloc-layout", 5);
        };
        let Some(ptr) = NonNull::new(ptr) else {
            fail("dealloc-null", 5);
        };
        // SAFETY: the GlobalAlloc caller contract supplies the live pointer and
        // identical Layout returned by alloc. NonNull proves only non-null; the
        // kernel independently checks the registered base and exact length.
        if userlib::munmap(ptr, mapped_len) != 0 {
            fail("dealloc-munmap", 5);
        }
    }
}

fn mapping_len(layout: Layout) -> Option<usize> {
    if layout.size() == 0 || layout.align() > PAGE_SIZE {
        return None;
    }
    layout
        .size()
        .checked_add(PAGE_SIZE - 1)?
        .checked_div(PAGE_SIZE)?
        .checked_mul(PAGE_SIZE)
}

fn console_write(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let written = userlib::write(1, bytes);
        if written <= 0 {
            return false;
        }
        let Ok(count) = usize::try_from(written) else {
            return false;
        };
        let Some(rest) = bytes.get(count..) else {
            return false;
        };
        bytes = rest;
    }
    true
}

/// Print `ALLOC_P0_FAIL: <case>` and leave with a nonzero status. The case
/// label is the machine-checked part: the lane looks for it, so every
/// hostile request has its own label instead of a shared "mmap failed".
fn fail(case: &str, code: i32) -> ! {
    let _ = console_write(b"ALLOC_P0_FAIL: ");
    let _ = console_write(case.as_bytes());
    let _ = console_write(b"\n");
    userlib::exit(code)
}

/// Assert a condition; a false value fails with `case`.
fn require(condition: bool, case: &str) {
    if !condition {
        fail(case, 1);
    }
}

/// Assert that a syscall returned exactly `expected`.
fn expect_errno(case: &str, actual: i64, expected: i64) {
    if actual != expected {
        fail(case, 1);
    }
}

/// Number of **policy** probes executed so far. The counter is the report's
/// proof that the probe count cannot drift away from the code: every
/// policy assertion goes through one of the `probe_*` helpers below, so
/// the printed number is what actually ran.
static PROBES: AtomicUsize = AtomicUsize::new(0);

/// One policy probe that must hold.
fn probe(case: &str, condition: bool) {
    PROBES.fetch_add(1, Ordering::Relaxed);
    require(condition, case);
}

/// One policy probe that must observe exactly `expected`.
fn probe_errno(case: &str, actual: i64, expected: i64) {
    PROBES.fetch_add(1, Ordering::Relaxed);
    expect_errno(case, actual, expected);
}

/// One policy probe: an `mmap` that must fail with exactly `expected`.
fn probe_mmap_errno(case: &str, len: usize, expected: i64) {
    PROBES.fetch_add(1, Ordering::Relaxed);
    expect_mmap_errno(case, len, expected);
}

/// `mmap` that must succeed; a refusal is the case's own label.
fn expect_mmap(case: &str, len: usize) -> NonNull<u8> {
    match userlib::mmap(len) {
        Ok(ptr) => ptr,
        Err(_) => fail(case, 1),
    }
}

/// `mmap` that must fail with exactly `expected`. An unexpected success is
/// released again before the case fails, so a broken kernel cannot hide the
/// failure behind a leaked mapping.
fn expect_mmap_errno(case: &str, len: usize, expected: i64) {
    match userlib::mmap(len) {
        Ok(ptr) => {
            let _ = userlib::munmap(ptr, len);
            fail(case, 1);
        }
        Err(errno) => expect_errno(case, errno, expected),
    }
}

/// `base + offset` as a non-null pointer. The address is only used as a
/// syscall argument; it is never dereferenced.
fn offset_address(base: NonNull<u8>, offset: usize) -> NonNull<u8> {
    // SAFETY: `base` points at a live mapping of at least one page, so
    // `base + 1` stays inside that allocation.
    unsafe { base.add(offset) }
}

/// A page-aligned address outside the user region.
fn foreign_address() -> NonNull<u8> {
    // SAFETY: `FOREIGN_ADDRESS` is non-zero.
    unsafe { NonNull::new_unchecked(FOREIGN_ADDRESS as *mut u8) }
}

/// Ask the kernel to read one byte at `address` through its user-pointer
/// validation.
///
/// The slice is never read in ring 3: `write` only carries the address to
/// the syscall boundary, and the kernel's per-page walk decides whether the
/// range is present, user-accessible and inside one registered VMA. A hole
/// therefore comes back as `EFAULT` instead of a page fault — which is
/// exactly the per-page rule this proof needs.
fn probe_pointer(address: u64) -> i64 {
    // SAFETY: the pointer is used only as an address for the syscall
    // boundary. The kernel validates the range (and refuses it) before it
    // reads a single byte, so the slice is never dereferenced.
    let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, 1) };
    userlib::write(1, bytes)
}

/// The ALLOC_P0 policy proof: every hostile request must produce the
/// documented errno, a freed address must never be handed out again, and
/// the kernel's per-page validation must refuse a hole.
///
/// Returns the freed address and the address of the fresh mapping, so the
/// report can show that the allocator moved forward.
fn alloc_p0_probes() -> (u64, u64) {
    // --- mmap(0): the length itself is invalid -> EINVAL ---------------
    probe_mmap_errno("mmap-zero-length", 0, userlib::EINVAL);
    // --- mmap above the documented per-mapping cap -> EINVAL ----------
    probe_mmap_errno("mmap-over-cap", MAX_MAPPING_BYTES + 1, userlib::EINVAL);

    // Three live mappings. `a` is released again (its address must never
    // come back), `b` is the neighbour that must survive every error
    // case, and `d` is the mapping the unmap error cases name.
    let a = expect_mmap("mmap-first", PAGE_SIZE);
    let b = expect_mmap("mmap-second", PAGE_SIZE);
    let d = expect_mmap("mmap-third", 2 * PAGE_SIZE);

    // Sentinels: `b` and `d` are live, page-aligned, user-RW mappings.
    // SAFETY: both mappings are live and at least as long as the writes.
    unsafe {
        core::ptr::write_bytes(b.as_ptr(), 0x5a, PAGE_SIZE);
        core::ptr::write_bytes(d.as_ptr(), 0x3c, 2 * PAGE_SIZE);
    }

    // --- munmap with the exact base and length -> 0 -------------------
    probe_errno("munmap-exact-length", userlib::munmap(a, PAGE_SIZE), 0);
    // --- the same mapping a second time -> EINVAL --------------------
    probe_errno(
        "munmap-double",
        userlib::munmap(a, PAGE_SIZE),
        userlib::EINVAL,
    );
    // --- the hole is not dereferenceable -> EFAULT -------------------
    probe_errno(
        "efault-munmap-hole",
        probe_pointer(a.as_ptr() as u64),
        userlib::EFAULT,
    );
    // --- a partial length -> EINVAL ----------------------------------
    probe_errno(
        "munmap-partial-length",
        userlib::munmap(d, PAGE_SIZE),
        userlib::EINVAL,
    );
    // --- a length the mapping never had -> EINVAL --------------------
    probe_errno(
        "munmap-wrong-length",
        userlib::munmap(d, 3 * PAGE_SIZE),
        userlib::EINVAL,
    );
    // --- an unaligned address -> EINVAL -------------------------------
    probe_errno(
        "munmap-unaligned-address",
        userlib::munmap(offset_address(d, 1), 2 * PAGE_SIZE),
        userlib::EINVAL,
    );
    // --- a foreign address -> EINVAL ----------------------------------
    probe_errno(
        "munmap-foreign-address",
        userlib::munmap(foreign_address(), PAGE_SIZE),
        userlib::EINVAL,
    );
    // --- the exact length is still accepted after all of those -------
    probe_errno(
        "munmap-exact-length-after-errors",
        userlib::munmap(d, 2 * PAGE_SIZE),
        0,
    );

    // --- a fresh mapping never reuses the freed address --------------
    let c = expect_mmap("mmap-after-munmap", PAGE_SIZE);
    probe(
        "mmap-no-address-reuse",
        c.as_ptr() as u64 != a.as_ptr() as u64,
    );
    probe("mmap-no-alias-live", c.as_ptr() as u64 != b.as_ptr() as u64);

    // --- the neighbour survived the free and the fresh mapping -------
    // SAFETY: `b` is still live and still at least one page long, so the
    // slice covers exactly mapped, readable memory.
    let neighbour = unsafe { core::slice::from_raw_parts(b.as_ptr(), PAGE_SIZE) };
    probe(
        "mmap-neighbour-intact",
        neighbour.iter().all(|byte| *byte == 0x5a),
    );

    // --- one byte past a live mapping is refused -> EFAULT -----------
    // The byte after `b` (a one-page mapping) is outside that mapping.
    probe_errno(
        "efault-outside-live-mapping",
        probe_pointer(b.as_ptr() as u64 + PAGE_SIZE as u64),
        userlib::EFAULT,
    );
    // The byte after `c` — the *highest* live mapping, so the address is
    // beyond every mapping the process owns, not merely next to one of
    // them. This is the unambiguous "just outside a live mapping" case:
    // no other mapping could make the page present.
    probe_errno(
        "efault-past-highest-mapping",
        probe_pointer(c.as_ptr() as u64 + PAGE_SIZE as u64),
        userlib::EFAULT,
    );

    // --- cleanup ------------------------------------------------------
    probe_errno("munmap-neighbour", userlib::munmap(b, PAGE_SIZE), 0);
    probe_errno("munmap-fresh", userlib::munmap(c, PAGE_SIZE), 0);

    (a.as_ptr() as u64, c.as_ptr() as u64)
}

fn pattern(index: usize) -> u8 {
    (index % 251) as u8
}

fn sentinels_ok(left: &[u8], right: &[u8]) -> bool {
    left.iter().all(|byte| *byte == 0xa5) && right.iter().all(|byte| *byte == 0x5a)
}

/// Called by `_start` with the kernel-provided, aligned user stack.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    let mut left = Vec::<u8>::new();
    left.resize(8193, 0xa5);
    let mut right = Vec::<u8>::new();
    right.resize(8193, 0x5a);

    let mut bytes = alloc::vec![0; 700];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = pattern(index);
    }
    let old_len = bytes.len();
    let old_ptr = bytes.as_ptr() as usize;
    bytes.resize(20_000, 0xcd);
    let new_ptr = bytes.as_ptr() as usize;

    require(old_ptr != new_ptr, "vec-realloc");
    require(bytes.len() == 20_000, "vec-length");
    require(
        bytes
            .iter()
            .take(old_len)
            .enumerate()
            .all(|(index, byte)| *byte == pattern(index)),
        "vec-prefix",
    );
    require(
        bytes.iter().skip(old_len).all(|byte| *byte == 0xcd),
        "vec-extension",
    );
    require(sentinels_ok(&left, &right), "vec-neighbour");

    let mut text = String::from("ALLOC_P0:");
    let prefix_len = text.len();
    let text_old_ptr = text.as_ptr() as usize;
    for _ in 0..2048 {
        text.push_str(core::str::from_utf8(TOKEN).unwrap_or(""));
    }
    require(text.as_ptr() as usize != text_old_ptr, "string-growth");
    require(
        text.len() == prefix_len + 2048 * TOKEN.len(),
        "string-length",
    );
    require(
        text.as_bytes().get(prefix_len..).is_some_and(|tail| {
            tail.iter()
                .zip(TOKEN.iter().cycle())
                .all(|(actual, expected)| actual == expected)
        }),
        "string-contents",
    );
    require(sentinels_ok(&left, &right), "string-neighbour");

    // Drop the large Vec, then allocate a different live Vec (the physical
    // allocator may now reuse the released frames). Neighbours stay byte-exact.
    drop(bytes);
    require(sentinels_ok(&left, &right), "vec-drop-neighbour");
    let mut replacement = Vec::<u8>::new();
    replacement.resize(20_000, 0x3c);
    require(
        replacement.iter().all(|byte| *byte == 0x3c),
        "post-drop-allocation",
    );
    drop(text);
    drop(replacement);
    require(sentinels_ok(&left, &right), "drop-neighbour");
    drop(left);
    require(
        right.iter().all(|byte| *byte == 0x5a),
        "left-drop-neighbour",
    );
    drop(right);

    // The policy proof runs on an empty address space: every mapping it
    // creates is named explicitly, so no allocator state can blur the
    // errno and reuse assertions.
    let (freed, fresh) = alloc_p0_probes();

    let report = format!(
        "ALLOC_P0_OK vec_bytes=20000 string_bytes={} realloc={old_ptr:x}->{new_ptr:x} drop=ok \
         probes={} errno=exact no_reuse={freed:x}->{fresh:x}\n",
        prefix_len + 2048 * TOKEN.len(),
        PROBES.load(Ordering::Relaxed),
    );
    if !console_write(report.as_bytes()) {
        userlib::exit(4);
    }
    userlib::exit(0)
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    fail("panic", 2)
}
