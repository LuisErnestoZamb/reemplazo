//! What an SSH session gets: the ports of its service, and one folder that it
//! takes for the whole volume; and the output of its commands.

use crate::access::{covers, is_normal};

/// The folder of the SSH sessions. The kernel makes it empty.
pub const ROOT: &[u8] = b"/remote";

/// May `pid` listen on `port`? Once there is a `service`, the `trusted` ports are
/// for it alone, also while nobody listens on them.
pub fn may_bind(service: Option<u32>, pid: u32, trusted: &[u16], port: u16) -> bool {
    service.is_none_or(|service| service == pid) || !trusted.contains(&port)
}

/// Why a session's path names nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// It leaves the root, or there is no good root. The session is to be told
    /// that nothing has that name.
    Outside,
    /// It has an empty component, or is too long.
    Invalid,
}

/// The place on the volume of what a session calls `path`: `/` is `root`, and the
/// rest is below it. The answer is written to `out`.
///
/// `.` and `..` are taken out by their names alone, which is exact because the
/// volume has no links. A `..` in the root is refused, not ignored. The other
/// rules for the names stay with the volume.
pub fn resolve<'a>(root: &[u8], path: &[u8], out: &'a mut [u8]) -> Result<&'a [u8], Refused> {
    if !is_normal(root) {
        return Err(Refused::Outside);
    }
    let names = path.strip_prefix(b"/").ok_or(Refused::Outside)?;
    let mut len = append(out, 0, root)?;
    if !names.is_empty() {
        for name in names.split(|byte| *byte == b'/') {
            match name {
                b"" => return Err(Refused::Invalid),
                b"." => {}
                b".." if len == root.len() => return Err(Refused::Outside),
                b".." => {
                    let slash = out[..len].iter().rposition(|byte| *byte == b'/');
                    len = slash.ok_or(Refused::Outside)?;
                }
                name => {
                    len = append(out, len, b"/")?;
                    len = append(out, len, name)?;
                }
            }
        }
    }
    let place = &out[..len];
    if covers(root, place) {
        Ok(place)
    } else {
        Err(Refused::Outside)
    }
}

/// Write `part` at `len` and return the new length.
fn append(out: &mut [u8], len: usize, part: &[u8]) -> Result<usize, Refused> {
    let end = len + part.len();
    let free = out.get_mut(len..end).ok_or(Refused::Invalid)?;
    free.copy_from_slice(part);
    Ok(end)
}

/// The end of an output that did not fit.
pub const CUT: &[u8] = b"\n[output truncated]\n";

/// The output of a remote command in a buffer of fixed size. What does not fit is
/// left out, and then the output ends in [`CUT`].
pub struct Reply<'a> {
    out: &'a mut [u8],
    len: usize,
    cut: bool,
}

impl<'a> Reply<'a> {
    pub fn new(out: &'a mut [u8]) -> Self {
        Self {
            out,
            len: 0,
            cut: false,
        }
    }

    pub fn push(&mut self, part: &[u8]) {
        if self.cut {
            return;
        }
        let free = &mut self.out[self.len..];
        let fits = part.len().min(free.len());
        free[..fits].copy_from_slice(&part[..fits]);
        self.len += fits;
        if fits < part.len() {
            // The buffer is full: the mark takes the place of its last bytes.
            self.cut = true;
            let mark = CUT.len().min(self.len);
            self.out[self.len - mark..].copy_from_slice(&CUT[..mark]);
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Was something left out?
    pub fn is_cut(&self) -> bool {
        self.cut
    }
}
