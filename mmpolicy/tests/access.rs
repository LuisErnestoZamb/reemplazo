//! Which files a program may use: roots, their siblings and bad paths.

use mmpolicy::access::{MAX_ROOTS, ROOT_CAP, Refused, Roots, app_root, is_app_dir, is_below};

fn roots(paths: &[&str]) -> Roots {
    let mut roots = Roots::EMPTY;
    for path in paths {
        assert_eq!(roots.grant(path.as_bytes()), Ok(()), "{path}");
    }
    roots
}

#[test]
fn a_process_without_roots_may_use_nothing() {
    for path in ["/", "/A", "/APP/FOO", "", "A"] {
        assert!(!Roots::EMPTY.allows(path.as_bytes()), "{path:?}");
    }
    assert!(Roots::EMPTY.is_empty());
}

#[test]
fn a_root_allows_itself_and_what_is_below() {
    let roots = roots(&["/APP/FOO", "/Documents.old"]);
    assert!(!roots.is_empty());
    for path in [
        "/APP/FOO",
        "/APP/FOO/A.TXT",
        "/APP/FOO/A/B/long-name.text",
        "/Documents.old/X",
    ] {
        assert!(roots.allows(path.as_bytes()), "{path}");
    }
}

#[test]
fn a_root_allows_no_sibling_nor_parent() {
    let roots = roots(&["/APP/FOO"]);
    for path in [
        "/APP/FOOBAR",
        "/APP/FOOBAR/A",
        "/APP/FO",
        "/APP/foo",
        "/APP",
        "/",
        "/NOTES.TXT",
        "/X/APP/FOO",
    ] {
        assert!(!roots.allows(path.as_bytes()), "{path}");
    }
}

const NOT_NORMAL: [&str; 14] = [
    "",
    "/",
    "A",
    "APP/FOO",
    "//APP/FOO",
    "/APP//FOO",
    "/APP/FOO/",
    "/APP/FOO/..",
    "/APP/FOO/../BAR",
    "/APP/./FOO",
    "/..",
    "/APP/FOO\\BAR",
    "/APP/FO O",
    "/APP/FOO\0",
];

#[test]
fn a_path_that_is_not_normal_is_neither_root_nor_allowed() {
    let mut roots = roots(&["/APP/FOO", "/APP"]);
    for path in NOT_NORMAL {
        let path = path.as_bytes();
        assert_eq!(roots.grant(path), Err(Refused::Invalid), "{path:?}");
        assert!(!roots.allows(path), "{path:?}");
        assert_eq!(app_root(path), None, "{path:?}");
    }
    assert!(roots.grant(b"/APP/...").is_ok(), "a name like any other");
}

#[test]
fn the_longest_root_fits_and_one_more_byte_does_not() {
    let long = [b"/".as_slice(), &[b'A'; ROOT_CAP]].concat();
    let mut roots = Roots::EMPTY;
    assert_eq!(roots.grant(&long), Err(Refused::Invalid));
    assert_eq!(roots.grant(&long[..ROOT_CAP]), Ok(()));
    assert!(roots.allows(&long[..ROOT_CAP]) && !roots.allows(&long));
}

#[test]
fn a_full_list_refuses_and_a_revoked_root_makes_room() {
    let mut roots = Roots::EMPTY;
    for n in 0..MAX_ROOTS {
        assert_eq!(roots.grant(format!("/R{n}").as_bytes()), Ok(()));
    }
    assert_eq!(roots.grant(b"/R0"), Ok(()), "it is there already");
    assert_eq!(roots.grant(b"/NEW"), Err(Refused::Full));
    assert!(roots.revoke(b"/R3") && !roots.revoke(b"/R3"));
    assert!(!roots.allows(b"/R3/A") && roots.allows(b"/R4/A"));
    assert!(!roots.revoke(b"/R4/A") && !roots.revoke(b""));
    assert_eq!(roots.grant(b"/N"), Ok(()));
    assert!(roots.allows(b"/N") && !roots.allows(b"/N3"));
    roots.clear();
    assert!(roots.is_empty() && !roots.allows(b"/R0"));
}

#[test]
fn the_directory_of_a_program_comes_from_a_path_inside_it() {
    assert_eq!(app_root(b"/APP/FOO/A.TXT"), Some(&b"/APP/FOO"[..]));
    assert_eq!(app_root(b"/APP/X8664NET/A/B"), Some(&b"/APP/X8664NET"[..]));
    for path in [
        "/APP",
        "/APP/FOO",
        "/APPS/FOO/A",
        "/APP/foo/A",
        "/APP/NINECHARS/A",
        "/DOC/A",
    ] {
        assert_eq!(app_root(path.as_bytes()), None, "{path}");
    }
}

#[test]
fn only_a_program_directory_and_its_parent_are_kept_free() {
    for path in ["/APP", "/APP/FOO", "/APP/X8664NET"] {
        assert!(is_app_dir(path.as_bytes()), "{path}");
    }
    for path in [
        "",
        "/",
        "APP",
        "/APP/",
        "/APPFOO",
        "/APPS",
        "/APP/foo",
        "/APP/A.TXT",
        "/APP/FOO/A",
        "/DOC",
    ] {
        assert!(!is_app_dir(path.as_bytes()), "{path}");
    }
}

/// What keeps `fs_rmdir` from removing a directory with something in it.
#[test]
fn only_what_is_inside_a_directory_is_below_it() {
    for path in ["/DOC/A", "/DOC/A/B"] {
        assert!(is_below(b"/DOC", path.as_bytes()), "{path}");
    }
    // A free slot has an empty path.
    for path in ["/DOC", "/DOCS", "/DOCS/A", "/DO", "/", ""] {
        assert!(!is_below(b"/DOC", path.as_bytes()), "{path}");
    }
}
