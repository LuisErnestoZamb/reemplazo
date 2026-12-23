//! SSH **server** — milestone S5 of docs/git-ssh-deps.md §B.4: the
//! mirror image of `kernel/src/ssh.rs`.
//!
//! Up to [`SESSIONS_PER_CALL`] sequential sessions on guest TCP port
//! **2222**, and only
//! when the attached FAT16 volume carries a server key set
//! (`/HOST.BIN` + `/AUTH.KEY`, see `crate::keyfile`). With no disk —
//! the 30-marker `cargo xtask smoke` — or with the installer smoke's
//! disk (README only) this module is never called: no listener, no log
//! line, nothing on the wire.
//!
//! [`serve_once`] accepts up to [`SESSIONS_PER_CALL`] connections
//! sequentially: the smoke path calls it once, so `cargo xtask
//! smoke-ssh` gets VM2's own client and then its **OpenSSH interop**
//! phase (a real `ssh` from the tools container), which is what
//! prints `SSHD_INTEROP_OK` — keyed by the **authenticated user**
//! (`INTEROP_USER`), not by window index, so a late client that lands
//! in an early window can never mint the interop marker and the
//! harness is still guaranteed a window. An accept window that
//! expires with no client re-listens and opens the next one instead
//! of giving the listener up (the client VM may simply be seconds
//! behind). The hardware bring-up loop (`hwtest::run`) already called
//! it repeatedly; the extra windows only widen the same bounded
//! accept budget there.
//!
//! Protocol shape (RFC4253, RFC4252, RFC4254):
//!
//! 1. the server sends its identification banner **first** (RFC4253
//!    §4.2), then its `KEXINIT` (`curve25519-sha256`, `ssh-ed25519`,
//!    `aes128-ctr`, `hmac-sha2-256`, `none`),
//! 2. receive the client's banner + `KEXINIT`, intersect as the
//!    responder and refuse anything but the exact set we implement,
//! 3. `SSH_MSG_KEXDH_INIT` → X25519 with our ephemeral secret, the
//!    exchange hash `H` over the RFC4253 §8 field order, and
//!    `SSH_MSG_KEXDH_REPLY` whose signature is ed25519 over `H` with
//!    the **host key seed from disk** (the one secret this module
//!    holds; never printed),
//! 4. `NEWKEYS` both ways, then AES-CTR + HMAC-SHA2-256 in both
//!    directions,
//! 5. `ssh-userauth` service request/accept; `none` is answered with
//!    `USERAUTH_FAILURE(publickey)`, the `publickey` probe with
//!    `PK_OK` when the key matches `authorized_keys`, and the signed
//!    request verified over `string session_id ‖ request`
//!    (RFC4252 §7) before `USERAUTH_SUCCESS`,
//! 6. (S5b) one `session` channel: an `exec` request runs the tiny
//!    internal handler (`echo …`), and its output is sent as channel
//!    data with `exit-status`, EOF and close.
//!
//! ## Fail-closed, bounded, never fatal
//!
//! The client's policy is `FATAL` + halt (a lying server must not look
//! like a passing smoke). The server's policy is the opposite: **drop
//! the connection** with one bounded reason line, then fall through to
//! the rest of the boot. Every receive has a deadline, every buffer a
//! cap, every parser is `ssh-wire`'s (host-tested); `Err(&'static str)`
//! is the only failure type, so the reason text is ours and no wire
//! byte can reach the log unsanitized.
//!
//! At most [`SESSIONS_PER_CALL`] connections per [`serve_once`] call:
//! smoltcp hands a listening socket one connection at a time, so each
//! is accepted, served and closed before the next window opens, and
//! every window waits a bounded 45 s. A real concurrent accept loop
//! is a later milestone (it needs the shell/scheduler to run beside
//! it); this is the end-to-end proof our client and the OpenSSH
//! interop need.

use crate::clock;
use crate::keyfile::ServerConfig;
use crate::netstack::{OP_DEADLINE_MS, Stack};
use crate::power::idle;
use crate::ssh;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use x25519_dalek::{PublicKey, StaticSecret};

mod accept;
mod auth;
mod channel;
mod exec;
mod ring3;

pub(crate) use accept::serve_once;
pub(crate) use accept::serve_ready;
use accept::{banner_reason, take_fail};
use auth::{AuthOutcome, auth_request};
use channel::channel_phase;
pub(crate) use ring3::boot as ring3_boot;
pub(crate) use ring3::dispatch_sshd3 as dispatch_ring3;

