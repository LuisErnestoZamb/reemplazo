//! SSH milestones S2+S3 (+ S5's harness client) (docs/git-ssh-deps.md §B.4): full key exchange
//! over **one** TCP connection against `github.com:22` — banners →
//! `SSH_MSG_KEXINIT` negotiation (the smoke's `SSH_KEXINIT_OK`, at
//! the same point as S1) → `curve25519-sha256` KEX → `ssh-ed25519`
//! host-key signature verification **and pinning** → RFC4253 §7.2 key
//! derivation → `NEWKEYS` → encrypted `aes128/256-ctr` +
//! `hmac-sha2-256` → `SSH_MSG_SERVICE_REQUEST`/`ACCEPT` → a
//! `publickey`-method `none` auth probe whose
//! `SSH_MSG_USERAUTH_FAILURE` proves the whole path — the smoke's
//! `SSH_KEX_OK` — then (S3) the `publickey` exchange itself:
//! `SSH_MSG_USERAUTH_REQUEST` with an ed25519 key, first as the
//! RFC4252 §7 *probe* (boolean FALSE) and, when the server answers
//! `SSH_MSG_USERAUTH_PK_OK`, as the signed request (`session_id ||
//! probe`, ed25519) — then a clean close.
//!
//! All wire parsing/encoding lives in the `ssh-wire` crate
//! (from-scratch under dependency-policy exception (a) — justified in
//! docs/git-ssh-deps.md §B.2 and in that crate's docs; zero
//! dependencies for its shipped code, adversarially tested on the
//! host). This module drives the fourth TCP socket through the same
//! fail-closed, every-loop-bounded pattern as `netstack::plain_get_smoke`,
//! and implements [`ssh_wire::PacketProtector`] over audited
//! primitives only — SHA-256, HMAC-SHA256, AES-CTR, X25519, Ed25519
//! come from `sha2`/`hmac`/`aes`+`ctr`/`x25519-dalek`/`ed25519-dalek`
//! (§B.1, reviewed in the S2 commit); the KDF, mpint encoding, packet
//! framing and MAC composition are RFC glue, never hand-rolled crypto.
//!
//! Protocol shape (RFC4253 §8/§7.2/§6, RFC8731 §3, RFC8308):
//!
//! 1. banners: `V_C`/`V_S` are hashed **without** their CRLF (RFC4253
//!    §8: "CR and LF excluded"),
//! 2. KEXINIT exchange: `I_C`/`I_S` are the KEXINIT *payloads*
//!    (message byte included, no framing) hashed as `string`s — the
//!    exact construction OpenSSH's `kex_gen_hash` uses,
//! 3. `SSH_MSG_KEXDH_INIT` (our 32-byte X25519 public) →
//!    `SSH_MSG_KEXDH_REPLY` (`K_S`, `f`, signature), with `f` length-
//!    checked and the shared secret checked for all-zero (RFC8731 §3),
//! 4. `H = SHA256(string(V_C) || string(V_S) || string(I_C) ||
//!    string(I_S) || string(K_S) || string(e) || string(f) || mpint(K))`
//!    (e/f as `string`s per RFC8731, K as `mpint` per RFC8731 §3.1),
//! 5. verify the ed25519 signature over `H`, then pin the raw key
//!    against [`GITHUB_ED25519_KEY`] — both fail-closed,
//! 6. RFC4253 §7.2 KDF → IVs/keys/MAC keys; sequence numbers are
//!    per-direction and never reset (§6.4),
//! 7. `SSH_MSG_NEWKEYS` both ways (plaintext), then every packet is
//!    sealed: MAC over the *plaintext* packet with the sequence
//!    number, AES-CTR keystream continuous across packets (§6.3),
//! 8. tolerate `SSH_MSG_EXT_INFO` (RFC8308 — we offer `ext-info-c`),
//!    then service request/accept and the `none` auth probe,
//! 9. S3: the `publickey` probe with a per-boot ed25519 key (see
//!    [`AuthKey`]) — GitHub answers `USERAUTH_FAILURE` because that
//!    key is not registered anywhere, which is the expected boot
//!    outcome and still exercises the full request/blob/framing path;
//!    a registered key gets `USERAUTH_PK_OK`, the signed request goes
//!    out, and `USERAUTH_SUCCESS` follows (the same code path the
//!    manual `ssh-auth` builtin drives with a real key).
//!
//! S5 adds the **client half of the two-VM sshd proof**:
//! [`probe_server`] dials a peer `sshd` at the slirp gateway
//! (`10.0.2.2:2222`, QEMU `hostfwd`), trusts that peer's host key
//! **for the session only** (TOFU — the signature is verified against
//! the presented key and the key plus its SHA-256 fingerprint are
//! printed, but nothing is persisted), authenticates with the seed on
//! this VM's disk and execs one command on a `session` channel,
//! printing `SSHD_OK` and `SSHD_EXEC_OK` when the bytes come back.
//! A persisted `known_hosts` and the "host key changed" warning need
//! the filesystem milestone.
//!
//! Refused lines/packets/MACs print `FATAL: ssh: …` and halt: an SSH
//! client that skips a malformed byte — or accepts a bad tag — is a
//! client that lies about what the server said. Key material (the
//! shared secret `K`, every derived key, the private scalar, the
//! ed25519 seed) is never printed or logged; only public blobs and
//! their SHA-256 fingerprints are.

mod auth;
mod transport;

pub(crate) use auth::{AuthWire, Channel, Event, Stream, print_public_key};
#[allow(unused_imports)] // Compatibility re-export; Direction owns the live use.
pub(crate) use transport::AesCtr;
pub(crate) use transport::{
    Chunk, Derived, Direction, direction, fill_random, hash_string, kdf_checked, recv_ready,
    sanitize,
};
use transport::{
    choice_bytes, consume_plain, fatal, handle_ext_info, kdf_or_fatal, recv_enc, recv_plain,
    send_all, send_plain, send_sealed,
};

