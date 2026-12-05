//! G7 — a **real** `git push` to github.com over the SSH transport
//! (`git-receive-pack` on a `session` channel), from the kernel and
//! over the kernel's own stack.
//!
//! # Why SSH here and HTTP there
//!
//! G5/G6 push against xtask's in-container receive-pack **mock** over
//! smart HTTP (`git_push.rs`, `GIT_PUSH_OK`) — a static `nc` cannot
//! serve a real repository, and a real push needs operator credentials
//! that must never live in this tree. G7 takes the second path GitHub
//! offers: `git@github.com:22` with the operator's ed25519 key,
//! staged on the source volume as [`crate::keyfile::PushConfig`] by
//! `cargo xtask smoke-git-real` (that lane reads `REALGIT_KEY` /
//! `REALGIT_URL` from the environment and fails closed when they are
//! absent; neither value may ever appear in this repository).
//!
//! # The exchange (RFC4252/4253/4254, pack-protocol)
//!
//! 1. [`crate::ssh::receive_pack`] dials github.com:22, runs the whole
//!    authenticated session (banners → KEX → `USERAUTH_SUCCESS` with
//!    the staged key — markers `GIT_SSH_DIAL_OK`, `GIT_SSH_AUTH_OK`),
//!    and hands this module the live [`AuthWire`].
//! 2. [`Channel::open`] + `exec "git-receive-pack '<repo-path>'"`.
//! 3. The **v0 advertisement** arrives as `SSH_MSG_CHANNEL_DATA`
//!    (`GIT_SSH_ADVERT_OK`): ref lines with the capability list on the
//!    first line, then a flush. Over SSH the `# service=…` header that
//!    http-backend adds does **not** exist (pack-protocol); a byte
//!    stream that carries it anyway parses identically — the parse is
//!    incremental (`More` = keep receiving, `Refused` = fatal), never
//!    lenient.
//! 4. From the store on disk ([`crate::git_store`]) the push decides
//!    what the *server* will accept and rebuilds the local commit if
//!    needed ([`crate::git_store::rewrite_local_commit`]): the
//!    advertised `old` becomes the parent (fast-forward by
//!    construction), or — when `old` is the zero oid of an empty
//!    repository — the commit becomes a root commit with no parent.
//!    Then the same command-list builder and pack encoder G5 uses
//!    ([`crate::git_push::push_command`], `git-pack`'s `PackWriter`)
//!    stream `<old> <new> refs/heads/main\0report-status`, a flush and
//!    the full (non-delta) pack over the channel
//!    (`GIT_SSH_PUSH_OK`), honouring RFC4254 §5.2 window credit.
//! 5. The **report-status** reply (`GIT_SSH_REPORT_OK`) must be
//!    exactly `unpack ok` / `ok refs/heads/main` / flush — an `ng …`
//!    line is printed sanitized and is fatal, like every other refusal
//!    here. The channel's `exit-status` (if any) must then be 0 and the
//!    peer's close is answered before the TCP teardown.
//!
//! # Bounds and fail-closed rules
//!
//! Advertisement ≤ [`AD_CAP`], the `exec` command ≤ [`COMMAND_CAP`]
//! (which also satisfies `ssh-wire`'s 256-byte `exec` ceiling), pack ≤
//! `git-pack`'s `PUSH_PACK_CAP` (8 MiB, compile-time tied to the heap),
//! one channel-data chunk ≤ [`CHANNEL_CHUNK`] (fits `send_sealed`'s
//! 512-byte transmit buffer) and ≤ the peer's advertised
//! `max_packet`; a whole push phase ≤ [`PUSH_PHASE_MS`], with every
//! individual receive additionally bounded by the transport's own
//! deadline. Every malformed message, unexpected channel event, refused
//! exec, empty advertisement, failed report or timeout is
//! `FATAL: git: push: ssh: …` + halt — a push that cannot prove its
//! report is not a push, and a partial push must never look like a
//! success.
//!
//! The host key is github.com's **pinned** ed25519 key (taken from
//! GitHub's published fingerprints — see `ssh::GITHUB_ED25519_KEY`),
//! whose signature is verified against the presented key first: a pin
//! subsumes trust-on-first-use, prints the fingerprint too, and
//! persists nothing (`known_hosts` still waits on the filesystem
//! milestone).