/// Guest-side listener port (the two-VM harness forwards the
/// container's loopback :2222 to it — see `cargo xtask smoke-ssh`).
pub(crate) const LISTEN_PORT: u16 = 2222;
/// Idle timeout for the listener armed before the boot's network
/// chain. A client may complete the TCP handshake long before the
/// server reaches [`serve_once`], so the accepted socket must survive
/// the whole chain without smoltcp timing it out.
const BOOT_LISTEN_TIMEOUT_SECS: u64 = 300;
/// Idle timeout for a listener armed by the accept loop itself. This
/// preserves the original bound once the server is actively serving
/// windows rather than waiting for its own boot chain to finish.
const WINDOW_LISTEN_TIMEOUT_SECS: u64 = 20;
/// How long each accept window waits for its client (`smoke-ssh`
/// starts both VMs together; both reach the SSH leg at the same point
/// of an identical boot chain, so a window absorbs the skew between
/// the two VMs plus a few probe retries — see `ssh::probe_server`).
const ACCEPT_DEADLINE_MS: u64 = 45_000;
/// Wall-clock bound for driving one armed screenshot dump inside
/// [`serve_once`] (packet 46 fix). A 3 MB PPM needs a few seconds at the
/// 100 Hz poll cadence; 30 s covers a slow receiver, after which the arm is
/// aborted and the boot (or the next accept window) proceeds.
const SCREENSHOT_DRIVE_DEADLINE_MS: u64 = 30_000;
/// Connections served per [`serve_once`] call. The smoke path calls
/// it once, so this is the whole budget `cargo xtask smoke-ssh` gets:
/// window 0 normally takes VM2's own client, a later window the
/// **OpenSSH interop** phase — a real `ssh` run by xtask from inside
/// the tools container against the same sshd, whose completed session
/// is what prints `SSHD_INTEROP_OK` (keyed by [`INTEROP_USER`], not
/// by window index). Packet 46 adds two more real-OpenSSH connections to
/// the same boot: the authenticated `screenshot` exec (which arms :2226)
/// and the remote `reboot`. One spare window absorbs a client that missed
/// the first one, so a later phase is still served after it. Each window
/// gets its own bounded accept deadline and re-listens when it expires,
/// so a quiet window never wedges the boot — and a client that never
/// comes just spends the windows and moves on.
const SESSIONS_PER_CALL: u32 = 4;
/// Per-receive budget inside a session: a client that stalls is
/// dropped, never wedged into the boot.
const STEP_DEADLINE_MS: u64 = OP_DEADLINE_MS;
/// Absolute budget for a **whole session** (banner → close), checked
/// by every receive in it (audit F1): the per-step deadline restarts
/// for each packet, so without this an unauthenticated peer could
/// trickle one valid message per step forever and hold `serve_once` —
/// which runs in the boot chain — indefinitely. 120 s is two orders
/// of magnitude above a legitimate session (seconds, even with the
/// `idle()` tick granularity).
const SESSION_DEADLINE_MS: u64 = 120_000;
/// Non-progress messages (`CHANNEL_WINDOW_ADJUST`/`CHANNEL_EOF`) the
/// channel loops tolerate before dropping the session (audit F1): a
/// legitimate peer sends a handful around our tiny exec output; a
/// flood of them used to restart the step deadline forever.
const CHANNEL_TOLERANCE_MAX: u32 = 64;
/// Connection receive buffer: the same bound as the client's.
const RX_CAP: usize = 4096;
/// Largest single encrypted payload the server will handle; the
/// packets of this protocol are all far smaller (bounds the copy-out
/// buffer used before any parser runs).
const PAYLOAD_CAP: usize = 1024;
/// Wire bytes reaching the log are copied through this first.
const SANITIZE_CAP: usize = 200;
/// Authentication attempts before the connection is dropped.
const AUTH_ATTEMPTS_MAX: u32 = 3;
/// The channel window we advertise (bytes) and the largest data packet
/// we promise to receive. The toy `exec` output is a few dozen bytes.
const CHANNEL_WINDOW: u32 = 64 * 1024;
/// Largest channel packet we accept, advertised in
/// `CHANNEL_OPEN_CONFIRMATION` (RFC4254 §5.1) — it must **agree with
/// the receive path** (audit F3): announcing 32 KiB promised more than
/// [`PAYLOAD_CAP`] could copy, so any legitimate >1 KiB packet ended
/// the session instead of being refused by the peer (which is what
/// `max_packet` exists for).
const MAX_PACKET: u32 = PAYLOAD_CAP as u32;
/// Server-side channel id for the one session channel.
const SERVER_CHANNEL: u32 = 0;
/// The user the OpenSSH interop harness authenticates as (xtask's
/// `ssh … reemplazo@127.0.0.1`, the same authorized key as the guest
/// client): a completed session for it is what `SSHD_INTEROP_OK`
/// means — see `accept::serve_once`. The kernel's own client always
/// authenticates as `ssh_wire::AUTH_USER` (`git`), so it can never
/// mint the interop marker, whichever window it lands in.
const INTEROP_USER: &[u8] = b"reemplazo";
/// Users the authorized key may authenticate **as** (audit F4): the
/// key check alone would accept any name (`root`, `nobody`, …), a
/// fail-open authorization default the future multi-user policy would
/// inherit. Three names cover the deployments: `git` (the kernel's
/// own client, `ssh_wire::AUTH_USER`), [`INTEROP_USER`] (the OpenSSH
/// interop harness) and `luis` (the live MacBook operator). Anything
/// else gets `USERAUTH_FAILURE`, never `SUCCESS`.
const SERVER_USERS: [&[u8]; 3] = [b"git", INTEROP_USER, b"luis"];
/// `SSH_MSG_IGNORE`/`SSH_MSG_DEBUG`/`SSH_MSG_UNIMPLEMENTED` a session
/// may receive (RFC4253 §6.1 requires *being able to receive* them;
/// audit F7) before the session is dropped anyway — bounded so they
/// cannot become the new wedge channel F1 closed.
const NOISE_MAX: u32 = 32;
/// Key probes (`publickey` without signature → `PK_OK`) allowed per
/// session (audit F11): probes need the authorized key already, but
/// they used to be uncounted and could keep a session alive forever.
const PROBES_MAX: u32 = 16;