use crate::clock;
use crate::netstack::{OP_DEADLINE_MS, Stack};
use core::ptr::addr_of_mut;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::Ipv4Address;
use x25519_dalek::{PublicKey, StaticSecret};

/// Local port of the SSH connection: a socket in TIME-WAIT cannot be
/// reused for 10 s, so every sequential connection owns a port (plain
/// HTTP 49152, robots TLS 49160, git TLS 49161, ssh 49162).
const LOCAL_PORT: u16 = 49162;
/// The IANA `ssh` port.
const REMOTE_PORT: u16 = 22;
/// The sshd harness' guest-side listener port (S5).
const SSHD_PROBE_PORT: u16 = 2222;
/// Local port of the S5 probe connection: its own socket (TIME-WAIT),
/// like every sequential connection here.
const PROBE_LOCAL_PORT: u16 = 49167;
/// Local port of the G7 real-push connection (`git_ssh`, on the S5
/// probe's socket `tcp9` — that lane's probe never runs when a push
/// config is present, so the socket is free and this tuple is unique).
const PUSH_LOCAL_PORT: u16 = 49170;
/// Overall retry window for the S5 probe while the peer VM's sshd is
/// still booting (`cargo xtask smoke-ssh` starts both VMs at once).
///
/// The deadline is **checked between attempts**, not inside one: an
/// attempt that starts before the deadline is never truncated. So the
/// *enforced* wall-clock bound is `PROBE_RETRY_MS` plus one in-flight
/// attempt's `connect()` deadline (`OP_DEADLINE_MS`, 10 s) plus one
/// in-flight attempt's `PROBE_LIVENESS_MS` (10 s) — at most **50 s**,
/// not 30 s. Only the all-silent path can reach that bound (a peer
/// that answers breaks the loop at once), and xtask's client-VM budget
/// is 90 s, so the worst case still fits.
///
/// Thirty seconds covers several 10 s pre-banner attempts plus pauses,
/// while leaving room for the client's ~30 s boot chain and the local
/// session inside xtask's 90 s client-VM budget.
const PROBE_RETRY_MS: u64 = 30_000;
/// Per-attempt wait, after `connect()` succeeded, for the peer's first
/// byte or its close. Silence is **not** evidence of life: slirp's
/// `hostfwd` can complete the host-side handshake while the guest has
/// no listener, and the guest's RST may be delayed until its next
/// `poll`. After this bounded wait the stale socket is aborted and the
/// whole connection retried. Ten seconds matches the other network
/// operation deadlines and absorbs several seconds of VM skew.
const PROBE_LIVENESS_MS: u64 = 10_000;
/// Receive buffer for the whole connection: every server packet
/// (plaintext or encrypted) is accumulated here, bounded — GitHub's
/// packets are all well under 1 KiB, a declared packet that could not
/// fit (plus its 32-byte tag) is refused from the header alone, and
/// `Incomplete` at a full buffer is fatal, never an unbounded read.
/// `pub(crate)`: `git_ssh`'s channel `max_packet` is compile-time tied
/// to this bound.
pub(crate) const RX_CAP: usize = 4096;
/// Wire bytes reaching the log are copied through this as printable
/// ASCII first (same log-injection reasoning as `git.rs::sanitize`).
const SANITIZE_CAP: usize = 200;
/// How many `SSH_MSG_USERAUTH_BANNER` packets an auth step tolerates
/// before the real answer (RFC4252 §5.4 has no limit; a server that
/// sends more than this is not answering).
const AUTH_BANNER_MAX: usize = 4;

/// Single-use connection receive buffer (the `READ_STORAGE` idiom:
/// written once by `kex_smoke` on a single core; IRQ0 never touches
/// it).
static mut RX: [u8; RX_CAP] = [0; RX_CAP];

/// github.com's pinned `ssh-ed25519` host key (raw 32 bytes).
///
/// Obtained 2026-11-21 from two independent sources that agree:
/// - `ssh-keyscan -t ed25519 github.com` → blob
///   `AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl`
///   (51-byte blob = `string "ssh-ed25519" || string` key), whose
///   SHA256 fingerprint I computed myself (base64, no padding):
///   `SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU` — matching
///   both `ssh-keygen -lf` on the scan and
/// - GitHub's published fingerprints page
///   (docs.github.com/…/githubs-ssh-key-fingerprints), which lists the
///   identical `SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU`
///   (Ed25519) **and** the identical known_hosts line.
///
/// Key rotation fails the smoke loudly — the same class of fail-closed
/// check as the TLS root pin (`tls::usertrust_ecc_ca.der`). Generic
/// TOFU/`known_hosts` needs the filesystem milestone (`ssh-key`
/// parsing is S3, post-heap).
const GITHUB_ED25519_KEY: [u8; 32] = [
    0xe3, 0x2a, 0xaa, 0x79, 0x15, 0xce, 0xb9, 0xb4, 0x49, 0xd1, 0xba, 0x50, 0xea, 0x2a, 0x28, 0xbb,
    0x1a, 0x6e, 0x01, 0xf9, 0x0b, 0xda, 0x24, 0x5a, 0x2d, 0x1d, 0x87, 0x69, 0x7d, 0x18, 0xa2, 0x65,
];

/// SSH S2/S3: one connection, every phase bounded, every refusal fatal.
/// Prints `SSH_KEXINIT_OK` at the S1 point (negotiation agreed) and
/// `SSH_KEX_OK` once the `none` auth probe has come back as
/// `SSH_MSG_USERAUTH_FAILURE` over the encrypted channel — then runs
/// the S3 `publickey` exchange and closes. The boot smoke's key is
/// ephemeral, so the auth verdict is `USERAUTH_FAILURE` (see
/// [`AuthKey`]); the manual `ssh-auth` path passes a real seed.
pub fn kex_smoke(stack: &mut Stack, ip: Ipv4Address) {
    let ep = Endpoint::github(ip, stack.tcp4_handle);
    if let Err(e) = connect(stack, &ep) {
        fatal(e);
    }
    session(stack, &ep, AuthKey::Ephemeral, true, Job::AuthOnly)
}

