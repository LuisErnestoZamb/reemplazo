//! The names and the listing of the program store `/APPS` (issue #42).
//!
//! The kernel finds the programs, in the `apps` boot module or on the system
//! partition, and reads them. Here is what needs neither: which names are
//! valid, their order and the bytes `app_list` returns.

/// Most programs the store holds.
pub const MAX_APPS: usize = 16;
/// Largest program file.
pub const APP_FILE_CAP: usize = 2 * 1024 * 1024;
/// Largest `apps` boot module: the most programs of the largest size, with a
/// ustar header each and up to 10 KiB at the end. It only refuses a wrong
/// range: nothing is set aside for the module, it stays where the loader put it.
pub const ARCHIVE_CAP: usize = MAX_APPS * (APP_FILE_CAP + 512) + 10 * 1024;
/// Longest program name, without `.ELF`: the base of a FAT 8.3 name.
pub const MAX_NAME: usize = 8;
/// A buffer that is always enough for [`Catalog::list`].
pub const LIST_CAP: usize = MAX_APPS * (MAX_NAME + 1);

/// The store's directory, on the disk and in the paths of `spawn_path`.
pub const DIR: &str = "/APPS";

/// Size of that directory on a FAT volume with `programs` files, whose names
/// are all 8.3: an entry of 32 bytes for each, `.` and `..`. `None` when there
/// is nothing to install and so no directory.
pub fn directory_bytes(programs: usize) -> Option<usize> {
    (programs > 0).then_some((2 + programs) * 32)
}

const PREFIX: &[u8] = b"/APPS/";
const SUFFIX: &[u8] = b".ELF";
/// Length of the longest `/APPS/<NAME>.ELF`.
pub const MAX_PATH: usize = PREFIX.len() + MAX_NAME + SUFFIX.len();

/// Does `path` name something inside the store? Then only the store may answer
/// for it, also when the name is not valid.
pub fn in_store(path: &[u8]) -> bool {
    path.starts_with(PREFIX)
}

/// A program's name: 1 to 8 of `A-Z` and `0-9`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    /// Zero after the end, so the derived order is the names' own.
    bytes: [u8; MAX_NAME],
}

impl Name {
    /// `None` when it is not a valid name.
    pub fn new(name: &[u8]) -> Option<Self> {
        let valid = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
        if name.is_empty() || name.len() > MAX_NAME || !name.iter().all(valid) {
            return None;
        }
        let mut bytes = [0; MAX_NAME];
        bytes[..name.len()].copy_from_slice(name);
        Some(Self { bytes })
    }

    /// From `<NAME>.ELF`.
    pub fn from_file(file: &[u8]) -> Option<Self> {
        Self::new(file.strip_suffix(SUFFIX)?)
    }

    /// From `/APPS/<NAME>.ELF`.
    pub fn from_path(path: &[u8]) -> Option<Self> {
        Self::from_file(path.strip_prefix(PREFIX)?)
    }

    /// From the 11 bytes of a FAT directory entry's 8.3 name.
    pub fn from_short(short: &[u8; 11]) -> Option<Self> {
        let (base, extension) = short.split_at(MAX_NAME);
        if extension != &SUFFIX[1..] {
            return None;
        }
        let end = base.iter().rposition(|&b| b != b' ')? + 1;
        Self::new(&base[..end])
    }

    pub fn as_bytes(&self) -> &[u8] {
        let end = self.bytes.iter().position(|&b| b == 0);
        &self.bytes[..end.unwrap_or(MAX_NAME)]
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }

    /// Write `/APPS/<NAME>.ELF` into `out`.
    pub fn path<'a>(&self, out: &'a mut [u8; MAX_PATH]) -> &'a str {
        let mut len = 0;
        for part in [PREFIX, self.as_bytes(), SUFFIX] {
            out[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        }
        core::str::from_utf8(&out[..len]).unwrap_or("")
    }
}

/// Why a program was not taken into the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogError {
    /// There are [`MAX_APPS`] already.
    Full,
    /// Another one has that name.
    Duplicate,
}

/// The programs in the order of their names, with where the kernel finds each.
#[derive(Debug, Clone, Copy)]
pub struct Catalog<T> {
    entries: [Option<(Name, T)>; MAX_APPS],
    len: usize,
}

impl<T: Copy> Catalog<T> {
    pub const EMPTY: Self = Self {
        entries: [None; MAX_APPS],
        len: 0,
    };

    pub fn insert(&mut self, name: Name, place: T) -> Result<(), CatalogError> {
        let at = self.iter().take_while(|(other, _)| *other < name).count();
        if self.iter().nth(at).is_some_and(|(other, _)| other == name) {
            return Err(CatalogError::Duplicate);
        }
        if self.len == MAX_APPS {
            return Err(CatalogError::Full);
        }
        self.entries[at..=self.len].rotate_right(1);
        self.entries[at] = Some((name, place));
        self.len += 1;
        Ok(())
    }

    pub fn iter(&self) -> impl Iterator<Item = (Name, T)> + '_ {
        self.entries[..self.len].iter().flatten().copied()
    }

    pub fn find(&self, name: Name) -> Option<T> {
        self.iter()
            .find(|(other, _)| *other == name)
            .map(|(_, place)| place)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The answer of `app_list`: every name followed by a line feed. `None`,
    /// with `out` untouched, when it does not fit.
    pub fn list(&self, out: &mut [u8]) -> Option<usize> {
        let needed = self.iter().map(|(name, _)| name.as_bytes().len() + 1).sum();
        let mut rest = out.get_mut(..needed)?;
        for (name, _) in self.iter() {
            let (line, after) = rest.split_at_mut(name.as_bytes().len() + 1);
            line[..name.as_bytes().len()].copy_from_slice(name.as_bytes());
            line[name.as_bytes().len()] = b'\n';
            rest = after;
        }
        Some(needed)
    }
}

/// The programs of an `apps` archive. An archive without files is a store
/// without programs. Anything else than `<NAME>.ELF` in it and a program that
/// could never be opened are refused.
pub fn read_archive(archive: &[u8]) -> Result<Catalog<&[u8]>, &'static str> {
    let mut files = [crate::ustar::Entry {
        name: "",
        data: &[],
    }; MAX_APPS];
    let count = crate::ustar::parse(archive, &mut files)?;
    let mut catalog = Catalog::EMPTY;
    for file in &files[..count] {
        let name = Name::from_file(file.name.as_bytes()).ok_or("a file is not <NAME>.ELF")?;
        if file.data.len() > APP_FILE_CAP {
            return Err("a program is larger than the limit");
        }
        catalog
            .insert(name, file.data)
            .map_err(|_| "two programs have the same name")?;
    }
    Ok(catalog)
}
