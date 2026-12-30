//! D5b capability syscalls (45–51).
//!
//! This module is included by `syscall.rs`, keeping the reserved `userland`
//! module surface unchanged while the std-only capability set lands in small
//! increments. Every user buffer is validated before it is touched and every
//! loop is bounded by the ABI's 64 KiB I/O cap.

use super::userptr;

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

/// `mem_map_aligned(len, align, flags)`: anonymous zero-filled user-RW memory
/// with power-of-two alignment. Only flag value zero exists. It is a mapping like
/// those of `mmap`, at a place that has the alignment, so ordinary
/// `munmap(address, len)` releases it.
pub(super) fn sys_mem_map_aligned(len: u64, align: u64, flags: u64) -> i64 {
    if flags != 0 {
        return super::EINVAL;
    }
    super::mm::sys_mmap(mmpolicy::MappingRequest::aligned(len, align))
}