/// Manual S3 path (`ssh-auth <seed>` in the shell): authenticate to
/// github.com with an operator-supplied ed25519 seed. Same code as the
/// boot path — the only differences are where the seed comes from and
/// that no smoke markers are printed. A successful run prints
/// `ssh: authenticated with publickey (ssh-ed25519)` and closes the
/// connection (the session channel / `exec` is S4).
///
/// Fail-soft entry points only (no DNS answer → one line, return); the
/// wire phases keep S2's fail-closed `FATAL` behaviour.
pub fn auth_cmd(stack: &mut Stack, seed: [u8; 32]) {
    let Some(ip) = stack.resolve("github.com") else {
        serial_println!("ssh-auth: no DNS answer for github.com (network up?)");
        return;
    };
    let ep = Endpoint::github(ip, stack.tcp4_handle);
    if let Err(e) = connect(stack, &ep) {
        serial_println!(
            "ssh-auth: {e} (a previous connection may still be in TIME-WAIT, retry in ~10 s)"
        );
        return;
    }
    session(stack, &ep, AuthKey::Seed(seed), false, Job::AuthOnly);
}

/// The SSH server proof harness' client (docs/git-ssh-deps.md §B.4 row
/// S5): connect to the peer VM's sshd at the slirp gateway
/// (`10.0.2.2:2222` — QEMU's `hostfwd` on the container loopback
/// forwards it to the server VM's guest :2222), authenticate with the
/// key on this VM's disk, `exec echo SSHD_EXEC_OK` and print the
/// returned bytes. Prints `SSHD_OK` once authenticated and
/// `SSHD_EXEC_OK` once the exec output came back intact — the
/// `cargo xtask smoke-ssh` markers.
///
/// Connect is **retried** within [`PROBE_RETRY_MS`]: both VMs boot
/// concurrently, so the server may still be a few seconds away from
/// serving. Only pre-banner failures are retried: a connect that never
/// establishes, a connection that closes with zero bytes queued, and
/// an established connection that stays silent for
/// [`PROBE_LIVENESS_MS`]. The last two cover slirp's `hostfwd`, which
/// accepts the host-side handshake even when the guest has no listener.
/// A queued byte hands the connection to `session`; everything after
/// the peer's banner started keeps S2/S3's fail-closed `FATAL` policy —
/// a broken handshake must fail the smoke loudly, not be retried.
pub fn probe_server(stack: &mut Stack, seed: [u8; 32]) {
    let ep = Endpoint::loopback_sshd(stack.tcp9_handle);
    let deadline = clock::now_ms() + PROBE_RETRY_MS;
    loop {
        match connect(stack, &ep) {
            Ok(()) => {}
            Err(e) => {
                // A timed-out SYN may still be in flight. Reset it
                // before the pause so it cannot become a half-dead
                // connection while the next attempt is being prepared.
                abort_probe(stack, &ep);
                if clock::now_ms() > deadline {
                    serial_println!("sshd-probe: {e} (peer sshd never came up)");
                    fatal("timeout connecting to the peer sshd");
                }
                serial_println!("sshd-probe: {e}; retrying");
                probe_pause(stack);
                continue;
            }
        }
        let reason = match probe_pre_banner(stack, &ep) {
            PreBanner::Answered => break,
            PreBanner::Closed => "peer closed before the banner",
            PreBanner::Silent => "peer silent before the banner (stale connection aborted)",
        };

        // Both retryable shapes abandon this socket immediately. The
        // next `connect` sees `Closed`, so its own guarded abort is a
        // no-op rather than a second RST. `abort_probe` checks the state
        // explicitly because smoltcp's `is_open` is false for TimeWait.
        abort_probe(stack, &ep);
        if clock::now_ms() > deadline {
            serial_println!("sshd-probe: {reason}; retry budget exhausted");
            fatal("timeout waiting for the peer sshd before the banner");
        }
        serial_println!("sshd-probe: {reason}; retrying");
        probe_pause(stack);
    }
    session(stack, &ep, AuthKey::Seed(seed), false, Job::Probe);
}

/// G7 — the **real** push over SSH (`cargo xtask smoke-git-real`):
/// dial github.com:22, run the whole authenticated session with the
/// operator's staged ed25519 seed ([`crate::keyfile::PushConfig`]) and
/// hand the live channel to [`crate::git_ssh::receive_pack`], which
/// execs `git-receive-pack '<repo>'` and drives the advertisement /
/// command list + pack / report-status exchange.
///
/// `GIT_SSH_DIAL_OK` is printed once the TCP connection is
/// established; `GIT_SSH_AUTH_OK` after `USERAUTH_SUCCESS`, and the
/// three push markers come from `git_ssh` itself. Every refusal —
/// refused auth, refused channel, malformed advertisement, a pack over
/// its cap, a timeout — is a `FATAL: …` + halt, never a partial push.
pub(crate) fn receive_pack(
    stack: &mut Stack,
    ip: Ipv4Address,
    cfg: &crate::keyfile::PushConfig,
    drive: &crate::ata::Drive,
) {
    let ep = Endpoint::push(ip, stack.tcp9_handle);
    if let Err(e) = connect(stack, &ep) {
        fatal(e);
    }
    // machine-checked by `cargo xtask smoke-git-real`
    serial_println!("GIT_SSH_DIAL_OK");
    session(
        stack,
        &ep,
        AuthKey::Seed(cfg.seed),
        false,
        Job::GitPush { cfg, drive },
    );
}

/// Bounded pause between probe retries (`PROBE_RETRY_MS` is the real
/// bound; the pause just keeps the log readable).
fn probe_pause(stack: &mut Stack) {
    let pause = clock::now_ms() + 500;
    while clock::now_ms() < pause {
        stack.poll();
    }
}

