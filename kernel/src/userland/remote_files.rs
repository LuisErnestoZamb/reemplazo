//! `ls [path]` and `cat <path>`: the remote commands that read files.
//!
//! They run in the kernel for the SSH service, which is the current process, so a
//! path goes through `access` as in the file system calls: `/` is the folder of the
//! session, and nothing outside it has a name. They only read, except `save`, which keeps
//! the answer of a state command as a file in the folder. A command that fails gives
//! its message alone, which the service sends to the client's stderr.

#![forbid(unsafe_code)]

use mmpolicy::remote::Reply;

use super::syscall::ENOENT;
use super::{access, vfs};

const DONE: u32 = 0;
const FAILED: u32 = 1;
const USAGE: u32 = 2;

/// Run `command` when it is one of these two: the length of the output and the
/// exit status. `None` for every other command.
pub(crate) fn run(command: &[u8], out: &mut [u8]) -> Option<(usize, u32)> {
    let command = command.trim_ascii();
    let end = command.iter().position(|byte| *byte == b' ');
    let (name, path) = command.split_at(end.unwrap_or(command.len()));
    let path = match path.trim_ascii() {
        b"" if name == b"ls" => b"/",
        path => path,
    };
    let mut reply = Reply::new(out);
    let result = match (name, path) {
        (b"ls", path) => list(path, &mut reply),
        (b"cat", b"") => {
            reply.push(b"cat: usage: cat <path>\n");
            return Some((reply.len(), USAGE));
        }
        (b"cat", path) => print(path, &mut reply),
        _ => return None,
    };
    let status = match result {
        Ok(()) => DONE,
        Err(why) => {
            for part in [name, b": ", path, b": ", why, b"\n"] {
                reply.push(part);
            }
            FAILED
        }
    };
    Some((reply.len(), status))
}

/// Keep `text` as the session's file `name`, replacing what it held. For the
/// remote commands that report the state of the machine; the file is written
/// only inside `/remote`, which the session check enforces.
#[inline(never)]
pub(crate) fn save(name: &[u8], text: &[u8]) -> Result<(), &'static [u8]> {
    let mut place = access::NO_PLACE;
    let path = access::resolve(name, &mut place).map_err(|_| &b"not a valid path"[..])?;
    access::check_new(path).map_err(|_| &b"not allowed"[..])?;
    let slot = match vfs::lookup(path) {
        Ok(slot) => slot,
        Err(_) => vfs::create(path).map_err(|_| &b"no free file"[..])?,
    };
    if vfs::kind(slot) != Some(vfs::Kind::File) {
        return Err(b"is a directory");
    }
    vfs::truncate(slot);
    if vfs::write(slot, 0, text) != text.len() {
        return Err(b"no room in /remote");
    }
    Ok(())
}

/// The slot of what the session calls `path`, or why there is none.
#[inline(never)] // its place must not stay on the stack during the command
fn find(path: &[u8]) -> Result<usize, &'static [u8]> {
    let mut place = access::NO_PLACE;
    let found = access::resolve(path, &mut place).and_then(|path| {
        access::check(path)?;
        vfs::lookup(path)
    });
    found.map_err(|errno| match errno {
        ENOENT => &b"no such file or directory (/ is the folder /remote)"[..],
        _ => b"not a valid path",
    })
}

#[inline(never)]
fn list(path: &[u8], reply: &mut Reply) -> Result<(), &'static [u8]> {
    let slot = find(path)?;
    vfs::for_each_child(slot, |kind, name| {
        reply.push(name);
        reply.push(if kind == vfs::Kind::Dir {
            b"/\n"
        } else {
            b"\n"
        });
        !reply.is_cut()
    })
    .map_err(|_| &b"not a directory"[..])
}

#[inline(never)]
fn print(path: &[u8], reply: &mut Reply) -> Result<(), &'static [u8]> {
    let slot = find(path)?;
    if vfs::kind(slot) != Some(vfs::Kind::File) {
        return Err(b"is a directory");
    }
    vfs::ensure(slot).map_err(|_| &b"cannot read the file"[..])?;
    let mut chunk = [0; 256];
    let mut at = 0;
    while !reply.is_cut() {
        let len = vfs::read(slot, at, &mut chunk);
        if len == 0 {
            break;
        }
        reply.push(&chunk[..len]);
        at += len;
    }
    super::fs::release_if_unopened(slot);
    Ok(())
}