use crate::ata;
use crate::clock;
use crate::git::sanitize;
use crate::keyfile::PushConfig;
use crate::netstack::Stack;
use crate::ssh::{AuthWire, Channel, Event, Stream};
use core::ptr::addr_of_mut;
use git_pack::EncodeError;
use git_pktline::{Pkt, Step, decode};

/// Advertisement (ref section) cap: service header, a handful of refs
/// and the flush, all far below this — over the cap while parsing is
/// refused before the buffer fills.
const AD_CAP: usize = 8 * 1024;
/// The ref this push updates (git's default branch here, and the only
/// one the advertisement parse accepts — same rule as the mock push).
const REF_NAME: &[u8] = b"refs/heads/main";
/// The same ref as a `&str` for the log messages (this module's own
/// ASCII literal).
const REF_NAME_STR: &str = "refs/heads/main";
/// The capability the client asks for and needs to read a report back.
const CAP_REPORT_STATUS: &[u8] = b"report-status";
/// Our advertised receive window (RFC4254 §5.1): 64 KiB, the same the
/// S5 exec proof offers. Documented limit: a peer that fills this
/// window before we drain it makes its own next packet fail our
/// receive buffer — the refusal is loud, never a dropped byte.
const CHANNEL_WINDOW: u32 = 64 * 1024;
/// The peer's per-packet ceiling we ask for. Deliberately below the
/// SSH receive buffer so one full `CHANNEL_DATA` packet can never
/// overflow it (the compile-time tie below).
const CHANNEL_MAX_PACKET: u32 = 3584;
/// Pack cap: the one shared `git-pack` constant (mirrored and re-checked
/// here so the imports cannot drift, exactly like the mock push).
const PACK_CAP: usize = git_pack::PackWriter::PUSH_PACK_CAP;
/// Whole-request bound (command pkt-lines + pack + slack).
const REQUEST_CAP: usize = PACK_CAP + 1024;
/// Bound on the generated `git-receive-pack '<path>'` command; also
/// satisfies `ssh_wire::EXEC_COMMAND_MAX` (256) with room to spare.
const COMMAND_CAP: usize = 256;
/// Printable-ASCII sanitizer buffer for wire text in the log.
const SANITIZE_CAP: usize = 128;
/// Overall bound of the push phase (channel open → report → close);
/// every receive inside it is separately deadline-bounded by
/// `recv_enc`, so this is a second, phase-wide lock, not the only one.
const PUSH_PHASE_MS: u64 = 120_000;
/// The advertised head of an empty repository (pack-protocol: all zero
/// hex digits) — the signal that the new commit must have no parent.
const ZERO_OID: [u8; 20] = [0; 20];

/// One `CHANNEL_DATA` packet the peer may send us must fit the SSH
/// receive buffer: `9`-byte channel header + payload, the 4/1 length
/// fields, padding (≤ 16) and the 32-byte HMAC tag — `RX_CAP` bytes.
const _: () = assert!(CHANNEL_MAX_PACKET as usize + 9 + 4 + 1 + 16 + 32 <= crate::ssh::RX_CAP);
/// The writer's cap and this module's cap are the same number.
const _: () = assert!(PACK_CAP == crate::git_store::PUSH_PACK_CAP);

/// Single-use channel stdout buffer (the `READ_STORAGE` idiom: written
/// once by [`receive_pack`] on a single core; IRQ0 never touches it).
static mut AD: [u8; AD_CAP] = [0; AD_CAP];

fn fatal(msg: &str) -> ! {
    serial_println!("FATAL: git: push: ssh: {msg}");
    crate::halt()
}

/// Incremental parse verdict: [`Section::More`] means "the bytes so
/// far are a legal prefix — keep receiving", [`Section::Refused`] a
/// protocol violation (fail-closed, never "skip and hope").
enum Section<T> {
    Done(T),
    More,
    Refused(&'static str),
}

/// What one pkt-line decode saw, with `Incomplete` kept distinct from
/// a violation so the caller can read on.
enum PktStep<'a> {
    Data(&'a [u8]),
    Flush,
    More,
    Refused(&'static str),
}

/// Next pkt-line at `pos`, advancing past it only on a complete line.
fn next_pkt<'a>(body: &'a [u8], pos: &mut usize) -> PktStep<'a> {
    let Some(slice) = body.get(*pos..) else {
        return PktStep::Refused("pkt-line section out of range");
    };
    match decode(slice) {
        Step::Done { consumed, pkt } => {
            *pos = match pos.checked_add(consumed) {
                Some(next) => next,
                None => return PktStep::Refused("pkt-line offset overflow"),
            };
            match pkt {
                Pkt::Data(line) => PktStep::Data(line),
                Pkt::Flush => PktStep::Flush,
                Pkt::Delim => PktStep::Refused("v1 response delimiter in a v0 section"),
            }
        }
        Step::Incomplete => PktStep::More,
        Step::Failed(_) => PktStep::Refused("malformed pkt-line"),
    }
}

