//! A new file or directory on the kernel's own volume when it has no free slot.
//!
//! `vfs.rs` runs here as it is. Its volume is one static: this file has one test.

// The kernel uses the rest.
#[allow(dead_code)]
#[path = "../../kernel/src/userland/vfs.rs"]
mod vfs;

#[allow(dead_code)]
mod syscall {
    pub const EINVAL: i64 = -1;
    pub const EPERM: i64 = -13;
    pub const ENOENT: i64 = -14;
    pub const EEXIST: i64 = -17;
    pub const ENOTDIR: i64 = -20;
    pub const ENOTEMPTY: i64 = -39;
}

/// Written out: `EPERM` is for what the program may not do.
const ENOSPC: i64 = -28;

#[test]
fn a_full_volume_is_enospc_and_a_refused_path_is_still_eperm() {
    vfs::finish_restore(true);
    let path = |index: usize| format!("/F{index}.TXT");
    let mut count = 0;
    let refused = loop {
        match vfs::create(path(count).as_bytes()) {
            Ok(_) => count += 1,
            Err(errno) => break errno,
        }
        assert!(count <= vfs::MAX_FILES);
    };
    assert_eq!(refused, ENOSPC);
    assert!(count > 1);
    assert!((0..vfs::MAX_FILES).all(vfs::is_used));
    assert_eq!(vfs::mkdir(b"/MORE"), Err(ENOSPC));
    assert_eq!(
        vfs::lookup(path(count).as_bytes()),
        Err(syscall::ENOENT),
        "the refused file is not there"
    );

    // Full or not, these are no want of room.
    assert_eq!(vfs::create(b"/F0.TXT/A.TXT"), Err(syscall::EPERM));
    assert_eq!(vfs::create(b"/../A.TXT"), Err(syscall::EPERM));
    assert_eq!(vfs::create(b"/NONE/A.TXT"), Err(syscall::ENOENT));

    // One that goes makes room for one.
    vfs::unlink(b"/F0.TXT").unwrap();
    vfs::create(b"/A.TXT").unwrap();
    assert_eq!(vfs::create(b"/B.TXT"), Err(ENOSPC));
}