/// Abandon one failed pre-banner attempt before retrying. smoltcp
/// 0.14's `is_open()` is false for **both** `Closed` and `TimeWait`, so
/// testing it would miss the latter. Abort every non-`Closed` state;
/// afterwards the guarded reset at the start of [`connect`] is a no-op,
/// which prevents a second RST.
fn abort_probe(stack: &mut Stack, ep: &Endpoint) {
    let sock = stack.sockets.get_mut::<tcp::Socket>(ep.handle);
    if sock.state() != tcp::State::Closed {
        sock.abort();
    }
}

/// The only three ways a pre-banner probe may end. The order of the
/// checks in [`probe_pre_banner`] matters: queued bytes win even if the
/// peer has already closed, because `session` must parse the bytes that
/// did arrive and fail closed on any truncation.
enum PreBanner {
    /// At least one byte is queued: the server's banner has started.
    Answered,
    /// Closed/reset (or orderly receive shutdown) with no bytes queued.
    Closed,
    /// Still able to receive, but no byte arrived before the deadline.
    Silent,
}

/// Classify the connection `connect()` just established without
/// consuming any bytes (`recv_queue()` only counts what is queued).
///
/// A queued byte means the banner started: `session` owns the
/// connection from there, and every later failure keeps its fail-closed
/// `FATAL`. A close with an empty receive buffer is the reset/FIN shape
/// `recv_ready` reports as `Chunk::Closed`, so the whole connect may be
/// retried. An open socket that remains silent for
/// [`PROBE_LIVENESS_MS`] is retryable too — treating that silence as a
/// live banner was the race that let a delayed RST reach `session` and
/// kill the lane. No other post-handshake outcome is converted into a
/// retry.
fn probe_pre_banner(stack: &mut Stack, ep: &Endpoint) -> PreBanner {
    let deadline = clock::now_ms() + PROBE_LIVENESS_MS;
    loop {
        stack.poll();
        {
            let sock = stack.sockets.get::<tcp::Socket>(ep.handle);
            if sock.recv_queue() > 0 {
                return PreBanner::Answered;
            }
            if matches!(sock.state(), tcp::State::Closed | tcp::State::TimeWait) || !sock.may_recv()
            {
                return PreBanner::Closed;
            }
        }
        if clock::now_ms() > deadline {
            return PreBanner::Silent;
        }
    }
}

/// Where a session connects and what host-key policy it applies. The
/// boot/manual GitHub paths pin; only the two-VM sshd harness accepts a
/// key it has never seen (see [`HostKey::Tofu`]).
struct Endpoint {
    ip: Ipv4Address,
    port: u16,
    local_port: u16,
    host_key: HostKey,
    handle: SocketHandle,
}

/// Host-key policy for one connection.
enum HostKey {
    /// The raw ed25519 key must equal this pin (github.com).
    Pinned([u8; 32]),
    /// Trust-on-first-use **for this session only**: the signature is
    /// verified against the key the server presented (so the peer
    /// proved possession of the private half), the key and its
    /// fingerprint are printed so the operator sees what was trusted,
    /// and nothing is persisted. A `known_hosts` file plus the
    /// "host key changed!" warning needs the filesystem milestone —
    /// see docs/git-ssh-deps.md §B.4 row S5.
    Tofu,
}

impl Endpoint {
    fn github(ip: Ipv4Address, handle: SocketHandle) -> Self {
        Endpoint {
            ip,
            port: REMOTE_PORT,
            local_port: LOCAL_PORT,
            host_key: HostKey::Pinned(GITHUB_ED25519_KEY),
            handle,
        }
    }

    /// The sshd harness peer: QEMU's slirp gateway is the container's
    /// loopback, where the server VM's `hostfwd` listens on :2222.
    fn loopback_sshd(handle: SocketHandle) -> Self {
        Endpoint {
            ip: Ipv4Address::new(
                net::SLIRP_GATEWAY[0],
                net::SLIRP_GATEWAY[1],
                net::SLIRP_GATEWAY[2],
                net::SLIRP_GATEWAY[3],
            ),
            port: SSHD_PROBE_PORT,
            local_port: PROBE_LOCAL_PORT,
            host_key: HostKey::Tofu,
            handle,
        }
    }

    /// The G7 real push ([`crate::git_ssh`]): github.com on its IANA
    /// port, over the S5 probe's socket (`tcp9` — the probe never
    /// runs when a push config is present), local port
    /// [`PUSH_LOCAL_PORT`]. The host key is the **pinned** GitHub key,
    /// which subsumes the harness' TOFU policy: the signature is
    /// verified against the presented key (the peer proved possession)
    /// **and** that key equals the pin taken from GitHub's published
    /// fingerprints. Nothing is persisted — `known_hosts` still needs
    /// the filesystem milestone, exactly as TOFU would.
    fn push(ip: Ipv4Address, handle: SocketHandle) -> Self {
        Endpoint {
            ip,
            port: REMOTE_PORT,
            local_port: PUSH_LOCAL_PORT,
            host_key: HostKey::Pinned(GITHUB_ED25519_KEY),
            handle,
        }
    }
}

/// Once per connect attempt: reset a stale socket, dial and wait for
/// `Established`. Every failure is a bounded, printable reason — the
/// caller decides whether that is fatal (boot/manual) or retryable
/// (the two-VM probe).
fn connect(stack: &mut Stack, ep: &Endpoint) -> Result<(), &'static str> {
    {
        let sock = stack.sockets.get_mut::<tcp::Socket>(ep.handle);
        if sock.is_open() {
            sock.abort(); // RST: no TIME-WAIT, so the retry is immediate
        }
        if sock
            .connect(stack.iface.context(), (ep.ip, ep.port), ep.local_port)
            .is_err()
        {
            return Err("tcp connect rejected (local port busy?)");
        }
    }
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        stack.poll();
        match stack.sockets.get::<tcp::Socket>(ep.handle).state() {
            tcp::State::Established => {
                serial_println!("ssh: connected to {}:{}", ep.ip, ep.port);
                return Ok(());
            }
            tcp::State::Closed if clock::now_ms() + 50 < deadline => {
                // A RST (peer not listening yet) closes the socket;
                // report it rather than spin to the deadline.
                return Err("tcp connection reset before establishment");
            }
            _ => {}
        }
        if clock::now_ms() > deadline {
            return Err("tcp connect timeout");
        }
    }
}