/// Single-use session receive buffer (the `ssh::RX` idiom: single core,
/// IRQ0 never touches it, one connection at a time).
static mut RX: [u8; RX_CAP] = [0; RX_CAP];

/// The listen marker belongs to the first successful arm, not to every
/// later re-arm. Relaxed ordering is sufficient: the kernel's single-
/// threaded serve path uses this only as a print-once latch.
static LISTEN_ANNOUNCED: AtomicBool = AtomicBool::new(false);

/// Arm or re-arm the one sshd socket, announcing only the first
/// successful arm of the boot. `listen_ssh` deliberately aborts an open
/// socket, so callers that need to preserve an early accepted connection
/// must use [`ensure_listener`] instead of calling this directly.
fn arm_listener(stack: &mut Stack, timeout_secs: u64) -> bool {
    if !stack.listen_ssh(LISTEN_PORT, timeout_secs) {
        return false;
    }
    if !LISTEN_ANNOUNCED.swap(true, Ordering::Relaxed) {
        serial_println!(
            "sshd: listening on :{LISTEN_PORT} (up to {SESSIONS_PER_CALL} connections, {} s per window)",
            ACCEPT_DEADLINE_MS / 1000
        );
        // machine-checked by `cargo xtask smoke-ssh` (server VM)
        serial_println!("SSHD_LISTEN_OK");
    }
    true
}

/// Arm the boot-chain listener. A SYN received after this point is
/// queued by the NIC/stack instead of being refused for lack of a
/// listener, even though [`serve_once`] runs only after the long
/// network/git chain. No server config means the caller never calls
/// this: diskless and installer boots open no port and print nothing.
pub(crate) fn listen(stack: &mut Stack) -> bool {
    arm_listener(stack, BOOT_LISTEN_TIMEOUT_SECS)
}

/// Preserve the boot listener and any connection it has already
/// accepted. With no early listener (the hardware bring-up loop), arm
/// one here with the ordinary accept-window timeout. Every other state
/// is stale or closing and is safely reset by `listen_ssh`.
pub(super) fn ensure_listener(stack: &mut Stack) -> bool {
    let state = stack
        .sockets
        .get::<tcp::Socket>(stack.listen_handle)
        .state();
    if matches!(
        state,
        tcp::State::Listen | tcp::State::SynReceived | tcp::State::Established
    ) {
        return true;
    }
    arm_listener(stack, WINDOW_LISTEN_TIMEOUT_SECS)
}

/// Start a fresh accept window. Unlike [`ensure_listener`], this is
/// intentionally destructive: the previous session has finished (or
/// its socket was reset), so any open state is safe to abort.
pub(super) fn relisten(stack: &mut Stack) -> bool {
    arm_listener(stack, WINDOW_LISTEN_TIMEOUT_SECS)
}

/// One wire failure reason — ours, static, safe to log.
type Wire = Result<(), &'static str>;

