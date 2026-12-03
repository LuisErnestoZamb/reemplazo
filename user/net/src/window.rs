//! UAL-5 ring-3 window proof, run between the surface and network proofs.
//!
//! A mapped CPL3 surface becomes a compositor window, is presented, and is
//! destroyed. Stale/unknown window ids, malformed surface handles,
//! never-mapped surfaces, and sub-minimum geometry must all fail closed.
//!
//! The present is guarded by the **lane's** timeout, not by an in-guest
//! elapsed-time check: `time()` is PIT-tick-derived and the user process
//! runs with interrupts disabled, so it cannot advance inside a syscall.
//! See step (3) for the full argument.

use userlib as sys;

use super::expect;

const WIDTH: usize = 96;
const HEIGHT: usize = 64;
const SURFACE_BYTES: usize = WIDTH * HEIGHT * 4;
const SMALL_WIDTH: u64 = 32;
const SMALL_HEIGHT: u64 = 32;
const PATTERN: &[u8; 16] = b"UAL5_RING3_PIXEL";
const TITLE: &[u8] = b"win";
/// The window lives **below** the console's text band (the top
/// `rows * 8 * scale` pixel rows of the framebuffer): the mirrored text
/// console owns that band and the compositor owns everything under it, so
/// the two never write the same pixels.
const WINDOW_X: i32 = 660;
const WINDOW_Y: i32 = 420;
/// Inside the console band — a window there must be refused.
const BAND_X: i32 = 8;
const BAND_Y: i32 = 8;

