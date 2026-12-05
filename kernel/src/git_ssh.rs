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
//!    (`GIT_SSH_PUSH_OK`), honouring RFC4254 §5.2 window credit — then
//!    **half-closes our side** with `SSH_MSG_CHANNEL_EOF` (§5.3), the
//!    canonical git-over-SSH signal that the command and pack are
//!    complete and report-status may be written.
//! 5. The **report-status** reply (`GIT_SSH_REPORT_OK`) must be
//!    exactly `unpack ok` / `ok refs/heads/main` / flush — an `ng …`
//!    line is printed sanitized and is fatal, like every other refusal
//!    here — and it is read incrementally until the section completes
//!    or the stream ends (`Channel::recv` appends every `CHANNEL_DATA`
//!    before the EOF behind it). The channel's `exit-status` (if any)
//!    must be 0, and the peer's close is answered before the TCP
//!    teardown.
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
//!
//! # Stack discipline: the store half runs on the dedicated big stack
//!
//! Walking the real crash ("stack overflow (guard gap smashed)" right
//! after `GIT_SSH_ADVERT_OK`) through the **release binary's** frame
//! sizes (measured with `llvm-objdump` on
//! `target/x86_64-unknown-none/release/kernel`): the boot chain was
//! `kernel_main` 9,152 B + `ssh::session` 3,816 B +
//! **`git_ssh::receive_pack` 34,424 B** (LLVM inlined this module's
//! store half — `rewrite_local_commit`'s two 16.6 KiB sector caches —
//! into it, so those slots were reserved *for the whole push*) +
//! `write_push_pack` 17,160 B + **`miniz_oxide::deflate::
//! compress_to_vec_inner` 65,864 B** (the pack encoder's inline
//! `CompressorOxide`, one per object, 65,712 B by
//! `size_of`) = **≈130.9 KiB against the 131,072 B boot stack** — and
//! the mock push stays green at ≈94 KiB because its caller frame is
//! only `git_push::push`'s 1,400 B.
//!
//! Fix: the **store half** ([`store_phases`]: plan → decide →
//! rewrite → re-plan, up to ~51 KiB with the caches) runs through the
//! ratified [`bigstack`] mechanism (D1b-F1), entered via an *indirect*
//! call through `set_worker`, so LLVM cannot inline it back into the
//! boot-side frame. What stays on the 128 KiB boot stack is the
//! **wire half** — channel open, exec, advertisement, the measure and
//! stream passes and the report — because those nest with the 65.9 KiB
//! compressor frame (83,280 B for `write_push_pack` + compress) and
//! therefore **cannot** fit the 64 KiB big stack: routing *them* would
//! merely move the overflow (measured, not assumed). Boot-side peak
//! after the split is ≈99 KiB; big-stack peak ≈51 KiB; both with real
//! margin.
//!
//! Nothing borrowed from the boot stack is dereferenced inside the
//! worker: the switch's inputs (the advertised `old`, the drive
//! pointer) and its output ([`PushPlan`], or the `FATAL` reason) live
//! in the static slots below — the same discipline as the TLS worker
//! (`userland/net.rs`, `SESSION`/`TLS_*_SLOT`). The wire, channel and
//! stream state simply never cross the switch: every byte of channel
//! I/O happens on the boot side, before or after it.

use crate::ata;
use crate::bigstack;
use crate::clock;
use crate::git::sanitize;
use crate::git_store::PushPlan;
use crate::keyfile::PushConfig;
use crate::netstack::Stack;
use crate::ssh::{AuthWire, Channel, Event, Stream};
use core::cell::UnsafeCell;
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

// --- The store half on the dedicated big stack (D1b-F1's mechanism) -----
//
// Everything [`push_worker`] reads or writes crosses the stack switch
// through these three slots: written while this module holds the BUSY
// latch, read only by the worker on the big stack — the TLS worker's
// discipline (`userland/net.rs`: "No borrow held across the switch").
// The wire, channel, stream and `Stack` state do **not** cross at all:
// every byte of channel I/O happens on the boot side, before or after
// the switch.

/// The server's advertised head — the store half's only input besides
/// the drive.
struct OidSlot(UnsafeCell<[u8; 20]>);
unsafe impl Sync for OidSlot {}
static PUSH_OLD: OidSlot = OidSlot(UnsafeCell::new([0; 20]));

