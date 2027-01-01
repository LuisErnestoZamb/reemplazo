//! The program store's names, listing and archive (issue #42).

use mmpolicy::apps::{
    APP_FILE_CAP, Catalog, CatalogError, LIST_CAP, MAX_APPS, MAX_PATH, Name, in_store, read_archive,
};
use mmpolicy::ustar::{self, Entry};

fn name(text: &str) -> Name {
    Name::new(text.as_bytes()).expect(text)
}

/// A ustar header made here from the format's description, not with the code
/// that builds the real archives.
fn header(name: &[u8], size: usize, kind: u8) -> [u8; 512] {
    let mut raw = [0u8; 512];
    raw[..name.len()].copy_from_slice(name);
    raw[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    raw[156] = kind;
    raw[257..263].copy_from_slice(b"ustar\0");
    raw[263..265].copy_from_slice(b"00");
    seal(&mut raw);
    raw
}

fn seal(raw: &mut [u8]) {
    raw[148..156].fill(b' ');
    let sum: u32 = raw.iter().map(|&b| u32::from(b)).sum();
    raw[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
    raw[154] = 0;
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        out.extend(header(name.as_bytes(), data.len(), b'0'));
        out.extend(*data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn a_name_is_one_to_eight_capitals_and_digits() {
    for good in ["A", "7", "DRIVERS", "ABCDEFGH", "TEST2"] {
        assert_eq!(name(good).as_str(), good);
    }
    for bad in [
        "",
        "ABCDEFGHI",
        "drivers",
        "A B",
        "A.B",
        "A/B",
        "Ñ",
        "A\0",
        "A_B",
    ] {
        assert_eq!(Name::new(bad.as_bytes()), None, "{bad:?}");
    }
}

#[test]
fn only_the_exact_path_form_names_a_program() {
    assert_eq!(Name::from_path(b"/APPS/DRIVERS.ELF"), Some(name("DRIVERS")));
    for bad in [
        "/APPS/",
        "/APPS/.ELF",
        "/APPS/DRIVERS",
        "/APPS/DRIVERS.elf",
        "/APPS/drivers.ELF",
        "/APPS/X/Y.ELF",
        "/APPS/../CHILD.ELF",
        "/APPS/A.ELF.ELF",
        "/apps/DRIVERS.ELF",
        "/DRIVERS.ELF",
        "APPS/DRIVERS.ELF",
    ] {
        assert_eq!(Name::from_path(bad.as_bytes()), None, "{bad}");
    }
}

#[test]
fn everything_below_the_directory_belongs_to_the_store() {
    for inside in ["/APPS/A.ELF", "/APPS/a.elf", "/APPS/X/Y"] {
        assert!(in_store(inside.as_bytes()), "{inside}");
    }
    for outside in ["/APPS", "/APPSX/A.ELF", "/CHILD.ELF", "/DOC/APPS/A.ELF"] {
        assert!(!in_store(outside.as_bytes()), "{outside}");
    }
}

#[test]
fn a_directory_entry_gives_the_same_name_as_the_path() {
    assert_eq!(Name::from_short(b"DRIVERS ELF"), Some(name("DRIVERS")));
    assert_eq!(Name::from_short(b"ABCDEFGHELF"), Some(name("ABCDEFGH")));
    for bad in [
        b"DRIVERS TXT",
        b"        ELF",
        b"A B     ELF",
        b".       ELF",
    ] {
        assert_eq!(Name::from_short(bad), None);
    }
}

#[test]
fn a_path_is_written_back_as_it_was_read() {
    for text in ["A", "ABCDEFGH"] {
        let mut out = [0; MAX_PATH];
        let path = name(text).path(&mut out);
        assert_eq!(path, format!("/APPS/{text}.ELF"));
        assert_eq!(Name::from_path(path.as_bytes()), Some(name(text)));
    }
}

#[test]
fn the_list_is_sorted_and_never_partial() {
    let mut catalog = Catalog::EMPTY;
    assert_eq!(catalog.list(&mut []), Some(0));
    for (place, text) in ["TESTAPP", "B", "DRIVERS", "AB", "A"].iter().enumerate() {
        catalog.insert(name(text), place).unwrap();
    }
    let expected = b"A\nAB\nB\nDRIVERS\nTESTAPP\n";
    let mut out = [0xEE; LIST_CAP];
    assert_eq!(catalog.list(&mut out), Some(expected.len()));
    assert_eq!(&out[..expected.len()], expected);
    assert!(out[expected.len()..].iter().all(|&b| b == 0xEE));

    let mut exact = [0; 23];
    assert_eq!(catalog.list(&mut exact), Some(23));
    let mut short = [0xEE; 22];
    assert_eq!(catalog.list(&mut short), None);
    assert_eq!(short, [0xEE; 22]);

    assert_eq!(catalog.find(name("DRIVERS")), Some(2));
    assert_eq!(catalog.find(name("DRIVER")), None);
}

#[test]
fn a_full_catalog_fits_the_promised_buffer() {
    let mut catalog = Catalog::EMPTY;
    for n in 0..MAX_APPS {
        catalog.insert(name(&format!("PROGRA{n:02}")), n).unwrap();
    }
    assert_eq!(catalog.list(&mut [0; LIST_CAP]), Some(MAX_APPS * 9));
    assert_eq!(
        catalog.insert(name("PROGRA00"), 0),
        Err(CatalogError::Duplicate)
    );
    assert_eq!(catalog.insert(name("A"), 0), Err(CatalogError::Full));
    assert_eq!(catalog.len(), MAX_APPS);
}

#[test]
fn an_archive_becomes_a_catalog() {
    let long = vec![7u8; 1500];
    let bytes = archive(&[("TESTAPP.ELF", b"test"), ("DRIVERS.ELF", &long)]);
    let catalog = read_archive(&bytes).unwrap();
    let found: Vec<_> = catalog
        .iter()
        .map(|(name, data)| (name.as_str().to_owned(), data.len()))
        .collect();
    assert_eq!(found, [("DRIVERS".into(), 1500), ("TESTAPP".into(), 4)]);
    assert_eq!(catalog.find(name("TESTAPP")), Some(&b"test"[..]));
}

#[test]
fn an_archive_without_files_has_no_programs() {
    assert!(read_archive(&[0; 1024]).unwrap().is_empty());
    assert!(read_archive(&[0; 10240]).unwrap().is_empty());
}

#[test]
fn a_broken_or_foreign_archive_is_refused() {
    let good = archive(&[("A.ELF", b"data")]);
    assert!(read_archive(&[]).is_err());
    assert!(read_archive(&[0; 100]).is_err());
    assert!(read_archive(&[b'x'; 1024]).is_err());

    let mut flipped = good.clone();
    flipped[0] = b'B';
    assert_eq!(
        read_archive(&flipped).err(),
        Some("header checksum mismatch")
    );

    // The data would end outside the archive.
    let mut long = header(b"A.ELF", 4096, b'0').to_vec();
    long.resize(1024, 0);
    assert!(read_archive(&long).is_err());

    for bad in ["a.elf", "A.TXT", "ABCDEFGHI.ELF", "._A.ELF"] {
        assert!(read_archive(&archive(&[(bad, b"x")])).is_err(), "{bad}");
    }
    assert!(read_archive(&archive(&[("A.ELF", b"1"), ("A.ELF", b"2")])).is_err());

    let names: Vec<_> = (0..=MAX_APPS).map(|n| format!("P{n}.ELF")).collect();
    let files: Vec<_> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
    assert!(read_archive(&archive(&files[..MAX_APPS])).is_ok());
    assert!(read_archive(&archive(&files)).is_err());
}

#[test]
fn a_program_over_the_limit_is_refused() {
    let largest = vec![1; APP_FILE_CAP];
    assert!(read_archive(&archive(&[("A.ELF", &largest)])).is_ok());
    let larger = vec![1; APP_FILE_CAP + 1];
    assert!(read_archive(&archive(&[("A.ELF", &larger)])).is_err());
}

#[test]
fn the_parser_keeps_its_refusals() {
    let mut files = [Entry {
        name: "",
        data: &[],
    }; 2];
    // A directory is skipped; a link, a path and a prefix are refused.
    let mut directory = header(b"APPS", 0, b'5').to_vec();
    directory.extend(archive(&[("A.ELF", b"x")]));
    assert_eq!(ustar::parse(&directory, &mut files), Ok(1));
    let link = header(b"A.ELF", 0, b'2');
    assert!(ustar::parse(&link, &mut files).is_err());
    let path = header(b"APPS/A.ELF", 0, b'0');
    assert!(ustar::parse(&path, &mut files).is_err());
    let mut prefixed = header(b"A.ELF", 0, b'0');
    prefixed[345] = b'x';
    seal(&mut prefixed);
    assert!(ustar::parse(&prefixed, &mut files).is_err());
}

#[test]
fn the_directory_counts_its_own_two_entries() {
    use mmpolicy::apps::directory_bytes;
    let clusters = |programs| directory_bytes(programs).map(|len| len.div_ceil(512));
    assert_eq!(clusters(0), None);
    assert_eq!(clusters(1), Some(1));
    // A sector holds 16 entries.
    assert_eq!(clusters(14), Some(1));
    assert_eq!(clusters(15), Some(2));
    assert_eq!(clusters(MAX_APPS), Some(5));
}
