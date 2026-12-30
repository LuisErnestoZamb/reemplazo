//! D5b capability syscalls (45–51).
//!
//! This module is included by `syscall.rs`, keeping the reserved `userland`
//! module surface unchanged while the std-only capability set lands in small
//! increments. Every user buffer is validated before it is touched and every
//! loop is bounded by the ABI's 64 KiB I/O cap.

use super::super::process::decode_pid;
use super::super::slots;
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
pub(in crate::userland) struct AlignedMapping {
    used: bool,
    pid: u32,
    address: u64,
    requested_len: u64,
    backing_base: u64,
    backing_len: u64,
}

/// Those of one process. All zeros is none.
pub(in crate::userland) type AlignedMappings = [AlignedMapping; MAX_ALIGNED_PER_PROC];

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
    let slot = slot as usize;
    let place = |records: &AlignedMappings| records.iter().position(|record| !record.used);
    match slots::with_aligned(slot, |records| records.map(|records| place(records))) {
        None => return super::EPERM,
        Some(None) => return super::ENOMEM,
        Some(Some(_)) => {}
    }
    // Other threads of the process may run meanwhile, so no record is borrowed.
    let base = super::mm::sys_mmap(backing_len);
    if base < 0 {
        return base;
    }
    let base = base as u64;
    let give_back = |errno: i64| {
        let _ = super::mm::sys_munmap(base, backing_len);
        errno
    };
    let Some(aligned) = base.checked_add(align - 1).map(|end| end & !(align - 1)) else {
        return give_back(super::EFAULT);
    };
    let fits = aligned
        .checked_add(len)
        .zip(base.checked_add(backing_len))
        .is_some_and(|(end, backing_end)| end <= backing_end);
    if base == 0 || !fits {
        return give_back(super::EFAULT);
    }
    let recorded = slots::with_aligned(slot, |records| {
        let records = records?;
        let free = place(records)?;
        records[free] = AlignedMapping {
            used: true,
            pid,
            address: aligned,
            requested_len: len,
            backing_base: base,
            backing_len,
        };
        Some(())
    });
    match recorded {
        Some(()) => aligned as i64,
        None => give_back(super::ENOMEM),
    }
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
    slots::with_aligned(slot as usize, |records| {
        let mine = |record: &&mut AlignedMapping| record.used && record.pid == pid;
        let mut records = records.into_iter().flatten().filter(mine);
        // By its own address, or by that of the whole backing. The record goes
        // either way: another mapping may get these addresses next.
        let found = records.find(|record| {
            (record.address, record.requested_len) == (address, len)
                || (record.backing_base, record.backing_len) == (address, len)
        });
        let Some(record) = found else {
            return super::mm::sys_munmap(address, len);
        };
        let result = super::mm::sys_munmap(record.backing_base, record.backing_len);
        if result == 0 {
            record.used = false;
        }
        result
    })
}