/// Where the ed25519 seed for the S3 `publickey` exchange comes from.
///
/// - [`AuthKey::Ephemeral`] (the boot path): a fresh key per boot from
///   the kernel CSPRNG. It is deliberately **not** registered on
///   GitHub, so GitHub answers `SSH_MSG_USERAUTH_FAILURE` — the
///   expected, non-fatal verdict that still proves the request
///   encoding, the blob shapes and the encrypted framing on every
///   boot.
/// - [`AuthKey::Seed`] (the manual `ssh-auth` builtin): a real key
///   whose public half is registered on the account. GitHub then
///   answers `SSH_MSG_USERAUTH_PK_OK`, the signed request
///   (`session_id || probe`, ed25519 per RFC4252 §7) goes out, and
///   `SSH_MSG_USERAUTH_SUCCESS` follows — the *same* code path, which
///   is how full end-to-end auth is verified without embedding any
///   secret in this repository.
///
/// The seed is secret key material: it is copied into a `SigningKey`
/// and the local copy is scrubbed best-effort (a dead store LLVM is
/// free to elide — the real guarantee is what *does* hold: the seed is
/// never printed, formatted, hashed into a log line or stored anywhere
/// outside the `SigningKey`).
enum AuthKey {
    Ephemeral,
    Seed([u8; 32]),
}

/// What the connection does **after** authentication succeeds.
///
/// - [`Job::AuthOnly`]: nothing (the boot/manual GitHub paths, which
///   prove the key exchange and stop).
/// - [`Job::Probe`]: the S5 two-VM proof — exec the fixed `echo` and
///   gate on `SSHD_EXEC_OK` ([`auth::exec_step`]).
/// - [`Job::GitPush`]: G7 — exec `git-receive-pack` and run the real
///   push protocol ([`crate::git_ssh`]), driven through the same
///   session channel as the probe.
enum Job<'a> {
    AuthOnly,
    Probe,
    GitPush {
        cfg: &'a crate::keyfile::PushConfig,
        drive: &'a crate::ata::Drive,
    },
}