/// The whole server-side session. Returns `Ok(interop)` only after an
/// authenticated `exec` finished and the channel closed; `interop` is
/// `true` exactly when the authenticated user was [`INTEROP_USER`]
/// (the OpenSSH interop harness) — the fact `SSHD_INTEROP_OK`
/// reports. Any earlier refusal is `Err` (drop the connection).
fn session(
    stack: &mut Stack,
    handle: SocketHandle,
    signing: &SigningKey,
    host_key_blob: &[u8],
    cfg: &ServerConfig,
) -> Result<bool, &'static str> {
    // SAFETY: single-use static (see `RX`); single core, one connection.
    let rx = unsafe { &mut *addr_of_mut!(RX) };

    // Absolute session budget (audit F1): every receive below checks
    // this in addition to its own per-step deadline, so no peer can
    // hold the boot-path `serve_once` alive by trickling valid
    // messages one step at a time.
    let session_deadline = clock::now_ms() + SESSION_DEADLINE_MS;

    // 1. Banner first (RFC4253 §4.2), then our KEXINIT — a server may
    //    pipeline them; both peers send their identification before
    //    anything else either way.
    send_all(stack, handle, ssh_wire::OUR_BANNER)?;
    let mut cookie = [0u8; 16];
    for word in cookie.chunks_mut(4) {
        word.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
    }
    let mut kexinit_wire = [0u8; ssh_wire::KEXINIT_WIRE_MAX];
    let kexinit_len = match ssh_wire::encode_kexinit_server(&cookie, &mut kexinit_wire) {
        Some(n) => n,
        None => return Err("server KEXINIT does not fit its buffer"),
    };
    send_all(stack, handle, &kexinit_wire[..kexinit_len])?;
    let mut seq_tx = 1u32; // KEXINIT was packet 0
    let mut seq_rx = 0u32;

    // 2. Client banner (≤255 bytes including CRLF), then whatever it
    //    pipelined after it — normally its KEXINIT.
    let mut line = [0u8; ssh_wire::BANNER_MAX];
    let (ident_len, leftover) = recv_banner(stack, handle, &mut line, rx, session_deadline)?;
    let mut got = leftover;
    let mut xh = Sha256::new();
    ssh::hash_string(&mut xh, &line[..ident_len]);
    let v_s = ssh_wire::OUR_BANNER
        .strip_suffix(b"\r\n")
        .unwrap_or(ssh_wire::OUR_BANNER);
    ssh::hash_string(&mut xh, v_s);

    // 3. I_S (our KEXINIT payload as sent, message byte included, no
    //    framing) is hashed after I_C — RFC4253 §8's field order is
    //    V_C, V_S, I_C, I_S. Extract it now, hash it below.
    let i_s = match ssh_wire::decode_packet(&kexinit_wire[..kexinit_len]) {
        ssh_wire::PacketStep::Done { payload, .. } => payload,
        _ => return Err("server KEXINIT does not decode (encoder bug)"),
    };

    // 4. Client KEXINIT: parse, hash I_C then I_S, intersect as
    //    responder.
    let (s, e, used) = recv_plain(stack, handle, rx, &mut got, session_deadline)?;
    let negotiated = {
        let Some(payload) = rx.get(s..e) else {
            return Err("KEXINIT payload range out of bounds");
        };
        let client = match ssh_wire::parse_kexinit(payload) {
            Ok(k) => k,
            Err(e) => {
                serial_println!("sshd: malformed client KEXINIT: {e:?}");
                return Err("malformed client KEXINIT");
            }
        };
        ssh::hash_string(&mut xh, payload);
        ssh::hash_string(&mut xh, i_s);
        let negotiated = ssh_wire::intersect_as_server(&client);
        if let Err(missing) = ssh_wire::check_must_have(&negotiated) {
            serial_println!("sshd: no agreement on {}", missing.as_str());
            return Err("algorithm negotiation failed");
        }
        // Print only names from our own lists (never client bytes).
        let mut a = [0u8; 64];
        let mut b = [0u8; 64];
        let kex = ssh::sanitize(choice(negotiated.kex), &mut a);
        serial_println!("sshd: negotiated kex: {kex}");
        let enc = ssh::sanitize(choice(negotiated.enc_c2s), &mut b);
        let mac = ssh::sanitize(choice(negotiated.mac_c2s), &mut a);
        serial_println!("sshd: negotiated enc/mac: {enc} / {mac}");
        // machine-checked by `cargo xtask smoke-ssh` (server VM)
        serial_println!("SSHD_KEXINIT_OK");
        negotiated
    };
    consume_plain(rx, &mut got, used);
    seq_rx += 1;

    // 5. SSH_MSG_KEXDH_INIT → shared secret, exchange hash, signature.
    let (s, e, used) = recv_plain(stack, handle, rx, &mut got, session_deadline)?;
    let (derived, session_id) = {
        let Some(payload) = rx.get(s..e) else {
            return Err("KEXDH_INIT payload range out of bounds");
        };
        let e_pub = match ssh_wire::parse_kexdh_init(payload) {
            Ok(e) => e,
            Err(e) => {
                serial_println!("sshd: malformed KEXDH_INIT: {e:?}");
                return Err("malformed KEXDH_INIT");
            }
        };

        let mut priv_bytes = [0u8; 32];
        for chunk in priv_bytes.chunks_mut(4) {
            chunk.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
        }
        let secret = StaticSecret::from(priv_bytes);
        priv_bytes.fill(0);
        let f = *PublicKey::from(&secret).as_bytes();
        let shared = secret.diffie_hellman(&PublicKey::from(e_pub));
        if ssh_wire::ct_eq(shared.as_bytes(), &[0u8; 32]) {
            return Err("all-zero shared secret (small-order client value)");
        }

        // H = SHA256(string(V_C) || string(V_S) || string(I_C) ||
        //     string(I_S) || string(K_S) || string(e) || string(f) ||
        //     mpint(K))
        ssh::hash_string(&mut xh, host_key_blob);
        ssh::hash_string(&mut xh, &e_pub);
        ssh::hash_string(&mut xh, &f);
        let mut kbuf = [0u8; 40];
        let Some(klen) = ssh_wire::encode_mpint(shared.as_bytes(), &mut kbuf) else {
            return Err("shared secret does not fit the mpint buffer");
        };
        xh.update(&kbuf[..klen]);
        let h: [u8; 32] = xh.finalize().into();

        // Sign H with the host key (RFC4253 §8: ed25519 signs H
        // directly). The signature blob is re-validated by the encoder.
        let signature = signing.sign(&h);
        let mut sig_blob = [0u8; ssh_wire::ED25519_SIG_BLOB_LEN];
        let Some(sig_len) = ssh_wire::ed25519_signature_blob(&signature.to_bytes(), &mut sig_blob)
        else {
            return Err("signature blob does not fit its buffer");
        };
        let mut reply = [0u8; 512];
        let Some(reply_len) =
            ssh_wire::kexdh_reply_payload(host_key_blob, &f, &sig_blob[..sig_len], &mut reply)
        else {
            return Err("KEXDH_REPLY does not fit its buffer");
        };
        // Payload → framed packet (RFC4253 §6): the reply is its own
        // binary packet, not raw payload bytes.
        send_plain(stack, handle, &reply[..reply_len])?;
        seq_tx += 1;
        serial_println!("sshd: key exchange complete (host-key signature sent)");

        let k = shared.as_bytes();
        let key_len = match negotiated.enc_c2s {
            Some("aes128-ctr") => 16usize,
            _ => return Err("negotiated cipher has no key length"),
        };
        let mut d = ssh::Derived {
            iv_c2s: [0; 16],
            iv_s2c: [0; 16],
            key_c2s: [0; 32],
            key_s2c: [0; 32],
            mac_c2s: [0; 32],
            mac_s2c: [0; 32],
            key_len_c2s: key_len,
            key_len_s2c: key_len,
        };
        for (letter, out) in [
            (b'A', &mut d.iv_c2s[..]),
            (b'B', &mut d.iv_s2c[..]),
            (b'C', &mut d.key_c2s[..key_len]),
            (b'D', &mut d.key_s2c[..key_len]),
            (b'E', &mut d.mac_c2s[..]),
            (b'F', &mut d.mac_s2c[..]),
        ] {
            if let Err(e) = ssh::kdf_checked(letter, k, &h, out) {
                serial_println!("sshd: key derivation refused: {e:?}");
                return Err("key derivation failed");
            }
        }
        (d, h)
    };
    consume_plain(rx, &mut got, used);
    seq_rx += 1;

    // 6. NEWKEYS: ours goes out plaintext, then our transmit keys are
    //    live; the client's flips the receive side. Leftover bytes
    //    after it are already ciphertext — `EncryptedRx` starts there.
    send_plain(stack, handle, &[ssh_wire::SSH_MSG_NEWKEYS])?;
    seq_tx += 1;
    let (s, e, used) = recv_plain(stack, handle, rx, &mut got, session_deadline)?;
    {
        let Some(payload) = rx.get(s..e) else {
            return Err("NEWKEYS payload range out of bounds");
        };
        if payload != [ssh_wire::SSH_MSG_NEWKEYS] {
            return Err("expected a bare SSH_MSG_NEWKEYS from the client");
        }
    }
    consume_plain(rx, &mut got, used);
    seq_rx += 1;

    // Server transmit = s2c; server receive = c2s.
    let mut tx_dir = ssh::direction(
        &derived.key_s2c[..derived.key_len_s2c],
        &derived.iv_s2c,
        derived.mac_s2c,
    );
    let mut rx_dir = ssh::direction(
        &derived.key_c2s[..derived.key_len_c2s],
        &derived.iv_c2s,
        derived.mac_c2s,
    );
    let mut enc_rx = ssh_wire::EncryptedRx::new(&mut rx[..], got);

    // 7. Encrypted phase: service request → auth → one channel.
    let mut wire = Conn {
        handle,
        tx_dir: &mut tx_dir,
        rx_dir: &mut rx_dir,
        enc_rx: &mut enc_rx,
        seq_tx: &mut seq_tx,
        seq_rx: &mut seq_rx,
        session_deadline,
    };
    let mut service_accepted = false;
    let mut failures = 0u32;
    let mut probes = 0u32;
    let mut noise = 0u32;
    // Assigned exactly once, in the `Accepted` arm below — the loop's
    // only exit — so the compiler itself proves a session cannot
    // return without an interop verdict.
    let interop;
    let mut payload = [0u8; PAYLOAD_CAP];
    loop {
        let plen = wire.recv_into(stack, &mut payload)?;
        let p = &payload[..plen];
        let Some(&msg) = p.first() else {
            return Err("empty encrypted payload");
        };
        match msg {
            // RFC4253 §6.1: IGNORE/DEBUG/UNIMPLEMENTED must be
            // receivable at any time (audit F7) — consume them, but
            // bounded so they cannot reopen the wedge F1 closed.
            ssh_wire::SSH_MSG_IGNORE
            | ssh_wire::SSH_MSG_DEBUG
            | ssh_wire::SSH_MSG_UNIMPLEMENTED => {
                noise += 1;
                if noise > NOISE_MAX {
                    return Err("too many IGNORE/DEBUG messages");
                }
            }
            ssh_wire::SSH_MSG_KEXINIT => return Err("rekey not supported"),
            ssh_wire::SSH_MSG_SERVICE_REQUEST => {
                // Audit F1: exactly one service request per session —
                // a repeat used to re-answer forever (each within its
                // own step deadline), pinning the boot-path serve.
                if service_accepted {
                    return Err("duplicate SERVICE_REQUEST");
                }
                let Ok(name) = ssh_wire::parse_service_request(p) else {
                    return Err("malformed SERVICE_REQUEST");
                };
                if name != b"ssh-userauth" {
                    return Err("SERVICE_REQUEST named an unknown service");
                }
                let mut buf = [0u8; 64];
                let Some(n) = ssh_wire::service_accept_payload(b"ssh-userauth", &mut buf) else {
                    return Err("SERVICE_ACCEPT does not fit");
                };
                wire.send(stack, &buf[..n])?;
                service_accepted = true;
                // One-shot diagnostics: replay the previous session's
                // failure reason as a userauth banner (RFC4252 §5.4) —
                // OpenSSH prints it on stderr, so a remote operator
                // sees *why* the last attempt died without a screen.
                if let Some(msg) = take_fail() {
                    // F8: send only a coarse category, never the exact
                    // internal parser reason, to an unauthenticated peer.
                    let msg = banner_reason(msg);
                    let mut bbuf = [0u8; 192];
                    match ssh_wire::userauth_banner_payload(msg, &mut bbuf) {
                        Some(n) => {
                            serial_println!("sshd: replaying last failure as banner");
                            if let Err(e) = wire.send(stack, &bbuf[..n]) {
                                serial_println!("sshd: banner not sent: {e}");
                            }
                        }
                        None => serial_println!("sshd: banner does not fit"),
                    }
                }
            }
            ssh_wire::SSH_MSG_USERAUTH_REQUEST => {
                if !service_accepted {
                    return Err("USERAUTH_REQUEST before the service request");
                }
                match auth_request(stack, &mut wire, p, &session_id, cfg)? {
                    AuthOutcome::Accepted => {
                        // Record *who* got in — `SSHD_INTEROP_OK` is
                        // the interop harness's session, and only the
                        // authenticated user can tell (the authorized
                        // key is shared with the guest client). The
                        // payload is the exact bytes `auth_request`
                        // just accepted; the parser is the same
                        // host-tested one, and a parse failure fails
                        // closed (`false`, never a marker).
                        interop = accepted_user_is_interop(p);
                        break;
                    }
                    AuthOutcome::ProbeAccepted => {
                        // Audit F11: probes need the authorized key,
                        // but they still consume the session — bounded
                        // so a keyed peer cannot probe forever.
                        probes += 1;
                        if probes > PROBES_MAX {
                            return Err("too many publickey probes");
                        }
                    }
                    AuthOutcome::Rejected => {
                        failures += 1;
                        if failures >= AUTH_ATTEMPTS_MAX {
                            return Err("too many authentication failures");
                        }
                    }
                }
            }
            other => {
                serial_println!("sshd: unexpected message {other} before authentication");
                return Err("unexpected pre-auth message");
            }
        }
    }

    // 8. S5b: one `session` channel with an `exec` request.
    channel_phase(stack, &mut wire)?;
    Ok(interop)
}

