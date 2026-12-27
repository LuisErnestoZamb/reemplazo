//! A small module is written here byte by byte, and then each test breaks one
//! thing of it.

use driver_load::abi;
use driver_load::module::{Access, FILE_CAP, MEMORY_CAP, Module, PAGE, Refusal};

const CODE: u64 = 0x1000;
const DATA: u64 = 0x2000;
const TABLE: u64 = DATA;
const DYNAMIC: u64 = DATA + 0x40;
/// Where the first page has the rest, after the program headers.
const SYMBOLS: usize = 0x200;
const HASH: usize = 0x280;
const NAMES: usize = 0x2C0;
const RELOCATIONS: usize = 0x300;
/// The data is this long in the file, and longer in memory.
const DATA_LEN: usize = 0x200;
const DATA_MEMORY: usize = 0x3000;

/// Segments: type, flags, offset, address, length in the file and in memory.
type Header = (u32, u32, u64, u64, u64, u64);
type Symbol<'a> = (&'a str, u8, u16, u64);

#[derive(Clone)]
struct Sample {
    headers: Vec<Header>,
    dynamic: Vec<(u64, u64)>,
    symbols: Vec<Symbol<'static>>,
    /// Place, kind, target.
    relocations: Vec<(u64, u64, u64)>,
    table: (u32, u32),
}

impl Sample {
    fn new() -> Self {
        let data = (DATA_LEN as u64, DATA_MEMORY as u64);
        Self {
            headers: vec![
                (1, 4, 0, 0, 0x1000, 0x1000),
                (1, 5, CODE, CODE, 0x100, 0x100),
                (1, 6, DATA, DATA, data.0, data.1),
                (2, 6, DYNAMIC, DYNAMIC, 0, 0),
                (0x6474_E551, 6, 0, 0, 0, 0),
            ],
            dynamic: vec![
                (4, HASH as u64),
                (5, NAMES as u64),
                (10, 0x40),
                (6, SYMBOLS as u64),
                (11, 24),
                (7, RELOCATIONS as u64),
                (8, 0),
                (9, 24),
                (0, 0),
            ],
            symbols: vec![(abi::SYMBOL, 0x11, 3, TABLE)],
            relocations: vec![
                (TABLE + 8, 8, CODE),
                (TABLE + 16, 8, CODE + 0x10),
                (TABLE + 24, 8, CODE + 0x20),
                // In the part that the file does not have.
                (DATA + 0x1008, 8, DATA + 0x10),
            ],
            table: (32, 1),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut file = vec![0u8; DATA as usize + DATA_LEN];
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"\x7fELF\x02\x01\x01");
        put(16, &3u16.to_le_bytes());
        put(18, &62u16.to_le_bytes());
        put(20, &1u32.to_le_bytes());
        put(32, &64u64.to_le_bytes());
        put(52, &64u16.to_le_bytes());
        put(54, &56u16.to_le_bytes());
        put(56, &(self.headers.len() as u16).to_le_bytes());
        for (index, &(kind, flags, offset, address, len, memory)) in self.headers.iter().enumerate()
        {
            let at = 64 + index * 56;
            // The dynamic section is as long as what is in it.
            let len = if kind == 2 {
                self.dynamic.len() as u64 * 16
            } else {
                len
            };
            put(at, &kind.to_le_bytes());
            put(at + 4, &flags.to_le_bytes());
            for (field, value) in [(8, offset), (16, address), (32, len), (40, memory)] {
                put(at + field, &value.to_le_bytes());
            }
        }
        for (index, &(tag, value)) in self.dynamic.iter().enumerate() {
            let len = self.relocations.len() as u64 * 24;
            let value = if (tag, value) == (8, 0) { len } else { value };
            put(DYNAMIC as usize + index * 16, &tag.to_le_bytes());
            put(DYNAMIC as usize + index * 16 + 8, &value.to_le_bytes());
        }
        put(HASH + 4, &(self.symbols.len() as u32 + 1).to_le_bytes());
        let mut name_at = 1;
        for (index, &(name, kind, section, value)) in self.symbols.iter().enumerate() {
            let at = SYMBOLS + 24 * (index + 1);
            put(at, &(name_at as u32).to_le_bytes());
            put(at + 4, &[kind]);
            put(at + 6, &section.to_le_bytes());
            put(at + 8, &value.to_le_bytes());
            put(NAMES + name_at, name.as_bytes());
            name_at += name.len() + 1;
        }
        for (index, &(place, kind, target)) in self.relocations.iter().enumerate() {
            let at = RELOCATIONS + index * 24;
            for (field, value) in [place, kind, target].into_iter().enumerate() {
                put(at + field * 8, &value.to_le_bytes());
            }
        }
        put(CODE as usize, &[0xC3; 0x100]);
        put(TABLE as usize, &self.table.0.to_le_bytes());
        put(TABLE as usize + 4, &self.table.1.to_le_bytes());
        file
    }
}

/// Why a sample is refused after `change`.
fn refused(change: impl FnOnce(&mut Sample)) -> Refusal {
    let mut sample = Sample::new();
    change(&mut sample);
    Module::parse(&sample.bytes()).expect_err("it is accepted")
}

