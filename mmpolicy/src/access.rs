//! Which files a program may use: the ones inside its roots.
//!
//! A program starts without any. The desktop gives it the directory of its own
//! files, and another one when the person allows it. The kernel keeps the
//! [`Roots`] of each process and asks them at every path.

/// Most roots of one process.
pub const MAX_ROOTS: usize = 8;
/// Longest root.
pub const ROOT_CAP: usize = 64;
/// Where every program has a directory of its own files.
pub const APP_DIR: &[u8] = b"/APP";

/// Why a root was not added.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// It is no absolute path in its shortest form, or it is too long.
    Invalid,
    /// The process has [`MAX_ROOTS`].
    Full,
}

/// The roots of one process. All zeros is a process without any.
pub struct Roots {
    paths: [[u8; ROOT_CAP]; MAX_ROOTS],
    /// Zero in a free place.
    lens: [u8; MAX_ROOTS],
}

const _: () = assert!(ROOT_CAP <= u8::MAX as usize);

impl Roots {
    pub const EMPTY: Self = Self {
        paths: [[0; ROOT_CAP]; MAX_ROOTS],
        lens: [0; MAX_ROOTS],
    };

    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        let places = self.paths.iter().zip(self.lens);
        places
            .filter(|(_, len)| *len != 0)
            .filter_map(|(path, len)| path.get(..usize::from(len)))
    }

    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// May the process use `path`? A root allows itself and all below it.
    pub fn allows(&self, path: &[u8]) -> bool {
        is_normal(path) && self.iter().any(|root| covers(root, path))
    }

    fn is_root(&self, path: &[u8]) -> bool {
        self.iter().any(|root| root == path)
    }

    /// Add a root. One that is there already stays once.
    pub fn grant(&mut self, root: &[u8]) -> Result<(), Refused> {
        if !is_normal(root) || root.len() > ROOT_CAP {
            return Err(Refused::Invalid);
        }
        if self.is_root(root) {
            return Ok(());
        }
        let free = self.lens.iter().position(|len| *len == 0);
        let at = free.ok_or(Refused::Full)?;
        self.paths[at][..root.len()].copy_from_slice(root);
        self.lens[at] = root.len() as u8;
        Ok(())
    }

    /// Take out exactly this root; `false` when it is not one.
    pub fn revoke(&mut self, root: &[u8]) -> bool {
        let at = (0..MAX_ROOTS).find(|&at| {
            let len = usize::from(self.lens[at]);
            len != 0 && self.paths[at].get(..len) == Some(root)
        });
        if let Some(at) = at {
            self.lens[at] = 0;
        }
        at.is_some()
    }

    pub fn clear(&mut self) {
        self.lens = [0; MAX_ROOTS];
    }
}

/// An absolute path with one way to write it: no empty component (so no slash
/// at the end, and not `/` alone), no `.` nor `..`, and only the bytes that the
/// volume takes.
pub(crate) fn is_normal(path: &[u8]) -> bool {
    let plain = |byte: &u8| byte.is_ascii_graphic() && *byte != b'\\';
    path.strip_prefix(b"/").is_some_and(|rest| {
        rest.iter().all(plain)
            && rest
                .split(|byte| *byte == b'/')
                .all(|part| !matches!(part, b"" | b"." | b".."))
    })
}

/// Is `path` somewhere below `dir`? Not `dir` itself, nor a sibling that starts
/// with the same letters.
pub fn is_below(dir: &[u8], path: &[u8]) -> bool {
    path != dir && covers(dir, path)
}

/// Is `path` the directory `root` or below it?
pub(crate) fn covers(root: &[u8], path: &[u8]) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

/// The directory `/APP/<NAME>` that `path` is inside of.
pub fn app_root(path: &[u8]) -> Option<&[u8]> {
    if !is_normal(path) {
        return None;
    }
    let rest = path.strip_prefix(APP_DIR)?.strip_prefix(b"/")?;
    let name = rest.iter().position(|byte| *byte == b'/')?;
    crate::apps::Name::new(&rest[..name])?;
    path.get(..APP_DIR.len() + 1 + name)
}

/// Is `path` the place of a directory that [`app_root`] can answer? No file may
/// take it.
pub fn is_app_dir(path: &[u8]) -> bool {
    match path.strip_prefix(APP_DIR) {
        Some([]) => true,
        Some([b'/', name @ ..]) => crate::apps::Name::new(name).is_some(),
        _ => false,
    }
}
