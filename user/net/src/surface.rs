//! UAL-4b shared-surface proof, run between the legacy editor and network tests.
//!
//! Pixels are written with ordinary CPL3 stores. The kernel then samples the
//! same bytes through physical frames, after which stale handles and stale VAs
//! must fail closed and the independent anonymous/surface budgets must coexist.

use userlib as sys;

use super::{die, expect};

const WIDTH: usize = 64;
const HEIGHT: usize = 64;
const SURFACE_BYTES: usize = WIDTH * HEIGHT * 4;
const SMALL_BYTES: usize = 32 * 32 * 4;
const PATTERN: &[u8; 16] = b"USER_SURFACE_OK\n";

pub fn prove() {
    // Negative ABI: malformed dimensions and forged handles never allocate or
    // map anything. map's fourth-number sibling read takes its len in r10.
    expect(
        sys::gfx_surface_create(0, 64) == sys::EINVAL,
        b"surface zero width accepted",
    );
    expect(
        sys::gfx_surface_create(1281, 800) == sys::EINVAL,
        b"surface over-wide accepted",
    );
    expect(
        sys::gfx_surface_map(0) == sys::EINVAL,
        b"surface handle zero mapped",
    );
    expect(
        sys::gfx_surface_map(-1) == sys::EINVAL,
        b"surface handle -1 mapped",
    );

    let handle = sys::gfx_surface_create(WIDTH as u64, HEIGHT as u64);
    expect(handle > 0, b"surface create");
    let va = sys::gfx_surface_map(handle);
    expect(va > 0 && (va as u64).is_multiple_of(4096), b"surface map");

    {
        // SAFETY: successful gfx_surface_map returned this process's writable
        // 64x64x4 mapping, whose exact mapped length is SURFACE_BYTES. This is
        // the only ring-3 slice and it is not used after gfx_surface_unmap.
        let pixels = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, SURFACE_BYTES) };
        expect(pixels[..4] == [0, 0, 0, 0], b"surface not zero-filled");
        pixels[..PATTERN.len()].copy_from_slice(PATTERN);
        for (index, byte) in pixels[PATTERN.len()..64].iter_mut().enumerate() {
            *byte = if index % 2 == 0 { 0x55 } else { 0xAA };
        }
    }

    // This buffer is deliberately stack-local: an all-zero static would add
    // .bss and can make rust-lld emit the second R|W PT_LOAD the U1 loader
    // refuses. The kernel copies from physical frames, not from `va`.
    let mut back = [0u8; 16];
    expect(
        sys::gfx_surface_read(handle, 0, &mut back) == back.len() as i64,
        b"surface physical read length",
    );
    expect(back == *PATTERN, b"surface physical read bytes");

    expect(sys::gfx_surface_unmap(handle) == 0, b"surface unmap");
    expect(
        sys::gfx_surface_map(handle) == sys::EINVAL,
        b"stale surface handle remapped",
    );
    expect(
        sys::gfx_surface_read(handle, 0, &mut back) == sys::EINVAL,
        b"stale surface handle read",
    );
    // No invalid Rust slice is manufactured: write_raw passes the stale VA as
    // an integer and the kernel must reject it before any dereference.
    expect(
        sys::write_raw(1, va as *const u8, 4) == sys::EFAULT,
        b"stale surface VA accepted by write",
    );
    expect(
        sys::gfx_surface_unmap(handle) == sys::EINVAL,
        b"duplicate surface unmap",
    );

    // D-27: a created-but-never-mapped surface has the same explicit release
    // path. Retirement invalidates the generation, so both a duplicate release
    // and a later map of the old handle fail closed.
    let never_mapped = sys::gfx_surface_create(WIDTH as u64, HEIGHT as u64);
    expect(never_mapped > 0, b"never-mapped surface create");
    expect(
        sys::gfx_surface_unmap(never_mapped) == 0,
        b"never-mapped surface release",
    );
    expect(
        sys::gfx_surface_unmap(never_mapped) == sys::EINVAL,
        b"duplicate never-mapped surface release",
    );
    expect(
        sys::gfx_surface_map(never_mapped) == sys::EINVAL,
        b"released never-mapped surface mapped",
    );

    // Surface pages did not consume the anonymous window or its page budget.
    let anonymous = match sys::mmap(4096) {
        Ok(pointer) => pointer,
        Err(_) => die(b"anonymous mmap after surface"),
    };
    expect(
        sys::munmap(anonymous, 4096) == 0,
        b"anonymous munmap after surface",
    );

    // Two live surfaces fit the per-process count budget. The next create is
    // the third live one and must be refused without retiring either handle.
    let second = sys::gfx_surface_create(32, 32);
    let third = sys::gfx_surface_create(32, 32);
    expect(second > 0 && third > 0, b"two live surfaces");
    let second_va = sys::gfx_surface_map(second);
    let third_va = sys::gfx_surface_map(third);
    expect(
        second_va > 0 && third_va > 0 && second_va != va && third_va != second_va,
        b"surface VA band reused an address",
    );
    {
        // SAFETY: second_va is a live 32x32x4 mapping owned by this process;
        // the slice is scoped to these two plain stores and never reused.
        let pixels = unsafe { core::slice::from_raw_parts_mut(second_va as *mut u8, SMALL_BYTES) };
        pixels[0] = 0xA5;
        pixels[SMALL_BYTES - 1] = 0x5A;
    }
    expect(
        sys::gfx_surface_create(8, 8) == sys::ENOMEM,
        b"third live surface was not refused",
    );

    let mut first = [0u8; 1];
    let mut last = [0u8; 1];
    expect(
        sys::gfx_surface_read(second, 0, &mut first) == 1 && first[0] == 0xA5,
        b"second surface changed after budget refusal",
    );
    expect(
        sys::gfx_surface_read(second, (SMALL_BYTES - 1) as u64, &mut last) == 1 && last[0] == 0x5A,
        b"second surface tail changed after budget refusal",
    );
    expect(
        sys::gfx_surface_unmap(second) == 0 && sys::gfx_surface_unmap(third) == 0,
        b"live surfaces missing after budget refusal",
    );

    sys::write_str("USER_SURFACE_OK\n");
}
