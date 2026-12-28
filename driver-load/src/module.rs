//! Whether a module may be loaded, and what goes where. All of it is decided
//! here, before one byte of the module is in executable memory.
//!
//! A module is a position-independent ELF64 with relative relocations only and
//! no imports, and it exports one symbol, [`abi::SYMBOL`]. Whatever this file
//! does not know is refused: a loader that skips something it does not
//! understand starts a driver that is not what its author built.

use crate::abi;

/// Largest module, as a file.
pub const FILE_CAP: usize = 4 << 20;
/// Largest module in memory, from its first page to its last.
pub const MEMORY_CAP: usize = 8 << 20;
pub const PAGE: usize = 4096;
const MAX_HEADERS: usize = 16;
const MAX_SEGMENTS: usize = 8;

/// `size_of::<abi::Driver>()`, and where its functions are in it.
const TABLE: usize = size_of::<abi::Driver>();
const FUNCTIONS: [usize; 3] = [
    core::mem::offset_of!(abi::Driver, start),
    core::mem::offset_of!(abi::Driver, stop),
    core::mem::offset_of!(abi::Driver, event),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Larger than [`FILE_CAP`], or than [`MEMORY_CAP`] once loaded.
    TooBig,
    /// Not a little-endian ELF64 for x86-64.
    NotElf,
    /// Not position-independent.
    NotRelocatable,
    /// A header or a table that is cut, crooked or outside the file.
    Malformed,
    /// Something in the ELF that a driver has no use for.
    Unsupported,
    /// Memory to be both written and executed.
    WritableCode,
    /// It needs a library or a symbol from elsewhere.
    Import,
    /// Not exactly the one symbol that a driver exports.
    Exports,
    /// Another kind than relative.
    RelocationKind,
    /// It changes, or points to, something that is not the module's data.
    RelocationRange,
    /// The table is not one of this version of the interface.
    Version,
    /// The table's size is not that version's.
    TableSize,
    /// The table's functions are not in the module's code.
    Functions,
}

type Result<T> = core::result::Result<T, Refusal>;

/// What may be done with a page of the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Between two segments.
    None,
    Read,
    Write,
    Execute,
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    at: usize,
    file_at: usize,
    file_len: usize,
    len: usize,
    access: Access,
}

impl Segment {
    const EMPTY: Self = Self {
        at: 0,
        file_at: 0,
        file_len: 0,
        len: 0,
        access: Access::None,
    };

    fn holds(&self, at: usize, len: usize) -> bool {
        inside(at, len, self.at, self.len)
    }

    fn pages(&self) -> core::ops::Range<usize> {
        self.at / PAGE..(self.at + self.len).div_ceil(PAGE)
    }
}

/// Is `[at, at + len)` within `[start, start + room)`?
fn inside(at: usize, len: usize, start: usize, room: usize) -> bool {
    at.checked_sub(start)
        .and_then(|skipped| skipped.checked_add(len))
        .is_some_and(|end| end <= room)
}

/// A piece of the file that is known to be in it.
#[derive(Clone, Copy, Debug)]
struct Piece<'a>(&'a [u8]);

impl<'a> Piece<'a> {
    fn array<const N: usize>(&self, at: usize) -> Result<[u8; N]> {
        let rest = self.0.get(at..).ok_or(Refusal::Malformed)?;
        rest.first_chunk().copied().ok_or(Refusal::Malformed)
    }

    fn half(&self, at: usize) -> Result<u16> {
        self.array(at).map(u16::from_le_bytes)
    }

    fn word(&self, at: usize) -> Result<u32> {
        self.array(at).map(u32::from_le_bytes)
    }

    fn long(&self, at: usize) -> Result<u64> {
        self.array(at).map(u64::from_le_bytes)
    }

    /// A number that is a place or a length.
    fn size(&self, at: usize) -> Result<usize> {
        usize::try_from(self.long(at)?).map_err(|_| Refusal::Malformed)
    }

    fn part(&self, at: usize, len: usize) -> Result<Piece<'a>> {
        let end = at.checked_add(len).ok_or(Refusal::Malformed)?;
        self.0.get(at..end).map(Piece).ok_or(Refusal::Malformed)
    }
}

/// A module that may be loaded.
#[derive(Debug)]
pub struct Module<'a> {
    file: Piece<'a>,
    segments: [Segment; MAX_SEGMENTS],
    segment_count: usize,
    memory_len: usize,
    relocations: Piece<'a>,
    table_at: usize,
}

const RELOCATION: usize = 24;
const SYMBOL: usize = 24;