/// Whether the accepted `SSH_MSG_USERAUTH_REQUEST` payload named the
/// OpenSSH interop harness user ([`INTEROP_USER`]). Re-parses with
/// the same host-tested parser `auth_request` used — the payload is
/// the exact bytes that were accepted — and fails closed (`false`) on
/// any surprise, so a parse bug can never mint an interop marker.
fn accepted_user_is_interop(payload: &[u8]) -> bool {
    match ssh_wire::parse_userauth_request(payload) {
        Ok(req) => req.user == INTEROP_USER,
        Err(_) => false,
    }
}

fn choice(choice: Option<&'static str>) -> &'static [u8] {
    match choice {
        Some(name) => name.as_bytes(),
        None => b"(none)",
    }
}

/// Wait for the client banner. Reads through the caller's 255-byte
/// `line`, copies any bytes past its CRLF into `rx`'s front (a client
/// may pipeline its KEXINIT) and returns `(ident_len, leftover_len)` —
/// `line[..ident_len]` is the identification without CRLF, and
/// `rx[..leftover_len]` already holds the pipelined bytes.
fn recv_banner(
    stack: &mut Stack,
    handle: SocketHandle,
    line: &mut [u8; ssh_wire::BANNER_MAX],
    rx: &mut [u8],
    session_deadline: u64,
) -> Result<(usize, usize), &'static str> {
    let mut got = 0usize;
    let deadline = clock::now_ms() + STEP_DEADLINE_MS;
    loop {
        match ssh::recv_ready(stack, handle, &mut line[got..]) {
            ssh::Chunk::Ready(n) => got += n,
            ssh::Chunk::Closed => return Err("connection closed before the client banner"),
            // Nothing queued: sleep a tick instead of spinning. The
            // deadline check below still fires on time — the clock
            // runs on IRQ0 while the CPU sleeps.
            ssh::Chunk::Idle => idle(),
        }
        match ssh_wire::decode_banner(&line[..got]) {
            ssh_wire::BannerStep::Incomplete => {}
            ssh_wire::BannerStep::Failed(e) => {
                serial_println!("sshd: bad client banner: {e:?}");
                return Err("malformed client banner");
            }
            ssh_wire::BannerStep::Done { consumed, ident } => {
                let ident_len = ident.len();
                let mut sbuf = [0u8; SANITIZE_CAP];
                let printable = ssh::sanitize(ident, &mut sbuf);
                serial_println!("sshd: client banner: {printable}");
                let leftover = got - consumed;
                let Some(dst) = rx.get_mut(..leftover) else {
                    return Err("banner leftover exceeds the receive buffer");
                };
                dst.copy_from_slice(&line[consumed..got]);
                return Ok((ident_len, leftover));
            }
        }
        if clock::now_ms() > deadline {
            return Err("timeout waiting for the client banner");
        }
        // The session's absolute budget (audit F1) outlives every
        // per-step restart: a peer trickling valid bytes can keep this
        // loop alive one step at a time, never one session.
        if clock::now_ms() > session_deadline {
            return Err("session deadline exceeded (banner)");
        }
    }
}

