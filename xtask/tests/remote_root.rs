//! The folder of the SSH sessions on the kernel's own volume.
//!
//! `kernel/src/userland/vfs.rs` needs nothing of the kernel but the errnos, so it
//! runs here as it is. Its volume is one static: this file has one test.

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

use mmpolicy::remote::{ROOT, resolve};

/// What a session finds at `path`.
fn session(path: &str) -> Result<usize, i64> {
    let mut place = [0; vfs::MAX_PATH];
    let place = resolve(ROOT, path.as_bytes(), &mut place).map_err(|_| syscall::ENOENT)?;
    vfs::lookup(place)
}

fn names(dir: usize) -> Vec<String> {
    let mut out = vec![0; vfs::count() * vfs::DIRENT_LEN];
    let (len, end) = vfs::readdir(dir, 0, &mut out).unwrap();
    assert_eq!(vfs::readdir(dir, end, &mut out[len..]), Ok((0, end)));
    let entry = |entry: &[u8]| String::from_utf8(entry[2..][..entry[1].into()].to_vec()).unwrap();
    out[..len].chunks(vfs::DIRENT_LEN).map(entry).collect()
}

#[test]
fn the_folder_is_made_empty_once_and_shows_nothing_else() {
    vfs::finish_restore(true);
    assert_eq!(vfs::lookup(ROOT), Err(syscall::ENOENT));

    assert!(vfs::make_remote_root());
    let root = vfs::lookup(ROOT).unwrap();
    assert_eq!(vfs::kind(root), Some(vfs::Kind::Dir));
    assert!(names(root).is_empty());
    assert!(vfs::is_dirty(root), "the disk has to get it");

    // The next boots find it, with what is in it, and write nothing.
    let file = vfs::create(b"/remote/A.TXT").unwrap();
    vfs::write(file, 0, b"kept");
    vfs::set_dirty(root, false);
    assert!(vfs::make_remote_root());
    assert_eq!(vfs::lookup(ROOT), Ok(root));
    assert!(!vfs::is_dirty(root));
    assert_eq!(names(root), ["A.TXT"]);
    let mut kept = [0; 8];
    assert_eq!(vfs::read(file, 0, &mut kept), 4);
    assert_eq!(&kept[..4], b"kept");

    // A session finds that, and none of the files that are there for others.
    assert_eq!(session("/"), Ok(root));
    assert_eq!(session("/A.TXT"), Ok(file));
    assert!(vfs::lookup(b"/DOC/README.TXT").is_ok());
    for path in [
        "/DOC",
        "/DOC/README.TXT",
        "/HELLO.TXT",
        "/remote",
        "/remote/A.TXT",
        "/../DOC/README.TXT",
        "/x/../../HELLO.TXT",
        "HELLO.TXT",
    ] {
        assert_eq!(session(path), Err(syscall::ENOENT), "{path}");
    }

    // A file with that name stays, and it is no folder for anybody.
    vfs::unlink(b"/remote/A.TXT").unwrap();
    vfs::rmdir(ROOT).unwrap();
    let file = vfs::create(ROOT).unwrap();
    assert!(!vfs::make_remote_root());
    assert_eq!(vfs::kind(file), Some(vfs::Kind::File));
}