#[test]
fn a_good_module_goes_to_its_place() {
    let file = Sample::new().bytes();
    let module = Module::parse(&file).unwrap();
    assert_eq!(module.memory_len(), 5 * PAGE);
    assert_eq!(module.table_at(), TABLE as usize);
    let access: Vec<_> = (0..6).map(|page| module.access(page)).collect();
    use Access::{Execute, None, Read, Write};
    assert_eq!(access, [Read, Execute, Write, Write, Write, None]);

    let mut memory = vec![0xAA; module.memory_len()];
    let address = 0x1_0040_0000;
    assert!(module.place(&mut memory, address));
    let long = |at: u64| u64::from_le_bytes(memory[at as usize..][..8].try_into().unwrap());
    assert_eq!(long(TABLE + 8), address + CODE);
    assert_eq!(long(TABLE + 24), address + CODE + 0x20);
    assert_eq!(long(DATA + 0x1008), address + DATA + 0x10);
    assert_eq!(memory[CODE as usize], 0xC3);
    // Nothing of what was in that memory before is left.
    assert!(!memory.contains(&0xAA));
    assert!(!module.place(&mut memory[1..], address));
}

#[test]
fn what_is_no_elf_is_refused() {
    assert_eq!(Module::parse(b"").unwrap_err(), Refusal::NotElf);
    assert_eq!(Module::parse(&[0x80; 5000]).unwrap_err(), Refusal::NotElf);
    let file = Sample::new().bytes();
    for (at, value, why) in [
        (0, 0, Refusal::NotElf),
        // 32 bits, big-endian, and for another processor.
        (4, 1, Refusal::NotElf),
        (5, 2, Refusal::NotElf),
        (18, 183, Refusal::NotElf),
        // An ordinary program, at a fixed address.
        (16, 2, Refusal::NotRelocatable),
        (54, 32, Refusal::Malformed),
        (56, 0, Refusal::Unsupported),
        (56, 200, Refusal::Unsupported),
    ] {
        let mut file = file.clone();
        file[at] = value;
        assert_eq!(Module::parse(&file).unwrap_err(), why, "byte {at}");
    }
}

/// No cut file, and no changed byte, makes it panic or write outside.
#[test]
fn a_damaged_file_never_does_harm() {
    let file = Sample::new().bytes();
    for len in 0..file.len() {
        assert!(Module::parse(&file[..len]).is_err(), "{len} bytes");
    }
    let mut memory = vec![0; MEMORY_CAP];
    for at in 0..RELOCATIONS + 0x100 {
        for value in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut file = file.clone();
            file[at] = value;
            if let Ok(module) = Module::parse(&file) {
                assert!(module.place(&mut memory[..module.memory_len()], 1 << 32));
            }
        }
    }
}

#[test]
fn too_big_is_refused() {
    let mut file = Sample::new().bytes();
    file.resize(FILE_CAP, 0);
    assert!(Module::parse(&file).is_ok());
    file.push(0);
    assert_eq!(Module::parse(&file).unwrap_err(), Refusal::TooBig);

    let limit = MEMORY_CAP as u64 - DATA;
    let mut sample = Sample::new();
    sample.headers[2].5 = limit;
    assert!(Module::parse(&sample.bytes()).is_ok());
    assert_eq!(refused(|s| s.headers[2].5 = limit + 1), Refusal::TooBig);
    assert_eq!(refused(|s| s.headers[2].5 = u64::MAX), Refusal::TooBig);
}

#[test]
fn segments_are_apart_and_never_writable_code() {
    assert_eq!(refused(|s| s.headers[1].1 = 7), Refusal::WritableCode);
    assert_eq!(refused(|s| s.headers[1].1 = 3), Refusal::WritableCode);
    // The stack too.
    assert_eq!(refused(|s| s.headers[4].1 = 7), Refusal::WritableCode);
    assert_eq!(refused(|s| s.headers[1].1 = 0), Refusal::Unsupported);
    // Two in one page, out of order, and longer in the file than in memory.
    assert_eq!(refused(|s| s.headers[0].5 = 0x1001), Refusal::Malformed);
    assert_eq!(refused(|s| s.headers.swap(0, 1)), Refusal::Malformed);
    assert_eq!(refused(|s| s.headers[1].4 = 0x101), Refusal::Malformed);
    // Beyond the file.
    assert_eq!(refused(|s| s.headers[2].2 = 0x10_0000), Refusal::Malformed);
    assert_eq!(refused(|s| s.headers[2].2 = u64::MAX), Refusal::Malformed);
}

