//! A new file or directory on the kernel's own volume when it has no free slot.
//!
//! `vfs.rs` runs here as it is. Its volume is one static: this file has one test.

extern crate alloc;

#[allow(dead_code)]
#[path = "../../kernel/src/userland/file_memory.rs"]
mod file_memory;
#[allow(dead_code)]
#[path = "kernel_memory/mod.rs"]
mod memory;
// The kernel uses the rest.
#[allow(dead_code)]
#[path = "../../kernel/src/userland/vfs.rs"]
mod vfs;

// The kernel's storage module, as far as the volume needs it: nothing is on a
// disk in these tests, so a file that is not in memory cannot be loaded.
mod storage {
    pub fn load(_slot: usize) -> Result<(), i64> {
        Err(-11) // EAGAIN
    }
}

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
    // More than the 32 there were, and not a power of two.
    const SLOTS: usize = 865;
    assert!(vfs::make_volume(SLOTS));
    assert!(!vfs::make_volume(SLOTS), "there is one already");
    assert_eq!(vfs::count(), SLOTS);
    vfs::finish_restore(true);
    let path = |index: usize| format!("/F{index}.TXT");
    let mut count = 0;
    let refused = loop {
        match vfs::create(path(count).as_bytes()) {
            Ok(_) => count += 1,
            Err(errno) => break errno,
        }
        assert!(count <= SLOTS);
    };
    assert_eq!(refused, ENOSPC);
    assert!(count > 1);
    assert!((0..SLOTS).all(vfs::is_used));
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

    // All of them are listed, and a full volume has an end too.
    let mut names = vec![0xFF; SLOTS * vfs::DIRENT_LEN];
    let (root, end) = vfs::readdir_root(0, &mut names).unwrap();
    assert!(root / vfs::DIRENT_LEN > 800);
    assert_eq!(vfs::readdir_root(end, &mut names), Ok((0, end)));

    bytes_take_memory_only_while_a_file_has_them();
}

fn bytes_take_memory_only_while_a_file_has_them() {
    let slot = vfs::lookup(b"/A.TXT").unwrap();
    let before = file_memory::held();
    memory::limit(3);
    let data: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8 + 1).collect();
    let mut out = vec![0xFF; vfs::FILE_CAP];
    // Over a page's end, and with the first page never written.
    assert_eq!(vfs::write(slot, 5000, &data[..5000]), 5000);
    assert_eq!(file_memory::held(), before + 2);
    assert_eq!(vfs::read(slot, 0, &mut out), 10_000);
    assert!(out[..5000].iter().all(|&byte| byte == 0));
    assert_eq!(out[5000..10_000], data[..5000]);

    // Without memory for all of it, nothing changes.
    assert_eq!(vfs::write(slot, 0, &vec![9; vfs::FILE_CAP]), 0);
    assert_eq!(vfs::size(slot), 10_000);
    let mut again = vec![0xFF; 10_000];
    assert_eq!(vfs::read(slot, 0, &mut again), 10_000);
    // Except that a page it got for that stays until the file is cut.
    assert!(again[4096..] == out[4096..10_000]);

    // What is cut does not come back, and its memory does.
    vfs::set_len(slot, 5001).unwrap();
    vfs::set_len(slot, 10_000).unwrap();
    assert_eq!(vfs::read(slot, 0, &mut out), 10_000);
    assert_eq!(out[5000], data[0]);
    assert!(out[5001..10_000].iter().all(|&byte| byte == 0));
    vfs::truncate(slot);
    assert_eq!(file_memory::held(), before);
    assert_eq!(memory::available_for_programs(), 3);
    assert_eq!(vfs::write(slot, 0, &data[..1]), 1);
    vfs::unlink(b"/A.TXT").unwrap();
    assert_eq!(file_memory::held(), before);

    // A file that the disk has: its size comes back, its bytes take no memory
    // until they are loaded, and they leave again while the disk has them.
    memory::limit(3);
    let before = file_memory::held();
    assert_eq!(
        vfs::restore_lazy(slot, vfs::Kind::File, b"/BIG", 10_000),
        Ok(())
    );
    assert_eq!(file_memory::held(), before);
    assert!(!vfs::is_resident(slot));
    assert_eq!(vfs::size(slot), 10_000);
    assert_eq!(vfs::read(slot, 0, &mut out), 0);
    assert_eq!(vfs::fill(slot, &data), Ok(()));
    assert!(vfs::is_resident(slot));
    assert_eq!(vfs::read(slot, 0, &mut out), 10_000);
    assert_eq!(out[..10_000], data[..]);
    // Changed since the disk has it: it stays in memory.
    assert_eq!(vfs::write(slot, 0, &data[..1]), 1);
    vfs::evict(slot);
    assert!(vfs::is_resident(slot));
    vfs::set_dirty(slot, false);
    vfs::set_backed(slot, true);
    vfs::evict(slot);
    assert!(!vfs::is_resident(slot));
    assert_eq!(file_memory::held(), before);
    // Without memory for the bytes, they stay on the disk.
    memory::limit(1);
    assert_eq!(vfs::fill(slot, &data), Err(ENOSPC));
    assert!(!vfs::is_resident(slot));
    assert!(vfs::restore_lazy(slot, vfs::Kind::File, b"/TOO", vfs::FILE_CAP + 1).is_err());
}