/// The G7 push itself, on the already-authenticated connection. Any
/// refusal is `FATAL: git: push: ssh: …` + halt.
pub(crate) fn receive_pack(
    stack: &mut Stack,
    wire: &mut AuthWire<'_, '_>,
    cfg: &PushConfig,
    drive: &ata::Drive,
) {
    if let Err(msg) = run(stack, wire, cfg, drive) {
        fatal(msg);
    }
}

fn run(
    stack: &mut Stack,
    wire: &mut AuthWire<'_, '_>,
    cfg: &PushConfig,
    drive: &ata::Drive,
) -> Result<(), &'static str> {
    let phase_deadline = clock::now_ms() + PUSH_PHASE_MS;

    // 1. The session channel and the `exec`. The repository path is
    //    validated ASCII (keyfile) and never printed; the command is
    //    built, not logged.
    // SAFETY: single-use static (see `AD`).
    let mut stream = Stream::new(unsafe { &mut *addr_of_mut!(AD) });
    let mut channel = Channel::open(stack, wire, CHANNEL_WINDOW, CHANNEL_MAX_PACKET);
    let mut exec = [0u8; COMMAND_CAP];
    let exec_len = receive_pack_command(cfg.repo(), &mut exec)?;
    let command = exec.get(..exec_len).ok_or("exec command truncated")?;
    channel.exec(stack, wire, command)?;
    serial_println!("git: push: ssh: exec git-receive-pack ({} bytes)", exec_len);

    // 2. The advertisement, incrementally, until it parses whole.
    let old = read_advertisement(stack, wire, &mut channel, &mut stream, phase_deadline)?;
    let old_hex = git_store::hex_oid(&old);
    let old_hex = core::str::from_utf8(&old_hex).map_err(|_| "object id is not ASCII")?;
    serial_println!("git: push: ssh: advertised old {old_hex} {REF_NAME_STR} (report-status)");
    serial_println!("GIT_SSH_ADVERT_OK"); // machine-checked by `cargo xtask smoke-git-real`
    stream.clear();

    // 3. What to send — and, when the server's `old` is not the
    //    boundary the store was built on, a rebuilt local commit
    //    (parent = `old`, or no parent when the repository is empty).
    let mut plan = crate::git_store::plan_push(drive);
    if plan.count() == 0 {
        return Err("the on-disk store holds no objects for the ref");
    }
    if old == plan.local {
        return Err("the advertised ref already equals the local commit");
    }
    let local_hex = git_store::hex_oid(&plan.local);
    let local_hex = core::str::from_utf8(&local_hex).map_err(|_| "object id is not ASCII")?;
    let base_hex = git_store::hex_oid(&plan.base);
    let base_hex = core::str::from_utf8(&base_hex).map_err(|_| "object id is not ASCII")?;
    serial_println!(
        "git: push: ssh: local {REF_NAME_STR} {local_hex} (store boundary {base_hex}), {} object(s)",
        plan.count()
    );

    if old != plan.base {
        // `old == plan.local` was refused above, so the only other
        // shape is "the server's head is not the parent we hold":
        // rebase onto it — or make the commit a root when the server
        // advertised an empty repository.
        let parent = (old != ZERO_OID).then_some(&old);
        let rebuilt = crate::git_store::rewrite_local_commit(drive, parent);
        plan = crate::git_store::plan_push(drive);
        if plan.local != rebuilt {
            return Err("the rebuilt commit is not the ref it rewrote");
        }
        if plan.count() == 0 {
            return Err("the rebuilt commit has no objects to send");
        }
        let rebuilt_hex = git_store::hex_oid(&rebuilt);
        let rebuilt_hex = core::str::from_utf8(&rebuilt_hex).map_err(|_| "id is not ASCII")?;
        let parent_hex = git_store::hex_oid(&old);
        let parent_hex = core::str::from_utf8(&parent_hex).map_err(|_| "id is not ASCII")?;
        match parent {
            Some(_) => serial_println!(
                "git: push: ssh: local commit rebuilt on the advertised head → {rebuilt_hex} (parent {parent_hex}), {} object(s)",
                plan.count()
            ),
            None => serial_println!(
                "git: push: ssh: local commit rebuilt as a root commit → {rebuilt_hex} (empty repository, no parent), {} object(s)",
                plan.count()
            ),
        }
    }

    // 4. Measure, build the v0 command list, and send: command first,
    //    then the pack through the same encoder G5 uses.
    let pack_len = crate::git_store::measure_push_pack(drive, &plan);
    let mut command = [0u8; 1024];
    let command_len = crate::git_push::push_command(&mut command, &old, &plan.local)?;
    let command = command
        .get(..command_len)
        .ok_or("command section truncated")?;
    let body_len = command_len
        .checked_add(pack_len)
        .ok_or("request size overflow")?;
    if pack_len > PACK_CAP || body_len > REQUEST_CAP {
        return Err("pack or request exceeds its bound");
    }
    serial_println!(
        "git: push: ssh: command + pack {body_len} bytes (pack {pack_len}, {} object(s), full, no deltas)",
        plan.count()
    );
    channel.send(stack, wire, command, &mut stream)?;

    let mut sink = |bytes: &[u8]| -> Result<(), EncodeError> {
        channel.send(stack, wire, bytes, &mut stream).map_err(|e| {
            serial_println!("git: push: ssh: pack send failed: {e}");
            EncodeError::SinkFailed
        })
    };
    let sent = crate::git_store::stream_push_pack(drive, &mut sink, &plan);
    if sent != pack_len {
        return Err("the streamed pack length differs from its measurement");
    }
    serial_println!("GIT_SSH_PUSH_OK"); // machine-checked by `cargo xtask smoke-git-real`

    // 5. report-status: exactly `unpack ok` + `ok refs/heads/main` +
    //    flush (trailing flushes tolerated, trailing data refused).
    let report = loop {
        match parse_report(stream.bytes()) {
            Section::Done(()) => break stream.bytes(),
            Section::More => {}
            Section::Refused(reason) => return Err(reason),
        }
        if clock::now_ms() > phase_deadline {
            return Err("timeout waiting for report-status");
        }
        match channel.recv(stack, wire, &mut stream) {
            Event::Data(_) | Event::Stderr | Event::Ignored | Event::Success => {}
            Event::ExitStatus(status) => {
                serial_println!("git: push: ssh: remote exit-status {status}");
                if status != 0 {
                    return Err("git-receive-pack failed (non-zero exit-status)");
                }
            }
            Event::Eof => return Err("the remote closed stdout before report-status"),
            Event::Closed => return Err("the channel closed before report-status"),
            Event::Failure => return Err("the channel failed while waiting for report-status"),
        }
    };
    // The report is one small section: print it sanitized as the
    // guest's record of what the real server answered.
    let mut rbuf = [0u8; 200];
    let printed = sanitize(report, &mut rbuf);
    serial_println!("git: push: ssh: report: {printed}");
    serial_println!("GIT_SSH_REPORT_OK"); // machine-checked by `cargo xtask smoke-git-real`

    // 6. The orderly channel teardown: wait for the peer's close (after
    //    `exit-status`), answer it, then let the session close the TCP
    //    connection.
    loop {
        match channel.recv(stack, wire, &mut stream) {
            Event::Closed => {
                channel.close(stack, wire);
                break;
            }
            Event::Failure => return Err("the channel failed while closing"),
            Event::ExitStatus(status) => {
                serial_println!("git: push: ssh: remote exit-status {status}");
                if status != 0 {
                    return Err("git-receive-pack failed (non-zero exit-status)");
                }
            }
            Event::Eof | Event::Stderr | Event::Ignored | Event::Success | Event::Data(_) => {}
        }
        if clock::now_ms() > phase_deadline {
            return Err("timeout waiting for the remote to close the channel");
        }
    }

    let pushed_hex = git_store::hex_oid(&plan.local);
    let pushed_hex = core::str::from_utf8(&pushed_hex).map_err(|_| "object id is not ASCII")?;
    serial_println!(
        "git: push: ssh: pushed {REF_NAME_STR} {pushed_hex} ({} object(s), {pack_len} bytes)",
        plan.count()
    );
    Ok(())
}

