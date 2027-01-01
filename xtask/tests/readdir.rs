//! A directory on the kernel's own volume is listed in as many calls as it takes.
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

use syscall::EINVAL;
use vfs::DIRENT_LEN;

const SLOTS: usize = 300;
const FILES: usize = 200;

fn name_of(record: &[u8]) -> String {
    String::from_utf8(record[2..][..record[1].into()].to_vec()).unwrap()
}

/// Lists `dir` with a buffer of `len` bytes until a call gives none, and calls
/// `between` after each one that gave some. Returns the names and how many calls
/// gave some.
fn listed(dir: usize, len: usize, mut between: impl FnMut(usize)) -> (Vec<String>, usize) {
    let mut names = Vec::new();
    let mut cursor = 0;
    for call in 0.. {
        assert!(call <= SLOTS, "the listing has no end");
        let mut out = vec![0xFF; len];
        let (used, next) = vfs::readdir(dir, cursor, &mut out).unwrap();
        assert_eq!(used % DIRENT_LEN, 0);
        assert!(out[used..].iter().all(|&byte| byte == 0xFF));
        if used == 0 {
            assert_eq!(
                vfs::readdir(dir, next, &mut out),
                Ok((0, next)),
                "the end stays"
            );
            return (names, call);
        }
        names.extend(out[..used].chunks(DIRENT_LEN).map(name_of));
        cursor = next;
        between(call);
    }
    unreachable!()
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

#[test]
fn a_listing_goes_on_until_all_of_it_was_given() {
    assert!(vfs::make_volume(SLOTS));
    vfs::finish_restore(true);
    let dir = vfs::mkdir(b"/MANY").unwrap();
    let path = |name: &str| format!("/MANY/{name}").into_bytes();

    // An empty directory ends at once.
    assert_eq!(listed(dir, DIRENT_LEN, |_| ()), (vec![], 0));

    let all: Vec<String> = (0..FILES).map(|index| format!("F{index:03}.TXT")).collect();
    for name in &all {
        vfs::create(&path(name)).unwrap();
    }
    // One record a call, a buffer that is no whole number of them, a buffer whose
    // last call is full to the end, and one call for all.
    for (len, calls) in [
        (DIRENT_LEN, FILES),
        (7 * DIRENT_LEN + 63, FILES.div_ceil(7)),
        (50 * DIRENT_LEN, 4),
        (SLOTS * DIRENT_LEN, 1),
    ] {
        let (names, used) = listed(dir, len, |_| ());
        assert_eq!(used, calls, "{len} bytes");
        assert_eq!(sorted(names), all, "{len} bytes");
    }

    // The root too, which has no slot.
    let mut out = [0; DIRENT_LEN];
    let (mut cursor, mut root) = (0, Vec::new());
    while let (DIRENT_LEN, next) = vfs::readdir_root(cursor, &mut out).unwrap() {
        root.push(name_of(&out));
        cursor = next;
    }
    assert!(root.iter().any(|name| name == "MANY"), "{root:?}");
    assert!(root.iter().all(|name| !name.contains('/')), "{root:?}");

    // What cannot go on says so; it is not an end.
    assert_eq!(vfs::readdir(dir, 0, &mut out[..63]), Err(EINVAL));
    assert_eq!(vfs::readdir(dir, 0, &mut []), Err(EINVAL));
    assert_eq!(vfs::readdir_root(0, &mut []), Err(EINVAL));
    assert_eq!(vfs::readdir(dir, SLOTS as u64 + 1, &mut out), Err(EINVAL));
    assert_eq!(vfs::readdir(dir, u64::MAX, &mut out), Err(EINVAL));
    let file = vfs::lookup(&path(&all[0])).unwrap();
    assert_eq!(vfs::readdir(file, 0, &mut out), Err(EINVAL));

    // What stays is listed once, although others go, come and change their name.
    let (names, _) = listed(dir, 10 * DIRENT_LEN, |call| {
        if call == 0 {
            vfs::unlink(&path(&all[0])).unwrap();
            vfs::unlink(&path(&all[150])).unwrap();
            vfs::rename(&path(&all[1]), &path("OLD.TXT")).unwrap();
            vfs::create(&path("NEW.TXT")).unwrap();
        }
    });
    let stays = |name: &String| ![0, 1, 150].iter().any(|&gone| *name == all[gone]);
    for name in all.iter().filter(|name| stays(name)) {
        assert_eq!(names.iter().filter(|one| *one == name).count(), 1, "{name}");
    }
    assert!(!names.contains(&all[150]) && !names.contains(&"OLD.TXT".to_string()));
}
