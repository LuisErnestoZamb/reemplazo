//! The SSH service's ports, and the folder that its sessions cannot leave.

use mmpolicy::remote::{CUT, ROOT, Refused, Reply, may_bind, resolve};

/// Those that the kernel passes (`kernel/src/sshd/ring3.rs`): the service, the
/// log and the screenshot.
const TRUSTED: [u16; 3] = [22, 2224, 2226];

#[test]
fn only_the_service_gets_its_ports() {
    let service = Some(7);
    for port in TRUSTED {
        assert!(may_bind(service, 7, &TRUSTED, port), "{port}");
        assert!(!may_bind(service, 8, &TRUSTED, port), "{port}");
        assert!(may_bind(None, 8, &TRUSTED, port), "{port}: no service");
    }
    // 2222 was the service's once.
    for port in [1, 23, 2222, 2223, 2225, 8080] {
        assert!(may_bind(service, 8, &TRUSTED, port), "{port}");
    }
}

fn place(path: &str) -> Result<String, Refused> {
    let mut out = [0; 256];
    let place = resolve(ROOT, path.as_bytes(), &mut out)?;
    Ok(String::from_utf8(place.to_vec()).unwrap())
}

#[test]
fn the_root_of_a_session_is_its_folder() {
    for (path, wanted) in [
        ("/", "/remote"),
        ("/A.TXT", "/remote/A.TXT"),
        ("/A/B", "/remote/A/B"),
        ("/.", "/remote"),
        ("/A/./B", "/remote/A/B"),
        ("/A/..", "/remote"),
        ("/A/B/../C", "/remote/A/C"),
        ("/A/../B", "/remote/B"),
        // The names that the others use are only names here.
        ("/remote", "/remote/remote"),
        ("/DOC/README.TXT", "/remote/DOC/README.TXT"),
        ("/APP", "/remote/APP"),
        ("/..A", "/remote/..A"),
        ("/...", "/remote/..."),
    ] {
        assert_eq!(place(path).as_deref(), Ok(wanted), "{path}");
    }
}

#[test]
fn no_path_leaves_the_folder() {
    for path in [
        "",
        "A.TXT",
        "../DOC",
        "/..",
        "/../DOC",
        "/../remote",
        "/../remote/A",
        "/../remotes",
        "/x/../..",
        "/x/../../DOC/README.TXT",
        "/x/y/../../../DOC",
        "/./..",
        "/x/../../x",
    ] {
        assert_eq!(place(path), Err(Refused::Outside), "{path:?}");
    }
    for path in ["//", "//DOC", "/A/", "/A//B", "/A//../.."] {
        assert_eq!(place(path), Err(Refused::Invalid), "{path:?}");
    }
}

/// Every path of up to six of these parts ends below the folder or is refused,
/// and it is refused exactly when some `..` had nothing left to leave.
#[test]
fn every_short_path_stays_below_or_is_refused() {
    const PARTS: [&str; 5] = ["..", ".", "A", "remote", "..."];
    for count in 1..=6 {
        for mut number in 0..PARTS.len().pow(count) {
            let mut path = String::new();
            let mut names = Some(vec!["", "remote"]);
            for _ in 0..count {
                let part = PARTS[number % PARTS.len()];
                number /= PARTS.len();
                path = format!("{path}/{part}");
                names = names.and_then(|mut names| {
                    match part {
                        "." => {}
                        ".." if names.len() == 2 => return None,
                        ".." => drop(names.pop()),
                        name => names.push(name),
                    }
                    Some(names)
                });
            }
            let wanted = names.map(|names| names.join("/")).ok_or(Refused::Outside);
            assert_eq!(place(&path), wanted, "{path}");
        }
    }
}

#[test]
fn a_bad_root_gives_nothing() {
    let mut out = [0; 64];
    for root in ["", "/", "remote", "/remote/", "/remote/..", "/a//b"] {
        for path in ["/", "/A"] {
            let refused = resolve(root.as_bytes(), path.as_bytes(), &mut out);
            assert_eq!(refused, Err(Refused::Outside), "{root:?} {path}");
        }
    }
}

#[test]
fn a_path_that_does_not_fit_is_refused() {
    let mut out = [0; 10];
    assert_eq!(resolve(ROOT, b"/AB", &mut out), Ok(&b"/remote/AB"[..]));
    assert_eq!(resolve(ROOT, b"/ABC", &mut out), Err(Refused::Invalid));
    assert_eq!(resolve(ROOT, b"/", &mut [0; 6]), Err(Refused::Invalid));
}

fn reply(cap: usize, parts: &[&[u8]]) -> (Vec<u8>, bool) {
    let mut out = vec![0; cap];
    let mut reply = Reply::new(&mut out);
    for part in parts {
        reply.push(part);
    }
    let (len, cut) = (reply.len(), reply.is_cut());
    out.truncate(len);
    (out, cut)
}

#[test]
fn an_output_that_does_not_fit_says_so() {
    assert_eq!(reply(4, &[]), (vec![], false));
    assert_eq!(reply(4, &[b"ab", b"cd", b""]), (b"abcd".to_vec(), false));
    let long = [b'x'; 40];
    let mut wanted = vec![b'x'; 40 - CUT.len()];
    wanted.extend(CUT);
    assert_eq!(reply(40, &[&long]), (long.to_vec(), false));
    assert_eq!(reply(40, &[&long, b"y"]), (wanted.clone(), true));
    assert_eq!(reply(40, &[&long[..39], b"yz", b"w"]), (wanted, true));
    // Not even room for the mark.
    assert_eq!(reply(3, &[&long]), (CUT[..3].to_vec(), true));
    assert_eq!(reply(0, &[&long]), (vec![], true));
}