fn session(stack: &mut Stack, ep: &Endpoint, keys: AuthKey, markers: bool, job: Job<'_>) {
    let handle = ep.handle;

    // SAFETY: single-use static (see `RX`); single core and the IRQ0
    // handler never touch it.
    let rx = unsafe { &mut *addr_of_mut!(RX) };
    let mut got = 0usize;

    // 2. Our banner first (RFC4253 §4.2), then the server's line into
    //    the 255-byte bound, CRLF included.
    send_all(stack, handle, ssh_wire::OUR_BANNER);
    let mut line = [0u8; ssh_wire::BANNER_MAX];
    let mut line_got = 0usize;
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    let (consumed, ident) = loop {
        match recv_ready(stack, handle, &mut line[line_got..]) {
            Chunk::Ready(n) => line_got += n,
            Chunk::Closed => fatal("connection closed before the server banner"),
            Chunk::Idle => {}
        }
        match ssh_wire::decode_banner(&line[..line_got]) {
            ssh_wire::BannerStep::Incomplete => {}
            ssh_wire::BannerStep::Failed(e) => {
                serial_println!("ssh: bad server banner: {e:?}");
                crate::halt();
            }
            ssh_wire::BannerStep::Done { consumed, ident } => break (consumed, ident),
        }
        if clock::now_ms() > deadline {
            fatal("timeout waiting for the server banner");
        }
    };
    let mut sbuf = [0u8; SANITIZE_CAP];
    let banner = sanitize(ident, &mut sbuf);
    serial_println!("ssh: server: {banner}");

    // Exchange-hash prefix: V_C/V_S as `string`s, **without** their
    // CRLF (RFC4253 §8: "CR and LF excluded").
    let mut xh = Sha256::new();
    let v_c = ssh_wire::OUR_BANNER
        .strip_suffix(b"\r\n")
        .unwrap_or(ssh_wire::OUR_BANNER);
    hash_string(&mut xh, v_c);
    hash_string(&mut xh, ident);

    // Bytes past the CRLF may already hold the server's KEXINIT (a
    // server may pipeline banner + first packet) — keep them.
    let leftover = line_got - consumed;
    if leftover > 0 {
        rx[..leftover].copy_from_slice(&line[consumed..line_got]);
        got = leftover;
    }

    // Sequence numbers: per-direction, starting at zero for each
    // side's first packet, incremented after every packet regardless
    // of encryption (RFC4253 §6.4) — never reset, never shared.
    let mut seq_tx = 0u32;
    let mut seq_rx = 0u32;

    // 3. Our KEXINIT — cookie from the CSPRNG (RFC4253 §7.1 "RANDOM
    //    values"; never zeros — see entropy.rs).
    let mut cookie = [0u8; 16];
    for word in cookie.chunks_mut(4) {
        word.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
    }
    let mut wire = [0u8; ssh_wire::KEXINIT_WIRE_MAX];
    let Some(wire_len) = ssh_wire::encode_kexinit(&cookie, &mut wire) else {
        fatal("our KEXINIT does not fit the buffer");
    };
    // I_C = the entire KEXINIT payload as sent (message byte included,
    // no framing) — hashed as a `string`, exactly like OpenSSH's
    // `kex_gen_hash` "fake header" (RFC4253 §8: "the payload of the
    // client's SSH_MSG_KEXINIT").
    match ssh_wire::decode_packet(&wire[..wire_len]) {
        ssh_wire::PacketStep::Done { payload, .. } => hash_string(&mut xh, payload),
        _ => fatal("our KEXINIT does not decode (encoder bug)"),
    }
    send_all(stack, handle, &wire[..wire_len]);
    seq_tx += 1;

    // 4. The server's KEXINIT: accumulate (smoltcp hands us whatever
    //    is ready), validate framing on every step, hash I_S, then
    //    intersect per RFC4253 §7.1 — refuse to continue unless every
    //    §B.3 must-have was agreed (`FATAL`, never "continue anyway").
    let (s, e, consumed) = recv_plain(stack, handle, rx, &mut got, ssh_wire::BLOCK_SIZE);
    let negotiated = {
        let Some(payload) = rx.get(s..e) else {
            fatal("server KEXINIT payload range out of bounds");
        };
        hash_string(&mut xh, payload);
        let server = match ssh_wire::parse_kexinit(payload) {
            Ok(k) => k,
            Err(err) => {
                serial_println!("ssh: malformed KEXINIT: {err:?}");
                crate::halt();
            }
        };
        let negotiated = ssh_wire::intersect(&server);
        if let Err(missing) = ssh_wire::check_must_have(&negotiated) {
            // Fail closed — and say what the server actually offered
            // (sanitized, bounded) so the failure is diagnosable.
            let mut offered = [0u8; SANITIZE_CAP];
            let lists: [(&str, &[u8]); 8] = [
                ("kex", server.kex_algorithms),
                ("host key", server.server_host_key_algorithms),
                ("enc c2s", server.encryption_algorithms_c2s),
                ("enc s2c", server.encryption_algorithms_s2c),
                ("mac c2s", server.mac_algorithms_c2s),
                ("mac s2c", server.mac_algorithms_s2c),
                ("comp c2s", server.compression_algorithms_c2s),
                ("comp s2c", server.compression_algorithms_s2c),
            ];
            for (label, list) in lists {
                let names = sanitize(list, &mut offered);
                serial_println!("ssh: server offers {label}: {names}");
            }
            let need = missing.as_str();
            serial_println!("ssh: no agreement on {need}");
            fatal("algorithm negotiation failed");
        }
        // Print the agreed algorithms — sanitize into stack buffers
        // first (side-effect-free macro arguments, log-injection guard).
        let mut a = [0u8; 64];
        let mut b = [0u8; 64];
        let v = sanitize(choice_bytes(negotiated.kex), &mut a);
        serial_println!("ssh: negotiated kex: {v}");
        let v = sanitize(choice_bytes(negotiated.host_key), &mut a);
        serial_println!("ssh: negotiated host key: {v}");
        let c2s = sanitize(choice_bytes(negotiated.enc_c2s), &mut a);
        let s2c = sanitize(choice_bytes(negotiated.enc_s2c), &mut b);
        serial_println!("ssh: negotiated enc: {c2s} (c2s) / {s2c} (s2c)");
        let c2s = sanitize(choice_bytes(negotiated.mac_c2s), &mut a);
        let s2c = sanitize(choice_bytes(negotiated.mac_s2c), &mut b);
        serial_println!("ssh: negotiated mac: {c2s} (c2s) / {s2c} (s2c)");
        let c2s = sanitize(choice_bytes(negotiated.comp_c2s), &mut a);
        let s2c = sanitize(choice_bytes(negotiated.comp_s2c), &mut b);
        serial_println!("ssh: negotiated compression: {c2s} (c2s) / {s2c} (s2c)");
        negotiated
    };
    consume_plain(rx, &mut got, consumed);
    seq_rx += 1;

    if markers {
        // machine-checked by `cargo xtask smoke`
        serial_println!("SSH_KEXINIT_OK");
    }

    // 5. SSH_MSG_KEXDH_INIT: a fresh X25519 keypair per connection
    //    from the boot CSPRNG (32 bytes = 8 draws — never
    //    `random_from_rng`, which would drag in rand_core feature/
    //    version juggling; docs §B.1).
    let mut priv_bytes = [0u8; 32];
    for chunk in priv_bytes.chunks_mut(4) {
        chunk.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
    }
    let secret = StaticSecret::from(priv_bytes);
    let e_bytes = *PublicKey::from(&secret).as_bytes();
    let mut payload = [0u8; 64];
    let Some(plen) = ssh_wire::kexdh_init_payload(&e_bytes, &mut payload) else {
        fatal("KEXDH_INIT does not fit the buffer");
    };
    send_plain(stack, handle, &payload[..plen], ssh_wire::BLOCK_SIZE);
    seq_tx += 1;

    // 6. SSH_MSG_KEXDH_REPLY: parse + DH + finish H + verify the
    //    signature + pin the host key + derive every key, all while
    //    the reply payload is borrowed.
    let key_len_c2s = match negotiated.enc_c2s {
        Some("aes256-ctr") => 32usize,
        _ => 16,
    };
    let key_len_s2c = match negotiated.enc_s2c {
        Some("aes256-ctr") => 32usize,
        _ => 16,
    };
    let (s, e, consumed) = recv_plain(stack, handle, rx, &mut got, ssh_wire::BLOCK_SIZE);
    let (derived, session_id) = {
        let Some(payload) = rx.get(s..e) else {
            fatal("KEXDH_REPLY payload range out of bounds");
        };
        let reply = match ssh_wire::parse_kexdh_reply(payload) {
            Ok(r) => r,
            Err(err) => {
                serial_println!("ssh: malformed KEXDH_REPLY: {err:?}");
                crate::halt();
            }
        };
        // Lengths were validated by the parser (32/32/64); the
        // conversions are still checked, never unwrapped.
        let Ok(f_arr) = <[u8; 32]>::try_from(reply.f) else {
            fatal("server public value is not 32 bytes");
        };
        let Ok(hk_arr) = <[u8; 32]>::try_from(reply.host_key_bytes) else {
            fatal("server host key is not 32 bytes");
        };
        let Ok(sig_arr) = <[u8; 64]>::try_from(reply.signature_bytes) else {
            fatal("server signature is not 64 bytes");
        };

        // X25519 with the audited dalek crate; RFC8731 §3: abort on
        // an all-zero shared secret (small-order server value).
        let shared = secret.diffie_hellman(&PublicKey::from(f_arr));
        if ssh_wire::ct_eq(shared.as_bytes(), &[0u8; 32]) {
            fatal("all-zero shared secret (small-order server value)");
        }

        // H = SHA256(string(V_C) || string(V_S) || string(I_C) ||
        //     string(I_S) || string(K_S) || string(e) || string(f) ||
        //     mpint(K)) — V_* and I_* were hashed during the phases
        //     above; e/f are `string`s (RFC8731), K is `mpint`
        //     (RFC8731 §3.1: big-endian, high bit handled).
        hash_string(&mut xh, reply.host_key);
        hash_string(&mut xh, &e_bytes);
        hash_string(&mut xh, reply.f);
        let mut kbuf = [0u8; 40];
        let Some(klen) = ssh_wire::encode_mpint(shared.as_bytes(), &mut kbuf) else {
            fatal("shared secret does not fit the mpint buffer");
        };
        xh.update(&kbuf[..klen]);
        let h: [u8; 32] = xh.finalize().into();

        // Host-key verification first, then pinning — both
        // fail-closed. The signature is over H itself (Ed25519
        // signs the message directly; RFC4253 §8).
        let vk = match VerifyingKey::from_bytes(&hk_arr) {
            Ok(vk) => vk,
            Err(_) => fatal("server host key is not a valid ed25519 key"),
        };
        if vk.verify(&h, &Signature::from_bytes(&sig_arr)).is_err() {
            fatal("host key signature does not verify over the exchange hash");
        }
        match ep.host_key {
            HostKey::Pinned(key) => {
                if hk_arr != key {
                    fatal("server host key does not match the pinned github.com key");
                }
                serial_println!("ssh: host key verified (ssh-ed25519, pinned)");
                // Same observable as the TOFU arm — the operator sees
                // *what* was accepted; only the trust decision differs
                // (pin ≠ first-use).
                print_public_key("ssh: pinned host key", reply.host_key);
            }
            HostKey::Tofu => {
                // The signature was verified against the presented
                // key, so the peer proved possession of the private
                // half. Print what we accepted — never persist it.
                serial_println!("ssh: host key verified (ssh-ed25519, TOFU)");
                print_public_key("ssh: TOFU host key (session only)", reply.host_key);
            }
        }

        // RFC4253 §7.2: six derivations, session_id = H for the
        // first (only) key set.
        let k = shared.as_bytes();
        let mut d = Derived {
            iv_c2s: [0; 16],
            iv_s2c: [0; 16],
            key_c2s: [0; 32],
            key_s2c: [0; 32],
            mac_c2s: [0; 32],
            mac_s2c: [0; 32],
            key_len_c2s,
            key_len_s2c,
        };
        kdf_or_fatal(b'A', k, &h, &mut d.iv_c2s);
        kdf_or_fatal(b'B', k, &h, &mut d.iv_s2c);
        kdf_or_fatal(b'C', k, &h, &mut d.key_c2s[..key_len_c2s]);
        kdf_or_fatal(b'D', k, &h, &mut d.key_s2c[..key_len_s2c]);
        kdf_or_fatal(b'E', k, &h, &mut d.mac_c2s);
        kdf_or_fatal(b'F', k, &h, &mut d.mac_s2c);
        (d, h)
    };
    consume_plain(rx, &mut got, consumed);
    seq_rx += 1;

    // 7. NEWKEYS both ways: ours goes out plaintext and everything
    //    after it is sealed (RFC4253 §7.3); the server's arrives
    //    plaintext and flips the receive side. Whatever bytes follow
    //    it in the buffer (a pipelined encrypted EXT_INFO) stay
    //    undecrypted — `EncryptedRx` picks them up from offset zero.
    send_plain(
        stack,
        handle,
        &[ssh_wire::SSH_MSG_NEWKEYS],
        ssh_wire::BLOCK_SIZE,
    );
    seq_tx += 1;
    let (s, e, consumed) = recv_plain(stack, handle, rx, &mut got, ssh_wire::BLOCK_SIZE);
    {
        let Some(payload) = rx.get(s..e) else {
            fatal("NEWKEYS payload range out of bounds");
        };
        if payload.len() != 1 || payload.first() != Some(&ssh_wire::SSH_MSG_NEWKEYS) {
            serial_println!("ssh: expected a bare SSH_MSG_NEWKEYS from the server");
            crate::halt();
        }
    }
    consume_plain(rx, &mut got, consumed);
    seq_rx += 1;

    // Keys live from each side's NEWKEYS on — ours already went out,
    // the server's just arrived.
    let mut tx_dir = direction(
        &derived.key_c2s[..derived.key_len_c2s],
        &derived.iv_c2s,
        derived.mac_c2s,
    );
    let mut rx_dir = direction(
        &derived.key_s2c[..derived.key_len_s2c],
        &derived.iv_s2c,
        derived.mac_s2c,
    );
    let mut enc_rx = ssh_wire::EncryptedRx::new(&mut rx[..], got);

    // 8. Encrypted SSH_MSG_SERVICE_REQUEST → expect (possibly after
    //    an RFC8308 EXT_INFO) SSH_MSG_SERVICE_ACCEPT for
    //    "ssh-userauth".
    let mut payload = [0u8; 64];
    let Some(plen) = ssh_wire::service_request_payload(&mut payload) else {
        fatal("SERVICE_REQUEST does not fit the buffer");
    };
    send_sealed(stack, handle, &payload[..plen], &mut tx_dir, seq_tx);
    seq_tx += 1;

    #[derive(PartialEq, Eq)]
    enum SvcStep {
        ExtInfo,
        Accepted,
    }
    loop {
        let (s, e) = recv_enc(stack, handle, &mut enc_rx, &mut rx_dir, seq_rx);
        let step = {
            let bytes = enc_rx.bytes();
            let Some(p) = bytes.get(s..e) else {
                fatal("encrypted payload range out of bounds");
            };
            let Some(&msg) = p.first() else {
                fatal("empty encrypted payload");
            };
            match msg {
                // RFC8308: GitHub may answer our `ext-info-c` signal
                // with EXT_INFO as the first encrypted packet.
                ssh_wire::SSH_MSG_EXT_INFO => {
                    handle_ext_info(p);
                    SvcStep::ExtInfo
                }
                ssh_wire::SSH_MSG_SERVICE_ACCEPT => match ssh_wire::parse_service_accept(p) {
                    Ok(name) if name == b"ssh-userauth" => SvcStep::Accepted,
                    Ok(_) => fatal("SERVICE_ACCEPT names a different service"),
                    Err(err) => {
                        serial_println!("ssh: malformed SERVICE_ACCEPT: {err:?}");
                        crate::halt();
                    }
                },
                other => {
                    serial_println!("ssh: unexpected message {other} before SERVICE_ACCEPT");
                    crate::halt();
                }
            }
        };
        enc_rx.consume();
        seq_rx += 1;
        if step == SvcStep::Accepted {
            break;
        }
    }

    // 9. The `none` auth probe: user "git", method "none" — GitHub
    //    never accepts it, so SSH_MSG_USERAUTH_FAILURE with
    //    partial_success = false IS the success signal (any other
    //    message, especially USERAUTH_SUCCESS, is fatal: something
    //    would be very wrong).
    let mut payload = [0u8; 64];
    let Some(plen) = ssh_wire::userauth_none_payload(&mut payload) else {
        fatal("USERAUTH_REQUEST does not fit the buffer");
    };
    send_sealed(stack, handle, &payload[..plen], &mut tx_dir, seq_tx);
    seq_tx += 1;
    let (s, e) = recv_enc(stack, handle, &mut enc_rx, &mut rx_dir, seq_rx);
    {
        let bytes = enc_rx.bytes();
        let Some(p) = bytes.get(s..e) else {
            fatal("encrypted payload range out of bounds");
        };
        let Some(&msg) = p.first() else {
            fatal("empty encrypted payload");
        };
        match msg {
            52 => fatal("none auth unexpectedly succeeded (SSH_MSG_USERAUTH_SUCCESS)"),
            ssh_wire::SSH_MSG_USERAUTH_FAILURE => {}
            other => {
                serial_println!("ssh: unexpected message {other} during the auth probe");
                crate::halt();
            }
        }
        match ssh_wire::parse_userauth_failure(p) {
            Ok(f) => {
                if f.partial_success {
                    fatal("none auth probe returned partial_success");
                }
                // The offered methods are a wire name-list: sanitize
                // before the macro (evaluates args twice).
                let mut mbuf = [0u8; SANITIZE_CAP];
                let methods = sanitize(f.methods, &mut mbuf);
                serial_println!("ssh: auth methods offered: {methods}");
            }
            Err(err) => {
                serial_println!("ssh: malformed USERAUTH_FAILURE: {err:?}");
                crate::halt();
            }
        }
    }
    enc_rx.consume();
    // Both counters stay live: S3 sends `publickey` requests next, and
    // every packet (bidirectional, encrypted or not) consumes one
    // sequence number (RFC4253 §6.4) — including the `none` answer we
    // just consumed.
    seq_rx += 1;

    if markers {
        // machine-checked by `cargo xtask smoke`
        serial_println!("SSH_KEX_OK");
    }

    // 10. S3: the `publickey` exchange (RFC4252 §7). Boot path: an
    //     ephemeral key → the expected `USERAUTH_FAILURE`. Manual path:
    //     an operator key → `PK_OK` → signed request → `SUCCESS`.
    let mut wire = auth::AuthWire {
        handle,
        tx_dir: &mut tx_dir,
        rx_dir: &mut rx_dir,
        enc_rx: &mut enc_rx,
        seq_tx: &mut seq_tx,
        seq_rx: &mut seq_rx,
    };
    let authenticated = auth::publickey_step(stack, &mut wire, &session_id, &keys);

    // 11. Post-authentication jobs. `SSHD_OK` is printed only on the
    //     harness path, `GIT_SSH_AUTH_OK` only on the push path —
    //     never on the boot/manual GitHub paths.
    match job {
        Job::AuthOnly => {}
        Job::Probe => {
            if !authenticated {
                fatal("sshd probe: authentication was refused");
            }
            // machine-checked by `cargo xtask smoke-ssh`
            serial_println!("SSHD_OK");
            auth::exec_step(stack, &mut wire, b"echo SSHD_EXEC_OK");
        }
        Job::GitPush { cfg, drive } => {
            if !authenticated {
                fatal("git push: authentication was refused");
            }
            // machine-checked by `cargo xtask smoke-git-real`
            serial_println!("GIT_SSH_AUTH_OK");
            crate::git_ssh::receive_pack(stack, &mut wire, cfg, drive);
        }
    }

    // 12. Orderly teardown (plain_get_smoke's close proof): FIN, then
    //     require the socket to reach TimeWait or Closed.
    stack.sockets.get_mut::<tcp::Socket>(handle).close();
    let deadline = clock::now_ms() + OP_DEADLINE_MS;
    loop {
        stack.poll();
        let state = stack.sockets.get::<tcp::Socket>(handle).state();
        if state == tcp::State::TimeWait || state == tcp::State::Closed {
            serial_println!("ssh: connection closed cleanly ({state})");
            return;
        }
        if clock::now_ms() > deadline {
            fatal("timeout closing connection (never reached TimeWait/Closed)");
        }
    }
}