#[test]
fn what_a_driver_has_no_use_for_is_refused() {
    // An interpreter and thread-local memory.
    for kind in [3, 7, 0x7000_0000] {
        assert_eq!(refused(|s| s.headers[4].0 = kind), Refusal::Unsupported);
    }
    assert_eq!(refused(|s| s.headers[4].0 = 2), Refusal::Malformed);
    assert_eq!(
        refused(|s| {
            s.headers.remove(3);
        }),
        Refusal::Malformed
    );
    // Code to run at start or end, other relocations, and changes to the code.
    for (tag, value) in [
        (12, 0),
        (13, 0),
        (25, 0),
        (17, 0),
        (23, 0),
        (36, 0),
        (22, 0),
        (30, 4),
    ] {
        let why = refused(|s| s.dynamic.insert(0, (tag, value)));
        assert_eq!(why, Refusal::Unsupported, "tag {tag}");
    }
    // Twice the same, no end, and no table of symbols.
    assert_eq!(refused(|s| s.dynamic.insert(0, (4, 1))), Refusal::Malformed);
    assert_eq!(
        refused(|s| {
            s.dynamic.pop();
        }),
        Refusal::Malformed
    );
    assert_eq!(
        refused(|s| {
            s.dynamic.remove(3);
        }),
        Refusal::Malformed
    );
    assert_eq!(refused(|s| s.dynamic[0].1 = 0x9000), Refusal::Malformed);
}

#[test]
fn imports_are_refused() {
    // A library, and a symbol that somebody else would have to bring.
    assert_eq!(refused(|s| s.dynamic.insert(0, (1, 1))), Refusal::Import);
    let import = ("printk", 0x12, 0, 0);
    assert_eq!(refused(|s| s.symbols.push(import)), Refusal::Import);
    assert_eq!(refused(|s| s.symbols[0].2 = 0), Refusal::Import);
}

#[test]
fn it_exports_the_table_and_nothing_else() {
    let other = ("another", 0x12, 2, CODE);
    assert_eq!(refused(|s| s.symbols.push(other)), Refusal::Exports);
    assert_eq!(refused(|s| s.symbols.clear()), Refusal::Exports);
    assert_eq!(
        refused(|s| s.symbols[0].0 = "reemplazo_driver_v2"),
        Refusal::Exports
    );
    assert_eq!(
        refused(|s| s.symbols[0].0 = "reemplazo_driver_v11"),
        Refusal::Exports
    );
    // A function, and a local one.
    assert_eq!(refused(|s| s.symbols[0].1 = 0x12), Refusal::Exports);
    assert_eq!(refused(|s| s.symbols[0].1 = 0x01), Refusal::Exports);
}

#[test]
fn only_relative_relocations() {
    // Absolute, one that names a symbol, and one chosen at run time.
    for kind in [1, 6, 7, 37, 8 | 1 << 32] {
        let why = refused(|s| s.relocations[3].1 = kind);
        assert_eq!(why, Refusal::RelocationKind, "kind {kind}");
    }
    assert_eq!(refused(|s| s.dynamic[6].1 = 25), Refusal::Malformed);
    assert_eq!(refused(|s| s.dynamic[7].1 = 16), Refusal::Malformed);
}

#[test]
fn a_relocation_stays_in_the_modules_data() {
    let end = DATA + DATA_MEMORY as u64;
    let mut sample = Sample::new();
    sample.relocations[3] = (end - 8, 8, end);
    assert!(Module::parse(&sample.bytes()).is_ok());
    // Partly or wholly outside, and into what is only read or run.
    for place in [
        end - 7,
        end,
        u64::MAX,
        u64::MAX - 7,
        1 << 40,
        0x100,
        CODE,
        DATA - 4,
    ] {
        let why = refused(|s| s.relocations[3].0 = place);
        assert_eq!(why, Refusal::RelocationRange, "at {place:#x}");
    }
    // Towards the outside, or the gap after the code.
    for target in [end + 1, u64::MAX, CODE + 0x101] {
        let why = refused(|s| s.relocations[3].2 = target);
        assert_eq!(why, Refusal::RelocationRange, "to {target:#x}");
    }
}

#[test]
fn another_version_or_size_is_refused() {
    for version in [0, 2, u32::MAX] {
        assert_eq!(refused(|s| s.table.1 = version), Refusal::Version);
    }
    for size in [0, 31, 40] {
        assert_eq!(refused(|s| s.table.0 = size), Refusal::TableSize);
    }
    // A later version may well be longer.
    assert_eq!(refused(|s| s.table = (40, 2)), Refusal::Version);
}

#[test]
fn the_tables_functions_are_code_of_the_module() {
    // Missing, in the data, past the code that the file has, twice, crooked.
    assert_eq!(
        refused(|s| {
            s.relocations.remove(1);
        }),
        Refusal::Functions
    );
    assert_eq!(refused(|s| s.relocations[1].2 = DATA), Refusal::Functions);
    assert_eq!(
        refused(|s| s.relocations[1].2 = CODE + 0x100),
        Refusal::Functions
    );
    let again = (TABLE + 8, 8, CODE);
    assert_eq!(refused(|s| s.relocations.push(again)), Refusal::Functions);
    let across = (TABLE + 4, 8, CODE);
    assert_eq!(refused(|s| s.relocations.push(across)), Refusal::Functions);
    // The table itself.
    assert_eq!(refused(|s| s.symbols[0].3 = TABLE + 4), Refusal::Malformed);
    let unread = DATA + DATA_LEN as u64;
    assert_eq!(refused(|s| s.symbols[0].3 = unread), Refusal::Malformed);
}
