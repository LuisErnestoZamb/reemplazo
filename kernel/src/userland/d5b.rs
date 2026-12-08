//! D5b capability syscalls (45–51).
//!
//! This module is included by `syscall.rs`, keeping the reserved `userland`
//! module surface unchanged while the std-only capability set lands in small
//! increments. Every user buffer is validated before it is touched and every
//! loop is bounded by the ABI's 64 KiB I/O cap.

use core::cell::UnsafeCell;

use super::super::process::{MAX_PROCS, decode_pid};
use super::userptr;

const PAGE_SIZE: u64 = mmpolicy::PAGE_SIZE;
const MAX_ALIGNED_PER_PROC: usize = mmpolicy::MAX_LIVE_VMAS;

/// `random_bytes(buf, len)`: fill a user buffer from the kernel's seeded
/// ChaCha12 CSPRNG. The Merom has no RDRAND/RDSEED; entropy remains the
/// best-effort jitter pool documented in `entropy.rs`.
pub(super) fn sys_random_bytes(buf: u64, len: u64) -> i64 {
    if len > userptr::MAX_IO_LEN as u64 {
        return super::EINVAL;
    }
    if len == 0 {
        return 0;
    }
    if let Err(errno) = userptr::validate_write(buf, len as usize) {
        return errno;
    }
    let mut offset = 0usize;
    while offset < len as usize {
        let bytes = crate::entropy::boot_entropy().to_le_bytes();
        let count = (len as usize - offset).min(bytes.len());
        // SAFETY: validate_write proved the whole buf..buf+len range is a
        // writable user mapping, offset+count stays inside it, and the local
        // four-byte source is valid for reads. Single-core IF=0 dispatch
        // keeps the mapping stable; no reference escapes this syscall.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), (buf as *mut u8).add(offset), count);
        }
        offset += count;
    }
    len as i64
}

#[derive(Clone, Copy)]
struct AlignedMapping {
    used: bool,
    pid: u32,
    address: u64,
    requested_len: u64,
    backing_base: u64,
    backing_len: u64,
}

impl AlignedMapping {
    const EMPTY: Self = Self {
        used: false,
        pid: 0,
        address: 0,
        requested_len: 0,
        backing_base: 0,
        backing_len: 0,
    };
}

struct AlignedCell(UnsafeCell<[AlignedMapping; MAX_PROCS * MAX_ALIGNED_PER_PROC]>);

// SAFETY: every access is scoped by `with_aligned`, which masks interrupts on
// the single boot core. No reference escapes the closure and user code cannot
// run while the table is borrowed.
unsafe impl Sync for AlignedCell {}

static ALIGNED: AlignedCell = AlignedCell(UnsafeCell::new(
    [AlignedMapping::EMPTY; MAX_PROCS * MAX_ALIGNED_PER_PROC],
));

fn with_aligned<R>(
    f: impl FnOnce(&mut [AlignedMapping; MAX_PROCS * MAX_ALIGNED_PER_PROC]) -> R,
) -> R {
    let flags = crate::heap::save_and_disable();
    // SAFETY: see AlignedCell. int 0x80 already runs with IF=0; save/restore
    // also preserves callers that entered with IF clear.
    let result = f(unsafe { &mut *ALIGNED.0.get() });
    crate::heap::restore(flags);
    result
}

/// `mem_map_aligned(len, align, flags)`: anonymous zero-filled user-RW memory
/// with power-of-two alignment. Only flag value zero exists. Above page
/// alignment, over-allocate privately and record the exact backing mapping so
/// ordinary `munmap(aligned_address, len)` releases it without partial unmaps.
pub(super) fn sys_mem_map_aligned(len: u64, align: u64, flags: u64) -> i64 {
    if flags != 0 || align == 0 || !align.is_power_of_two() || len == 0 {
        return super::EINVAL;
    }
    if align <= PAGE_SIZE {
        return super::mm::sys_mmap(len);
    }
    let padding = align - PAGE_SIZE;
    let Some(backing_len) = len.checked_add(padding) else {
        return super::EINVAL;
    };
    let pid = super::super::sched::current_pid();
    let (slot, _generation) = decode_pid(pid);
    if pid == 0 || slot == 0 {
        return super::EPERM;
    }
    with_aligned(|records| {
        let start = slot as usize * MAX_ALIGNED_PER_PROC;
        let Some(records) = records.get_mut(start..start + MAX_ALIGNED_PER_PROC) else {
            return super::EPERM;
        };
        // A recycled PID slot cannot inherit a prior lifetime's records. The
        // real mapping teardown is owned by mm; this only retires stale keys.
        for record in records.iter_mut() {
            if record.used && record.pid != pid {
                record.used = false;
            }
        }
        let Some(free) = records.iter().position(|record| !record.used) else {
            return super::ENOMEM;
        };
        let base = super::mm::sys_mmap(backing_len);
        if base < 0 {
            return base;
        }
        let base = base as u64;
        let aligned = match base.checked_add(align - 1) {
            Some(value) => value & !(align - 1),
            None => {
                let _ = super::mm::sys_munmap(base, backing_len);
                return super::EFAULT;
            }
        };
        let fits = aligned
            .checked_add(len)
            .zip(base.checked_add(backing_len))
            .is_some_and(|(end, backing_end)| end <= backing_end);
        if base == 0 || !fits {
            let _ = super::mm::sys_munmap(base, backing_len);
            return super::EFAULT;
        }
        records[free] = AlignedMapping {
            used: true,
            pid,
            address: aligned,
            requested_len: len,
            backing_base: base,
            backing_len,
        };
        aligned as i64
    })
}

/// Release an aligned mapping through its recorded whole backing extent, or
/// fall through to the ordinary exact-base/exact-length anonymous unmap.
///
/// `#[inline(never)]`: the stack-budget gate (`xtask/src/stack_budget.rs`)
/// pins `dispatch_inner → d5b::sys_munmap` as a real `call` edge in the
/// release binary — the wrapper's frame is part of the modeled munmap chain.
/// LLVM inlined it away when the module's codegen shifted (the issue-#1/#10
/// instrumentation), which failed the gate; the pin and the code must agree.
#[inline(never)]
pub(super) fn sys_munmap(address: u64, len: u64) -> i64 {
    let pid = super::super::sched::current_pid();
    let (slot, _generation) = decode_pid(pid);
    with_aligned(|records| {
        let start = slot as usize * MAX_ALIGNED_PER_PROC;
        let found = records
            .get(start..start + MAX_ALIGNED_PER_PROC)
            .and_then(|records| {
                records.iter().position(|record| {
                    record.used
                        && record.pid == pid
                        && record.address == address
                        && record.requested_len == len
                })
            });
        if let Some(index) = found {
            let record = records[start + index];
            let result = super::mm::sys_munmap(record.backing_base, record.backing_len);
            if result == 0 {
                records[start + index].used = false;
            }
            result
        } else {
            super::mm::sys_munmap(address, len)
        }
    })
}