/// `git-receive-pack '<repo>'` into a bounded buffer. The path was
/// validated by [`crate::keyfile`] (no quote, no control byte), and
/// the total must fit `ssh-wire`'s `exec` ceiling — checked here too
/// so a future config change fails at the call, not on the wire.
fn receive_pack_command(repo: &str, out: &mut [u8]) -> Result<usize, &'static str> {
    const PREFIX: &[u8] = b"git-receive-pack '";
    let total = PREFIX
        .len()
        .checked_add(repo.len())
        .and_then(|n| n.checked_add(1))
        .ok_or("command size overflow")?;
    if total > COMMAND_CAP || total > ssh_wire::EXEC_COMMAND_MAX {
        return Err("exec command exceeds its bound");
    }
    let dst = out
        .get_mut(..total)
        .ok_or("exec command exceeds its buffer")?;
    dst[..PREFIX.len()].copy_from_slice(PREFIX);
    dst[PREFIX.len()..PREFIX.len() + repo.len()].copy_from_slice(repo.as_bytes());
    dst[total - 1] = b'\'';
    Ok(total)
}

/// Read channel stdout until the advertisement parses whole. `More` →
/// receive again (each receive is deadline-bounded by the transport,
/// and the phase deadline bounds the whole read); `Refused` → the
/// server said something no v0 advertisement says.
fn read_advertisement(
    stack: &mut Stack,
    wire: &mut AuthWire<'_, '_>,
    channel: &mut Channel,
    stream: &mut Stream<'_>,
    phase_deadline: u64,
) -> Result<[u8; 20], &'static str> {
    loop {
        match parse_advertisement(stream.bytes()) {
            Section::Done(old) => return Ok(old),
            Section::Refused(reason) => return Err(reason),
            Section::More => {}
        }
        if clock::now_ms() > phase_deadline {
            return Err("timeout waiting for the receive-pack advertisement");
        }
        match channel.recv(stack, wire, stream) {
            Event::Data(_) | Event::Stderr | Event::Ignored | Event::Success => {}
            Event::ExitStatus(status) => {
                serial_println!("git: push: ssh: remote exit-status {status}");
                if status != 0 {
                    return Err("git-receive-pack exited before the advertisement");
                }
            }
            Event::Eof => return Err("the remote closed stdout before the advertisement"),
            Event::Closed => return Err("the channel closed before the advertisement"),
            Event::Failure => return Err("the server refused the exec of git-receive-pack"),
        }
    }
}

