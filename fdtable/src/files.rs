//! Whether there is room in the volume: for a write in a regular file, and for one
//! more file. The errno when there is not.
//!
//! A file has a largest size (`FILE_CAP` of the kernel's `vfs.rs`). A write goes
//! in whole or not at all, so a program never loses the end of it in silence.
//! Each file and directory takes a slot of the volume, which has as many
//! as the disk's partition has room for.

/// The file cannot hold what the call wanted to write, or the volume one more file;
/// nothing was written or made. Not `EPERM`, which is what a pipe without a reader
/// and a path that the program may not use answer (issue #78). The kernel's
/// `syscall.rs` has the same number, and `fs.rs` checks that they agree.
pub const ENOSPC: i64 = -28;

/// Where a write of `len` bytes at `offset` ends, in a file that holds `cap` bytes.
pub fn end_of_write(offset: usize, len: usize, cap: usize) -> Result<usize, i64> {
    match offset.checked_add(len) {
        Some(end) if end <= cap => Ok(end),
        _ => Err(ENOSPC),
    }
}

/// The first free slot for a new file or directory, given whether each one is used.
pub fn free_slot(used: impl IntoIterator<Item = bool>) -> Result<usize, i64> {
    used.into_iter().position(|used| !used).ok_or(ENOSPC)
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

    /// The number is written out here too.
    #[test]
    fn a_new_file_in_a_full_volume_is_enospc_and_not_eperm() {
        assert_eq!(free_slot([true; 32]), Err(-28));
        assert_eq!(free_slot([]), Err(-28));
    }

    #[test]
    fn a_new_file_takes_the_first_free_slot() {
        assert_eq!(free_slot([false, false]), Ok(0));
        assert_eq!(free_slot([true, false, true, false]), Ok(1));
        assert_eq!(free_slot([true, true, false]), Ok(2));
    }

    #[test]
    fn a_write_that_fits_ends_where_it_should() {
        assert_eq!(end_of_write(0, CAP, CAP), Ok(CAP));
        assert_eq!(end_of_write(CAP - 1, 1, CAP), Ok(CAP));
        // Nothing to write always fits, also in a full file.
        assert_eq!(end_of_write(CAP, 0, CAP), Ok(CAP));
    }
}