/// Drop the plaintext packet the last [`recv_plain`] returned.
fn consume_plain(rx: &mut [u8], got: &mut usize, consumed: usize) {
    rx.copy_within(consumed..*got, 0);
    *got -= consumed;
}

/// Wait for one plaintext (pre-`NEWKEYS`) packet with a per-step
/// deadline. Returns `(payload_start, payload_end, wire_len)`.
fn recv_plain(
    stack: &mut Stack,
    handle: SocketHandle,
    rx: &mut [u8],
    got: &mut usize,
    session_deadline: u64,
) -> Result<(usize, usize, usize), &'static str> {
    let deadline = clock::now_ms() + STEP_DEADLINE_MS;
    loop {
        match ssh_wire::decode_packet_block(&rx[..*got], ssh_wire::BLOCK_SIZE) {
            ssh_wire::PacketStep::Done { consumed, payload } => {
                return Ok((5, 5 + payload.len(), consumed));
            }
            ssh_wire::PacketStep::Incomplete => {
                if *got >= rx.len() {
                    return Err("plaintext packet exceeds the receive buffer");
                }
            }
            ssh_wire::PacketStep::Failed(_) => return Err("malformed plaintext packet"),
        }
        if clock::now_ms() > deadline {
            return Err("timeout waiting for a plaintext packet");
        }
        // Absolute session budget (audit F1): this step deadline
        // restarts per packet, the session one never does.
        if clock::now_ms() > session_deadline {
            return Err("session deadline exceeded (plaintext)");
        }
        match ssh::recv_ready(stack, handle, &mut rx[*got..]) {
            ssh::Chunk::Ready(n) => *got += n,
            ssh::Chunk::Closed => return Err("connection closed mid-handshake"),
            // No bytes this pass: sleep a tick rather than spin (the
            // deadline above keeps counting on IRQ0).
            ssh::Chunk::Idle => idle(),
        }
    }
}