/// Parse the v0 receive-pack advertisement over SSH: optional service
/// header (an HTTP-ism this transport never sends, tolerated so a
/// proxied byte stream still parses), ref lines — the first one
/// carrying the NUL-separated capability list — a flush, and nothing
/// after it. `refs/heads/main` must be present, its id 40 lowercase
/// hex, and `report-status` among the capabilities.
fn parse_advertisement(body: &[u8]) -> Section<[u8; 20]> {
    let mut pos = 0usize;

    // Optional `# service=git-receive-pack\n` + flush (http-backend's
    // wrapper). The probe runs on a copy so a plain first ref line
    // leaves `pos` untouched.
    let mut probe = pos;
    match next_pkt(body, &mut probe) {
        PktStep::Data(line) if line.starts_with(b"# service=") => {
            if line != b"# service=git-receive-pack\n" {
                return Section::Refused("advertisement carries the wrong service header");
            }
            pos = probe;
            match next_pkt(body, &mut pos) {
                PktStep::Flush => {}
                PktStep::More => return Section::More,
                PktStep::Refused(reason) => return Section::Refused(reason),
                PktStep::Data(_) => {
                    return Section::Refused("service header is not followed by a flush");
                }
            }
        }
        PktStep::More => return Section::More,
        PktStep::Refused(reason) => return Section::Refused(reason),
        PktStep::Data(_) => {}
        PktStep::Flush => return Section::Refused("advertisement starts with a flush"),
    }

    let mut caps: Option<&[u8]> = None;
    let mut old: Option<[u8; 20]> = None;
    let mut refs_seen = 0usize;
    loop {
        match next_pkt(body, &mut pos) {
            PktStep::Flush => break,
            PktStep::More => return Section::More,
            PktStep::Refused(reason) => return Section::Refused(reason),
            PktStep::Data(line) => {
                let line = line.strip_suffix(b"\n").unwrap_or(line);
                refs_seen += 1;
                if refs_seen > 64 {
                    return Section::Refused("advertisement carries too many refs");
                }
                let Some(space) = line.iter().position(|&b| b == b' ') else {
                    return Section::Refused("ref line has no object id separator");
                };
                let oid_hex = line.get(..space).unwrap_or(&[]);
                let rest = line.get(space + 1..).unwrap_or(&[]);
                let first = caps.is_none();
                if first {
                    // The first ref line carries `NUL capability-list`.
                    match rest.iter().position(|&b| b == 0) {
                        Some(nul) => {
                            caps = Some(rest.get(nul + 1..).unwrap_or(&[]));
                        }
                        None => {
                            return Section::Refused("first ref line carries no capabilities");
                        }
                    }
                }
                if name_of(rest, first) == REF_NAME {
                    let text = core::str::from_utf8(oid_hex).unwrap_or("");
                    match crate::git::parse_oid(text) {
                        Some(oid) => old = Some(oid),
                        None => return Section::Refused("advertised id is not 40 hex"),
                    }
                }
            }
        }
    }

    if refs_seen == 0 {
        return Section::Refused("advertisement carried no refs");
    }
    if pos != body.len() {
        return Section::Refused("advertisement has trailing bytes");
    }
    let Some(caps) = caps else {
        return Section::Refused("advertisement carries no capabilities");
    };
    if !crate::git_push::has_capability(caps, CAP_REPORT_STATUS) {
        return Section::Refused("advertisement does not offer report-status");
    }
    let Some(old) = old else {
        return Section::Refused("advertisement does not name refs/heads/main");
    };
    // The capability list for the log (sanitized — wire bytes).
    let mut cbuf = [0u8; SANITIZE_CAP];
    let shown = sanitize(caps, &mut cbuf);
    serial_println!("git: push: ssh: advertised capabilities: {shown}");
    Section::Done(old)
}

