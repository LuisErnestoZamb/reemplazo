//! Whether a write fits in a regular file, and the errno when it does not.
//!
//! A file has a largest size (`FILE_CAP` of the kernel's `vfs.rs`). A write goes
//! in whole or not at all, so a program never loses the end of it in silence.

/// The file cannot hold what the call wanted to write; nothing was written. Not
/// `EPERM`, which is what a pipe without a reader answers (issue #78). The kernel's
/// `syscall.rs` has the same number, and `fs.rs` checks that they agree.
pub const ENOSPC: i64 = -28;

/// Where a write of `len` bytes at `offset` ends, in a file that holds `cap` bytes.
pub fn end_of_write(offset: usize, len: usize, cap: usize) -> Result<usize, i64> {
    match offset.checked_add(len) {
        Some(end) if end <= cap => Ok(end),
        _ => Err(ENOSPC),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: usize = 32 * 1024;

    /// The number is written out: with `ENOSPC` changed to `EPERM` (-13) this fails.
    #[test]
    fn a_write_into_a_full_file_is_enospc_and_not_eperm() {
        for (offset, len) in [(CAP, 1), (CAP - 1, 2), (0, CAP + 1), (usize::MAX, 1)] {
            assert_eq!(end_of_write(offset, len, CAP), Err(-28), "{offset} {len}");
        }
    }

    #[test]
    fn a_write_that_fits_ends_where_it_should() {
        assert_eq!(end_of_write(0, CAP, CAP), Ok(CAP));
        assert_eq!(end_of_write(CAP - 1, 1, CAP), Ok(CAP));
        // Nothing to write always fits, also in a full file.
        assert_eq!(end_of_write(CAP, 0, CAP), Ok(CAP));
    }
}