impl<'a> Module<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self> {
        if file.len() > FILE_CAP {
            return Err(Refusal::TooBig);
        }
        let mut module = Module {
            file: Piece(file),
            segments: [Segment::EMPTY; MAX_SEGMENTS],
            segment_count: 0,
            memory_len: 0,
            relocations: Piece(&[]),
            table_at: 0,
        };
        let dynamic = module.read_headers()?;
        let dynamic = module.read_dynamic(dynamic)?;
        module.relocations = dynamic.relocations;
        for relocation in module.relocations() {
            let (at, target) = relocation?;
            module.check_relocation(at, target)?;
        }
        module.table_at = module.find_table(&dynamic)?;
        module.check_table()?;
        Ok(module)
    }

    /// Memory for the module, in whole pages.
    pub fn memory_len(&self) -> usize {
        self.memory_len
    }

    /// Where the [`abi::Driver`] is in that memory.
    pub fn table_at(&self) -> usize {
        self.table_at
    }

    /// What may be done with page `index` once the module is in its place.
    pub fn access(&self, index: usize) -> Access {
        let segment = self.segments().iter().find(|s| s.pages().contains(&index));
        segment.map_or(Access::None, |segment| segment.access)
    }

    /// Write the module into `memory`, which has [`Self::memory_len`] bytes and
    /// will be at `address`. `false` when it is of another length.
    pub fn place(&self, memory: &mut [u8], address: u64) -> bool {
        if memory.len() != self.memory_len {
            return false;
        }
        memory.fill(0);
        for segment in self.segments() {
            let from = segment.file_at..segment.file_at + segment.file_len;
            let to = segment.at..segment.at + segment.file_len;
            let (Some(to), Some(from)) = (memory.get_mut(to), self.file.0.get(from)) else {
                return false;
            };
            to.copy_from_slice(from);
        }
        for relocation in self.relocations() {
            let Ok((at, target)) = relocation else {
                return false;
            };
            let Some(place) = memory.get_mut(at..at + 8) else {
                return false;
            };
            place.copy_from_slice(&address.wrapping_add(target as u64).to_le_bytes());
        }
        true
    }

    fn segments(&self) -> &[Segment] {
        &self.segments[..self.segment_count]
    }

    /// The file and program headers. The dynamic section's place comes back.
    fn read_headers(&mut self) -> Result<Piece<'a>> {
        const DYNAMIC_FILE: u16 = 3;
        const X86_64: u16 = 62;
        const HEADER: usize = 56;
        const LOAD: u32 = 1;
        const DYNAMIC: u32 = 2;
        /// Notes, the headers themselves, the frames of an unwinder, and what
        /// a linker would make read-only after relocating.
        const HARMLESS: [u32; 5] = [0, 4, 6, 0x6474_E550, 0x6474_E552];
        const STACK: u32 = 0x6474_E551;

        let file = self.file;
        // 64 bits, little-endian, version 1. The ABI's two bytes are not used.
        if file.0.get(..7) != Some(b"\x7fELF\x02\x01\x01") || file.0.len() < 64 {
            return Err(Refusal::NotElf);
        }
        if file.half(18)? != X86_64 || file.word(20)? != 1 {
            return Err(Refusal::NotElf);
        }
        if file.half(16)? != DYNAMIC_FILE {
            return Err(Refusal::NotRelocatable);
        }
        let count = usize::from(file.half(56)?);
        if file.half(52)? != 64 || file.half(54)? != HEADER as u16 {
            return Err(Refusal::Malformed);
        }
        if !(1..=MAX_HEADERS).contains(&count) {
            return Err(Refusal::Unsupported);
        }
        let headers = file.part(file.size(32)?, count * HEADER)?;
        let mut dynamic = None;
        for index in 0..count {
            let header = headers.part(index * HEADER, HEADER)?;
            let flags = header.word(4)?;
            match header.word(0)? {
                LOAD => self.add_segment(header, flags)?,
                DYNAMIC => {
                    let place = (header.size(16)?, header.size(32)?);
                    if dynamic.replace(place).is_some() {
                        return Err(Refusal::Malformed);
                    }
                }
                STACK if flags & 1 != 0 => return Err(Refusal::WritableCode),
                STACK => {}
                kind if HARMLESS.contains(&kind) => {}
                _ => return Err(Refusal::Unsupported),
            }
        }
        let last = self.segments().last().ok_or(Refusal::Malformed)?;
        self.memory_len = last.pages().end * PAGE;
        let (at, len) = dynamic.ok_or(Refusal::Malformed)?;
        self.loaded(at, len)
    }

    fn add_segment(&mut self, header: Piece<'a>, flags: u32) -> Result<()> {
        const EXECUTE: u32 = 1;
        const WRITE: u32 = 2;
        const READ: u32 = 4;
        let segment = Segment {
            at: header.size(16)?,
            file_at: header.size(8)?,
            file_len: header.size(32)?,
            len: header.size(40)?,
            access: match flags {
                READ => Access::Read,
                flags if flags == READ | WRITE => Access::Write,
                flags if flags == READ | EXECUTE => Access::Execute,
                flags if flags & (WRITE | EXECUTE) == WRITE | EXECUTE => {
                    return Err(Refusal::WritableCode);
                }
                _ => return Err(Refusal::Unsupported),
            },
        };
        if segment.len == 0 || segment.file_len > segment.len {
            return Err(Refusal::Malformed);
        }
        self.file.part(segment.file_at, segment.file_len)?;
        let end = segment.at.checked_add(segment.len);
        if end.is_none_or(|end| end > MEMORY_CAP) {
            return Err(Refusal::TooBig);
        }
        // In order, and no page of two segments: it would need the rights of
        // both.
        let free_from = self.segments().last().map_or(0, |last| last.pages().end);
        if segment.pages().start < free_from {
            return Err(Refusal::Malformed);
        }
        let place = self.segments.get_mut(self.segment_count);
        *place.ok_or(Refusal::Unsupported)? = segment;
        self.segment_count += 1;
        Ok(())
    }

    /// `[at, at + len)` of the module's memory, as far as the file has it.
    fn loaded(&self, at: usize, len: usize) -> Result<Piece<'a>> {
        let holds = |s: &&Segment| inside(at, len, s.at, s.file_len);
        let segment = self.segments().iter().find(holds);
        let segment = segment.ok_or(Refusal::Malformed)?;
        self.file.part(segment.file_at + (at - segment.at), len)
    }

    fn read_dynamic(&self, section: Piece<'a>) -> Result<Dynamic<'a>> {
        let mut found = Found::default();
        let (entries, rest) = section.0.as_chunks::<16>();
        if !rest.is_empty() {
            return Err(Refusal::Malformed);
        }
        let mut ended = false;
        for entry in entries {
            let entry = Piece(entry);
            let (tag, value) = (entry.long(0)?, entry.long(8)?);
            if tag == 0 {
                ended = true;
                break;
            }
            found.note(tag, value)?;
        }
        if !ended {
            return Err(Refusal::Malformed);
        }
        let need = |value: Option<u64>| {
            let value = value.ok_or(Refusal::Malformed)?;
            usize::try_from(value).map_err(|_| Refusal::Malformed)
        };
        let is = |value: Option<u64>, size: usize| match value {
            Some(value) if value == size as u64 => Ok(()),
            _ => Err(Refusal::Malformed),
        };

        is(found.symbol_size, SYMBOL)?;
        // The only place that says how many symbols there are: its second word.
        let count = self.loaded(need(found.hash)?, 8)?.word(4)? as usize;
        let len = count.checked_mul(SYMBOL).ok_or(Refusal::Malformed)?;
        let symbols = self.loaded(need(found.symbols)?, len)?;
        let names = self.loaded(need(found.names)?, need(found.names_len)?)?;
        let relocations = match (found.relocations, found.relocations_len) {
            (None, None) => Piece(&[]),
            (at, len) => {
                is(found.relocation_size, RELOCATION)?;
                self.loaded(need(at)?, need(len)?)?
            }
        };
        if !relocations.0.len().is_multiple_of(RELOCATION) {
            return Err(Refusal::Malformed);
        }
        Ok(Dynamic {
            symbols,
            names,
            relocations,
        })
    }

    /// What each relocation changes, and what it makes it point to.
    fn relocations(&self) -> impl Iterator<Item = Result<(usize, usize)>> + use<'a> {
        const RELATIVE: u64 = 8;
        let (entries, _) = self.relocations.0.as_chunks::<RELOCATION>();
        entries.iter().map(|entry| {
            let entry = Piece(entry);
            // The upper half names a symbol, and a relative one has none.
            if entry.long(8)? != RELATIVE {
                return Err(Refusal::RelocationKind);
            }
            let number = |at| entry.size(at).map_err(|_| Refusal::RelocationRange);
            Ok((number(0)?, number(16)?))
        })
    }

    /// It changes data, and points into the module. One past the end of a
    /// segment is where a slice's end may point.
    fn check_relocation(&self, at: usize, target: usize) -> Result<()> {
        let mut segments = self.segments().iter();
        let changes_data = segments.any(|s| s.access == Access::Write && s.holds(at, 8));
        let points_inside = self.segments().iter().any(|s| s.holds(target, 0));
        (changes_data && points_inside)
            .then_some(())
            .ok_or(Refusal::RelocationRange)
    }

    /// The one symbol, and nothing imported.
    fn find_table(&self, dynamic: &Dynamic<'a>) -> Result<usize> {
        const GLOBAL_OBJECT: u8 = 1 << 4 | 1;
        let (symbols, _) = dynamic.symbols.0.as_chunks::<SYMBOL>();
        // The first one is always empty.
        let (first, symbols) = symbols.split_first().ok_or(Refusal::Malformed)?;
        if first.iter().any(|&byte| byte != 0) {
            return Err(Refusal::Malformed);
        }
        if symbols.iter().any(|symbol| symbol[6..8] == [0, 0]) {
            return Err(Refusal::Import);
        }
        let [symbol] = symbols else {
            return Err(Refusal::Exports);
        };
        let symbol = Piece(symbol);
        let name = dynamic.names.0.get(symbol.word(0)? as usize..);
        let name = name.and_then(|rest| rest.split(|&byte| byte == 0).next());
        let [kind] = symbol.array(4)?;
        if name != Some(abi::SYMBOL.as_bytes()) || kind != GLOBAL_OBJECT {
            return Err(Refusal::Exports);
        }
        let at = symbol.size(8)?;
        if !at.is_multiple_of(align_of::<abi::Driver>()) {
            return Err(Refusal::Malformed);
        }
        Ok(at)
    }

    fn check_table(&self) -> Result<()> {
        let table = self.loaded(self.table_at, TABLE)?;
        // Another version may have another size, so this comes first.
        if table.word(core::mem::offset_of!(abi::Driver, version))? != abi::VERSION {
            return Err(Refusal::Version);
        }
        if table.word(core::mem::offset_of!(abi::Driver, size))? != TABLE as u32 {
            return Err(Refusal::TableSize);
        }
        let mut functions = 0;
        for relocation in self.relocations() {
            let (at, target) = relocation?;
            if !(self.table_at < at + 8 && at < self.table_at + TABLE) {
                continue;
            }
            let is_function = FUNCTIONS.iter().position(|f| self.table_at + f == at);
            let bit = 1 << is_function.ok_or(Refusal::Functions)?;
            let mut segments = self.segments().iter();
            let is_code = segments
                .any(|s| s.access == Access::Execute && inside(target, 1, s.at, s.file_len));
            if !is_code || functions & bit != 0 {
                return Err(Refusal::Functions);
            }
            functions |= bit;
        }
        (functions == (1 << FUNCTIONS.len()) - 1)
            .then_some(())
            .ok_or(Refusal::Functions)
    }
}