/// One authenticated connection's live wire state (the server mirror
/// of `ssh::AuthWire`).
struct Conn<'a, 'b> {
    handle: SocketHandle,
    tx_dir: &'a mut ssh::Direction,
    rx_dir: &'a mut ssh::Direction,
    enc_rx: &'a mut ssh_wire::EncryptedRx<'b>,
    seq_tx: &'a mut u32,
    seq_rx: &'a mut u32,
    /// Absolute session budget (audit F1): every encrypted receive
    /// checks it in addition to its per-step deadline.
    session_deadline: u64,
}

impl Conn<'_, '_> {
    fn send(&mut self, stack: &mut Stack, payload: &[u8]) -> Wire {
        let mut buf = [0u8; 512];
        let Some(n) = ssh_wire::seal_packet(
            payload,
            ssh::fill_random,
            self.tx_dir,
            *self.seq_tx,
            &mut buf,
        ) else {
            return Err("sealed outgoing packet does not fit");
        };
        send_all(stack, self.handle, &buf[..n])?;
        *self.seq_tx += 1;
        Ok(())
    }

    /// Receive the next encrypted packet and copy its payload into
    /// `out` (bounded by `out.len()`), releasing the buffer before the
    /// caller parses or answers — no borrow of the socket survives into
    /// a `send`.
    fn recv_into(&mut self, stack: &mut Stack, out: &mut [u8]) -> Result<usize, &'static str> {
        let (s, e) = self.recv(stack)?;
        let bytes = self.enc_rx.bytes();
        let Some(p) = bytes.get(s..e) else {
            return Err("encrypted payload range out of bounds");
        };
        let Some(dst) = out.get_mut(..p.len()) else {
            return Err("encrypted payload exceeds the copy buffer");
        };
        dst.copy_from_slice(p);
        let len = p.len();
        self.enc_rx.consume();
        Ok(len)
    }

    /// Next encrypted packet's payload range; a MAC failure drops the
    /// connection. [`Self::recv_into`] is the normal caller.
    fn recv(&mut self, stack: &mut Stack) -> Result<(usize, usize), &'static str> {
        let deadline = clock::now_ms() + STEP_DEADLINE_MS;
        loop {
            match self.enc_rx.next(self.rx_dir, *self.seq_rx) {
                Ok(Some(range)) => {
                    *self.seq_rx += 1;
                    return Ok(range);
                }
                Ok(None) => {}
                Err(ssh_wire::OpenError::MacMismatch) => {
                    return Err("encrypted packet MAC mismatch");
                }
                Err(ssh_wire::OpenError::Full) | Err(ssh_wire::OpenError::TooLarge) => {
                    return Err("encrypted packet exceeds the receive buffer");
                }
                Err(ssh_wire::OpenError::Packet(_)) => return Err("malformed encrypted packet"),
            }
            if clock::now_ms() > deadline {
                return Err("timeout waiting for an encrypted packet");
            }
            // Absolute session budget (audit F1): this is the funnel
            // every encrypted packet flows through (pre-auth, auth,
            // channel), so the session deadline here bounds them all —
            // including a peer that answers each step within its own
            // deadline forever.
            if clock::now_ms() > self.session_deadline {
                return Err("session deadline exceeded");
            }
            let n = match self.enc_rx.spare() {
                Ok(space) => match ssh::recv_ready(stack, self.handle, space) {
                    ssh::Chunk::Ready(n) => Some(n),
                    ssh::Chunk::Closed => return Err("connection closed"),
                    ssh::Chunk::Idle => None,
                },
                Err(_) => return Err("receive buffer full before the packet completed"),
            };
            match n {
                // Bytes landed: loop closed, no sleep (throughput).
                Some(n) if n > 0 => self.enc_rx.commit(n),
                // `Idle` (or a 0-byte read): nothing to parse this
                // pass — sleep a tick instead of spinning. The
                // deadline above still fires on time (IRQ0 clock).
                _ => idle(),
            }
        }
    }
}