/// The ref name inside a ref line: everything after the oid's space,
/// minus the capability list that rides behind the NUL on the **first**
/// line only.
fn name_of(rest: &[u8], first_line: bool) -> &[u8] {
    if first_line {
        match rest.iter().position(|&b| b == 0) {
            Some(nul) => rest.get(..nul).unwrap_or(rest),
            None => rest,
        }
    } else {
        rest
    }
}

/// Parse the complete report-status section: `unpack ok`, then
/// `ok refs/heads/main`, then a flush; trailing flushes are tolerated,
/// any other trailing byte stream is refused. An `ng …` line is a
/// refusal — the caller turns it into `FATAL`.
fn parse_report(body: &[u8]) -> Section<()> {
    let mut pos = 0usize;
    match next_pkt(body, &mut pos) {
        PktStep::More => return Section::More,
        PktStep::Refused(reason) => return Section::Refused(reason),
        PktStep::Flush => return Section::Refused("report-status starts with a flush"),
        PktStep::Data(unpack) => {
            if unpack != b"unpack ok\n" {
                let mut buf = [0u8; SANITIZE_CAP];
                let line = sanitize(unpack, &mut buf);
                serial_println!("git: push: ssh: report: {line}");
                return Section::Refused("server reported an unpack failure");
            }
        }
    }
    match next_pkt(body, &mut pos) {
        PktStep::More => return Section::More,
        PktStep::Refused(reason) => return Section::Refused(reason),
        PktStep::Flush => return Section::Refused("report-status has no ref status"),
        PktStep::Data(status) => {
            if status != b"ok refs/heads/main\n" {
                let mut buf = [0u8; SANITIZE_CAP];
                let line = sanitize(status, &mut buf);
                serial_println!("git: push: ssh: report: {line}");
                return Section::Refused("server did not accept refs/heads/main");
            }
        }
    }
    loop {
        match next_pkt(body, &mut pos) {
            PktStep::Flush => {}
            PktStep::More => return Section::More,
            PktStep::Refused(reason) => return Section::Refused(reason),
            PktStep::Data(_) => return Section::Refused("trailing data after report-status"),
        }
    }
}