struct Dynamic<'a> {
    symbols: Piece<'a>,
    names: Piece<'a>,
    relocations: Piece<'a>,
}

/// The entries of the dynamic section that matter.
#[derive(Default)]
struct Found {
    hash: Option<u64>,
    names: Option<u64>,
    names_len: Option<u64>,
    symbols: Option<u64>,
    symbol_size: Option<u64>,
    relocations: Option<u64>,
    relocations_len: Option<u64>,
    relocation_size: Option<u64>,
}

impl Found {
    fn note(&mut self, tag: u64, value: u64) -> Result<()> {
        const NEEDED: u64 = 1;
        const TEXT_RELOCATIONS: u64 = 1 << 2;
        const STATIC_TLS: u64 = 1 << 4;
        /// `DF_1_NOW` and `DF_1_PIE`.
        const FLAGS_1: u64 = 1 | 1 << 27;
        let place = match tag {
            NEEDED => return Err(Refusal::Import),
            4 => &mut self.hash,
            5 => &mut self.names,
            6 => &mut self.symbols,
            7 => &mut self.relocations,
            8 => &mut self.relocations_len,
            9 => &mut self.relocation_size,
            10 => &mut self.names_len,
            11 => &mut self.symbol_size,
            // A debugger's, "bind now", the other hash table, and how many of
            // the relocations are relative: all of them have to be.
            21 | 24 | 0x6FFF_FEF5 | 0x6FFF_FFF9 => return Ok(()),
            30 if value & (TEXT_RELOCATIONS | STATIC_TLS) == 0 => return Ok(()),
            0x6FFF_FFFB if value & !FLAGS_1 == 0 => return Ok(()),
            _ => return Err(Refusal::Unsupported),
        };
        match place.replace(value) {
            None => Ok(()),
            Some(_) => Err(Refusal::Malformed),
        }
    }
}