pub fn prove() {
    // (1) Create and map the real surface, then write a known byte pattern with
    // ordinary CPL3 stores. Keep the read-back buffer stack-local: an all-zero
    // static can make rust-lld emit the second R|W PT_LOAD the loader refuses.
    let handle = sys::gfx_surface_create(WIDTH as u64, HEIGHT as u64);
    expect(handle > 0, b"window surface create");
    let va = sys::gfx_surface_map(handle);
    expect(
        va > 0 && (va as u64).is_multiple_of(4096),
        b"window surface map",
    );
    {
        // SAFETY: successful gfx_surface_map returned this process's writable
        // 96x64x4 mapping, whose exact mapped length is SURFACE_BYTES. The slice
        // is scoped to these plain stores/checks and is never used after unmap.
        let pixels = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, SURFACE_BYTES) };
        expect(
            pixels[..4] == [0, 0, 0, 0],
            b"window surface not zero-filled",
        );
        pixels[..PATTERN.len()].copy_from_slice(PATTERN);
        for (index, byte) in pixels[PATTERN.len()..64].iter_mut().enumerate() {
            *byte = if index % 2 == 0 { 0x55 } else { 0xAA };
        }
        expect(
            pixels[..PATTERN.len()] == PATTERN[..],
            b"window mapped pattern",
        );
    }
    let mut back = [0u8; 16];
    expect(
        sys::gfx_surface_read(handle, 0, &mut back) == back.len() as i64,
        b"window surface physical read length",
    );
    expect(back == *PATTERN, b"window surface physical read bytes");

    // (2) Creation registers the window but does not present it.
    let window = sys::gfx_window_create(handle, WINDOW_X, WINDOW_Y, TITLE);
    expect(window > 0, b"window create");

    // (3) The present must return. It is a synchronous syscall that copies the
    // surface through the compositor, so its work is bounded by the surface's
    // own pixel count; a hang here is a kernel bug, not a slow copy.
    //
    // There is deliberately **no elapsed-time assertion** here. The obvious
    // one — `time()` before and after, expecting a delta under 100 ms — is
    // **structurally incapable of failing** and was removed after the
    // cross-review proved it (2026-12-03):
    //
    //   * `time()` (syscall 3) is `clock::now_ms()` = `pit::ticks() * 1000 /
    //     pit::HZ`, and `pit::ticks()` is incremented **only** by the IRQ0
    //     handler.
    //   * The user process runs with RFLAGS.IF = 0, and `int 0x80` enters
    //     through an interrupt gate, which clears IF on entry.
    //   * This present never yields, so no IRQ0 is delivered between the two
    //     readings.
    //
    // The delta is therefore **always 0**, for a 3 ms present and for a 10 s
    // one alike: the old check passed vacuously and bounded nothing. The
    // repository states the same truth for the network path
    // (`kernel/src/userland/net.rs`: "A PIT-based deadline never expires with
    // IF masked"), which is why that loop carries a separate iteration
    // budget instead of a clock deadline.
    //
    // The **real** hang guard is the lane's own timeout: if this present does
    // not return, `smoke-user` fails the boot. A ring-3-visible free-running
    // counter does not exist yet — `clock_monotonic` is syscall 42 and is not
    // live — so a real latency gate is a separate slice, not this one.
    let presented = sys::gfx_window_present(window);
    expect(presented == 0, b"window present");

    // (4)-(6) Destruction retires the id. A stale id and a malformed surface
    // handle are both refused without creating a replacement window.
    expect(sys::gfx_window_destroy(window) == 0, b"window destroy");
    expect(
        sys::gfx_window_present(window) == sys::EINVAL,
        b"stale window id presented",
    );
    expect(
        sys::gfx_window_create(0, WINDOW_X, WINDOW_Y, TITLE) == sys::EINVAL,
        b"zero surface handle became a window",
    );

    // (4b) A window that would land inside the console's text band is
    // refused: the mirrored text console owns that band and the compositor
    // owns the rows below it, so the two must never write the same pixels.
    // The surface is still live and mapped here, so the refusal isolates
    // the band rule from every other create rule.
    expect(
        sys::gfx_window_create(handle, BAND_X, BAND_Y, TITLE) == sys::EINVAL,
        b"window inside the console band became a window",
    );

    // (7) The real surface remains live, so this is the second and final live
    // surface slot. Refuse it while never mapped; only then map it as cleanup,
    // which makes the existing unmap operation able to release the slot.
    let unmapped = sys::gfx_surface_create(WIDTH as u64, HEIGHT as u64);
    expect(unmapped > 0, b"never-mapped surface create");
    expect(
        sys::gfx_window_create(unmapped, WINDOW_X, WINDOW_Y, TITLE) == sys::EINVAL,
        b"never-mapped surface became a window",
    );
    let cleanup_va = sys::gfx_surface_map(unmapped);
    expect(cleanup_va > 0, b"never-mapped surface cleanup map");
    expect(
        sys::gfx_surface_unmap(unmapped) == 0,
        b"never-mapped surface cleanup unmap",
    );

    // (8) This second surface is mapped, so its refusal isolates the 76x34
    // minimum-client geometry rule rather than the never-mapped rule.
    let small = sys::gfx_surface_create(SMALL_WIDTH, SMALL_HEIGHT);
    expect(small > 0, b"small window surface create");
    let small_va = sys::gfx_surface_map(small);
    expect(small_va > 0, b"small window surface map");
    expect(
        sys::gfx_window_create(small, WINDOW_X, WINDOW_Y, TITLE) == sys::EINVAL,
        b"sub-minimum surface became a window",
    );
    expect(
        sys::gfx_surface_unmap(small) == 0,
        b"small window surface unmap",
    );

    // (9) An id that names no live window fails closed too.
    expect(
        sys::gfx_window_present(999_999) == sys::EINVAL,
        b"unknown window id presented",
    );

    // None of the negative paths retired or rewrote the original surface.
    expect(
        sys::gfx_surface_read(handle, 0, &mut back) == back.len() as i64 && back == *PATTERN,
        b"window negative path changed the original surface",
    );
    expect(sys::gfx_surface_unmap(handle) == 0, b"window surface unmap");

    // (10) The foreign-handle EPERM path needs a second process and is a
    // recorded single-process-lane coverage gap, not silently skipped success.
    sys::write_str("USER_WINDOW_OK\n");
}
