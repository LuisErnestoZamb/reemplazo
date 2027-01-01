//! `ls` and `cat` of the SSH sessions, on the kernel's own volume.
//!
//! `remote_files.rs` and `vfs.rs` run here as they are. `access` is the kernel's
//! without its processes: the current one is the SSH service. The volume is one
//! static: this file has one test.

extern crate alloc;

#[allow(dead_code)]
#[path = "../../kernel/src/userland/file_memory.rs"]
mod file_memory;
#[allow(dead_code)]
#[path = "kernel_memory/mod.rs"]
mod memory;
// The kernel uses the rest.
#[allow(dead_code)]
#[path = "../../kernel/src/userland/remote_files.rs"]
mod remote_files;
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

// The reading of a file drops its bytes again when no descriptor has it.
mod fs {
    pub fn release_if_unopened(_slot: usize) {}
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

mod access {
    use super::syscall::{EINVAL, ENOENT};
    use super::vfs;
    use mmpolicy::remote::{ROOT, Refused, resolve as place_of};

    pub const NO_PLACE: [u8; vfs::MAX_PATH] = [0; vfs::MAX_PATH];

    pub fn resolve<'a>(path: &[u8], place: &'a mut [u8]) -> Result<&'a [u8], i64> {
        place_of(ROOT, path, place).map_err(|refused| match refused {
            Refused::Outside => ENOENT,
            Refused::Invalid => EINVAL,
        })
    }

    pub fn check(path: &[u8]) -> Result<(), i64> {
        vfs::validate_path(path)
    }

    pub fn check_new(path: &[u8]) -> Result<(), i64> {
        check(path)
    }
}

/// `EXEC_OUT_CAP` of `kernel/src/sshd/ring3.rs`.
const CAP: usize = 4096;

fn run(command: &str) -> (String, u32) {
    let mut out = [0; CAP];
    let (len, status) = remote_files::run(command.as_bytes(), &mut out).expect(command);
    (String::from_utf8(out[..len].to_vec()).unwrap(), status)
}

fn add(path: &str, data: &[u8]) {
    let slot = vfs::create(path.as_bytes()).unwrap();
    assert_eq!(vfs::write(slot, 0, data), data.len());
}

#[test]
fn ls_and_cat_read_the_folder_and_nothing_else() {
    const NOTHING: &str = "no such file or directory (/ is the folder /remote)";
    vfs::finish_restore(true);
    // A system whose disk keeps no files has no folder.
    assert_eq!(run("ls"), (format!("ls: /: {NOTHING}\n"), 1));

    assert!(vfs::make_remote_root());
    assert_eq!(run("ls"), (String::new(), 0));

    add("/remote/A.TXT", b"one\ntwo\n");
    vfs::mkdir(b"/remote/D").unwrap();
    add("/remote/D/B.TXT", b"inside");
    add("/remote/EMPTY", b"");
    for command in ["ls", " ls ", "ls /", "ls /.", "ls /D/.."] {
        assert_eq!(run(command), ("A.TXT\nD/\nEMPTY\n".into(), 0), "{command}");
    }
    assert_eq!(run("ls /D"), ("B.TXT\n".into(), 0));
    assert_eq!(run("cat /A.TXT"), ("one\ntwo\n".into(), 0));
    assert_eq!(run("cat /D/../D/B.TXT"), ("inside".into(), 0));
    assert_eq!(run("cat /EMPTY"), (String::new(), 0));

    // What is there for others, what is not there, and a relative path.
    assert!(vfs::lookup(b"/DOC/README.TXT").is_ok());
    for path in [
        "/..",
        "/../DOC",
        "/../DOC/README.TXT",
        "/D/../../HELLO.TXT",
        "/HELLO.TXT",
        "/remote/A.TXT",
        "/A.TXT/x",
        "/MISSING",
        "A.TXT",
        "../HELLO.TXT",
    ] {
        for name in ["ls", "cat"] {
            let wanted = (format!("{name}: {path}: {NOTHING}\n"), 1);
            assert_eq!(run(&format!("{name} {path}")), wanted);
        }
    }
    for (command, wanted, status) in [
        ("cat /D", "cat: /D: is a directory\n", 1),
        ("cat /", "cat: /: is a directory\n", 1),
        ("ls /A.TXT", "ls: /A.TXT: not a directory\n", 1),
        ("ls /D/", "ls: /D/: not a valid path\n", 1),
        ("cat /A.TXT /D", "cat: /A.TXT /D: not a valid path\n", 1),
        ("cat", "cat: usage: cat <path>\n", 2),
    ] {
        assert_eq!(run(command), (wanted.into(), status), "{command}");
    }
    for command in ["", "lsx", "catalog /A.TXT", "rm /A.TXT", "echo ls"] {
        assert_eq!(remote_files::run(command.as_bytes(), &mut [0; CAP]), None);
    }

    let text = "x".repeat(vfs::FILE_CAP);
    add("/remote/FITS", &text.as_bytes()[..CAP]);
    add("/remote/LARGE", text.as_bytes());
    assert_eq!(run("cat /FITS"), (text[..CAP].into(), 0));
    let (cut, status) = run("cat /LARGE");
    assert_eq!((cut.len(), status), (CAP, 0));
    let kept = cut.strip_suffix("\n[output truncated]\n").unwrap();
    assert!(text.starts_with(kept));

    // A state command keeps its answer as a file: the first save creates it, the
    // next one replaces it, and nothing outside /remote or over a folder is written.
    assert_eq!(remote_files::save(b"/DISKS.TXT", b"one line\n"), Ok(()));
    assert_eq!(run("cat /DISKS.TXT"), ("one line\n".into(), 0));
    assert_eq!(remote_files::save(b"/DISKS.TXT", b"2\n"), Ok(()));
    assert_eq!(run("cat /DISKS.TXT"), ("2\n".into(), 0));
    assert_eq!(remote_files::save(b"/D", b"x"), Err(&b"is a directory"[..]));
    assert!(remote_files::save(b"/../DOC/README.TXT", b"x").is_err());
    assert_eq!(run("cat /DOC/README.TXT").1, 1);
}