/// Frame one plaintext packet and send it.
fn send_plain(stack: &mut Stack, handle: SocketHandle, payload: &[u8]) -> Wire {
    let mut buf = [0u8; 512];
    let Some(n) =
        ssh_wire::encode_packet(payload, ssh_wire::BLOCK_SIZE, ssh::fill_random, &mut buf)
    else {
        return Err("outgoing packet does not fit");
    };
    send_all(stack, handle, &buf[..n])
}

/// Send every byte or fail (bounded).
fn send_all(stack: &mut Stack, handle: SocketHandle, data: &[u8]) -> Wire {
    let deadline = clock::now_ms() + STEP_DEADLINE_MS;
    let mut sent = 0usize;
    while sent < data.len() {
        stack.poll();
        match stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(&data[sent..])
        {
            // TX buffer full (peer window shut or data still unacked):
            // no progress, so sleep a tick until the next poll's ACK
            // frees room instead of spinning. A closed connection still
            // returns `Err` here, and the deadline below bounds a
            // stalled peer either way.
            Ok(0) => idle(),
            Ok(n) => sent += n,
            Err(_) => return Err("tcp send rejected (connection lost)"),
        }
        if clock::now_ms() > deadline {
            return Err("tcp send timeout");
        }
    }
    Ok(())
}