/// The source drive as a raw pointer: `ata::Drive` lives inside
/// `kernel_main`'s `source_disk`, which outlives this push — the same
/// precedent as `userland::net::STACK_PTR` (published once, read under
/// the latch). Null until [`store_on_big_stack`] publishes it.
struct DriveSlot(UnsafeCell<*const ata::Drive>);
unsafe impl Sync for DriveSlot {}
static PUSH_DRIVE: DriveSlot = DriveSlot(UnsafeCell::new(core::ptr::null()));

/// The worker's verdict: the plan the boot side must stream, or the
/// reason it must halt. `None` only if the worker never ran.
struct ResultSlot(UnsafeCell<Option<Result<PushPlan, &'static str>>>);
unsafe impl Sync for ResultSlot {}
static PUSH_RESULT: ResultSlot = ResultSlot(UnsafeCell::new(None));

/// The store half of the push — plan → refuse no-ops → adapt the local
/// commit to the advertised head (or to an empty repository) → re-plan.
/// Runs **on the big stack** and is only ever entered through the
/// indirect `set_worker` call, so neither this function nor the two
/// 16.6 KiB sector caches inside
/// [`crate::git_store::rewrite_local_commit`] can be inlined back into
/// the boot-side frame — which is exactly how the 34,424 B frame that
/// overflowed the guard gap came about.
fn store_phases(drive: &ata::Drive, old: &[u8; 20]) -> Result<PushPlan, &'static str> {
    let mut plan = crate::git_store::plan_push(drive);
    if plan.count() == 0 {
        return Err("the on-disk store holds no objects for the ref");
    }
    if *old == plan.local {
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

    if *old != plan.base {
        // `old == plan.local` was refused above, so the only other
        // shape is "the server's head is not the parent we hold":
        // rebase onto it — or make the commit a root when the server
        // advertised an empty repository.
        let parent = (*old != ZERO_OID).then_some(old);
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
        let parent_hex = git_store::hex_oid(old);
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
    Ok(plan)
}

/// The big-stack entry: `bigstack::set_worker` takes a bare `fn()`, so
/// this function gets its data from the slots only. The first act is
/// the ratified switch pin (`verify_bigstack_sp` panics loudly if the
/// `rsp` never left the boot stack); the last publishes the verdict and
/// sets the status the caller reads back on the boot stack.
fn push_worker() {
    bigstack::verify_bigstack_sp();
    // SAFETY: written by `store_on_big_stack` while it holds the BUSY
    // latch, immediately before the switch; single core, and this
    // worker is the only reader while the latch is held.
    let old = unsafe { *PUSH_OLD.0.get() };
    let drive = unsafe { *PUSH_DRIVE.0.get() };
    let verdict = if drive.is_null() {
        Err("the store worker started without a source drive")
    } else {
        // SAFETY: `drive` points at `kernel_main`'s `source_disk`,
        // which outlives this push (see `DriveSlot`).
        store_phases(unsafe { &*drive }, &old)
    };
    let success = verdict.is_ok();
    unsafe { *PUSH_RESULT.0.get() = Some(verdict) };
    if success {
        bigstack::set_success();
    } else {
        bigstack::set_failure();
    }
}

/// Cross into the big stack for the store half and bring the plan
/// back. `try_acquire_busy` first, then the parameters, then the
/// worker — the ordering `userland/net.rs` established — and
/// `on_big_stack` restores the boot `rsp` and releases the latch on
/// every path.
fn store_on_big_stack(drive: &ata::Drive, old: &[u8; 20]) -> Result<PushPlan, &'static str> {
    if !bigstack::try_acquire_busy() {
        // Fail closed rather than run the store half on the boot
        // stack: that is the overflow this split exists to prevent.
        return Err("the dedicated big stack is busy (another consumer holds the latch)");
    }
    // SAFETY: latch held — these writes cannot race the worker.
    unsafe {
        *PUSH_OLD.0.get() = *old;
        *PUSH_DRIVE.0.get() = drive as *const ata::Drive;
        *PUSH_RESULT.0.get() = None;
        bigstack::set_worker(push_worker);
    }
    // `on_big_stack` restores the boot rsp and releases the latch on
    // every path (it is a safe fn — the unsafe part is the worker
    // pointer we installed above).
    let status = bigstack::on_big_stack();
    // SAFETY: the worker has returned (single core, sequential). The
    // plan is *taken* out so its `BTreeMap` drops on the boot stack,
    // never from a `.bss` slot.
    let verdict = unsafe { (*PUSH_RESULT.0.get()).take() };
    match verdict {
        Some(Ok(plan)) if status == Some(1) => Ok(plan),
        // The recorded reason wins over the generic status: it is the
        // one that tells the operator *which* refusal halted the push.
        Some(Err(reason)) => Err(reason),
        Some(Ok(_)) => Err("the store worker's plan arrived with a failed status"),
        None if status == Some(1) => Err("the store worker reported success but published no plan"),
        None => Err("the store worker stopped without a verdict (the stack switch never ran?)"),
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

    // 3. The store half — plan, refuse no-ops, adapt the local commit
    //    to the advertised head (or to an empty repository), re-plan —
    //    runs on the dedicated big stack through `bigstack::on_big_stack`
    //    (the module docs carry the measured frame table that forced the
    //    split: its two 16.6 KiB sector caches used to be inlined into
    //    *this* frame, and rode along under the pack encoder's 65.9 KiB
    //    frame until the guard gap gave way). Only the 20-byte `old`
    //    and the drive cross the switch; the wire/stream above and the
    //    pack machinery below never leave the boot stack.
    let plan = store_on_big_stack(drive, &old)?;

    // 4. Measure, build the v0 command list, and send: command first,
    //    then the pack through the same encoder G5 uses. This phase
    //    stays on the boot stack on purpose — it nests with
    //    `miniz_oxide`'s 65.9 KiB encoder frame (83,280 B with
    //    `write_push_pack`), which does **not** fit the 64 KiB big
    //    stack; routing it there would only move the overflow.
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

    // RFC4254 §5.3: half-close our stdin now that the last pack byte
    // is out. The canonical git-over-SSH client does exactly this
    // (OpenSSH's `ssh` sends `CHANNEL_EOF` when local stdin hits EOF),
    // and the remote takes the end of *our* input as "the command
    // section and pack are complete" — only then does
    // `git-receive-pack` behind its gateway finalize the push and write
    // report-status. Run #4 of this lane kept this half open and the
    // remote closed stdout with no report at all.
    channel.send_eof(stack, wire)?;
    serial_println!("git: push: ssh: stdin half-closed (CHANNEL_EOF)");

    // 5. report-status: read the remote's stdout to its end —
    //    `CHANNEL_DATA` (the report lines) accumulates in `stream` and
    //    the section is re-parsed **in full** every iteration, so a
    //    DATA+EOF pair arriving back-to-back cannot lose the report
    //    (`recv` decodes packets front to back; the DATA event always
    //    precedes the EOF behind it). Done = `unpack ok` +
    //    `ok refs/heads/main` + flush (trailing flushes tolerated,
    //    trailing data refused); an `ng …`, a non-zero `exit-status`
    //    (printed with its code on the line above the refusal) or an
    //    EOF/close **before** the section completes is fail-closed.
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
            Event::Eof => {
                note_partial_report(&stream);
                return Err("the remote closed stdout before report-status");
            }
            Event::Closed => {
                note_partial_report(&stream);
                return Err("the channel closed before report-status");
            }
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

/// Whatever partial report-status had accumulated when the stream
/// ended — the one line that separates "the remote refused" from "the
/// remote was cut off" (sanitized; report lines carry only the ref
/// name and object ids, and `parse_report` prints its own `ng` reason
/// before refusing).
fn note_partial_report(stream: &Stream<'_>) {
    let bytes = stream.bytes();
    if bytes.is_empty() {
        return;
    }
    let mut buf = [0u8; 200];
    let text = sanitize(bytes, &mut buf);
    serial_println!("git: push: ssh: report truncated at the stream's end: {text}");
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
    // The section's terminator is the flush after the ref status;
    // everything after it (GitHub sends a second flush) is tolerated.
    // Once that flush is consumed the verdict **stands**: a stream end
    // from here on is `Done`, never `More` — `More` here would send the
    // run loop back to `recv`, and the stream-end that follows would be
    // misreported as "truncated" with a complete, accepted report in the
    // buffer (run #5's exact failure: this loop had no `Done` exit at
    // all, so `Section::Done` in the caller was dead code).
    let mut terminated = false;
    loop {
        match next_pkt(body, &mut pos) {
            PktStep::Flush => terminated = true,
            PktStep::More => {
                return if terminated {
                    // `More` now can only mean "the buffer ends here"
                    // (or holds a partial tail): the flush that ends
                    // the section was already consumed.
                    Section::Done(())
                } else {
                    // The terminating flush itself has not fully
                    // arrived — keep reading; if the stream ends
                    // before it, the caller refuses (fail-closed).
                    Section::More
                };
            }
            PktStep::Refused(reason) => return Section::Refused(reason),
            PktStep::Data(_) => {
                return Section::Refused(if terminated {
                    "trailing data after report-status"
                } else {
                    "report-status is not terminated by a flush"
                });
            }
        }
    }
}
