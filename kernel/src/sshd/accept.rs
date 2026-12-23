//! Bounded listener, sequential accept windows, and boot-proof coordination.

use super::*;
use super::{
    AUTH_ATTEMPTS_MAX, CHANNEL_TOLERANCE_MAX, CHANNEL_WINDOW, INTEROP_USER, MAX_PACKET,
    PAYLOAD_CAP, RX_CAP, SANITIZE_CAP, SERVER_CHANNEL, SERVER_USERS, SESSION_DEADLINE_MS,
    STEP_DEADLINE_MS,
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

/// Serve up to [`SESSIONS_PER_CALL`] clients, each inside its own
/// bounded accept window. A window that expires with no client
/// re-listens and opens the next one — the client VM may simply be
/// seconds behind — instead of giving the listener up; when every
/// window has expired the listener is released and the boot moves on.
/// Returns `true` when at least one session ran to completion — the
/// hardware bring-up loop counts `false` as an idle window
/// (`hwtest::run`). Called from the boot chain only when a disk
/// carried a server key.
/// Last session-failure reason, replayed as an `SSH_MSG_USERAUTH_BANNER`
/// on the *next* connection. A keyboard-less, serial-less machine has
/// no other way to tell a remote operator why a session died — the
/// banner is the one channel OpenSSH prints verbatim on stderr.
/// Single core; written from the serve path, IRQ0 never touches it.
const LAST_FAIL_CAP: usize = 160;
static mut LAST_FAIL: [u8; LAST_FAIL_CAP] = [0; LAST_FAIL_CAP];
static mut LAST_FAIL_LEN: usize = 0;

/// Store a failure reason (truncated to the buffer) for the next
/// connection's banner.
fn remember_fail(reason: &str) {
    let bytes = reason.as_bytes();
    let n = bytes.len().min(LAST_FAIL_CAP);
    // SAFETY: single-core serve path, the only writer/reader; the
    // length never exceeds the buffer it indexes.
    unsafe {
        core::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            core::ptr::addr_of_mut!(LAST_FAIL) as *mut u8,
            n,
        );
        LAST_FAIL_LEN = n;
    }
}

/// Coarsen an internal failure reason for the pre-auth banner (audit F8).
///
/// The banner is the only remote diagnostic channel on the MacBook (no
/// serial port), so it must stay *before* auth — but leaking the exact
/// parser check that fired lets an unauthenticated peer fingerprint
/// our implementation and consume the one-shot reason meant for the
/// operator. Map to a fixed, small vocabulary; the full reason still
/// goes to the serial/VGA log via `remember_fail`'s caller.
pub(super) fn banner_reason(reason: &[u8]) -> &'static [u8] {
    let text = core::str::from_utf8(reason).unwrap_or("");
    if text.contains("timeout") || text.contains("deadline") {
        b"previous session: timeout\n"
    } else if text.contains("auth") || text.contains("key") || text.contains("signature") {
        b"previous session: authentication failed\n"
    } else {
        // Covers malformed KEX/banner/packets/channels: no parser detail.
        b"previous session: protocol error\n"
    }
}

/// Take the stored reason (one-shot: the banner is sent once).
pub(super) fn take_fail() -> Option<&'static [u8]> {
    // SAFETY: as `remember_fail`; cleared immediately after the read,
    // so no aliasing outlives this call.
    unsafe {
        let n = LAST_FAIL_LEN;
        LAST_FAIL_LEN = 0;
        if n == 0 || n > LAST_FAIL_CAP {
            None
        } else {
            Some(core::slice::from_raw_parts(
                core::ptr::addr_of!(LAST_FAIL) as *const u8,
                n,
            ))
        }
    }
}

pub(crate) fn serve_once(stack: &mut Stack, cfg: &ServerConfig) -> bool {
    // The fingerprint is public material: it is what an operator
    // compares out of band. The seed behind it is never printed.
    let Some((signing, blob, blob_len)) = host_identity(cfg) else {
        serial_println!("sshd: host key blob does not fit");
        return false;
    };
    ssh::print_public_key("sshd: host key (ssh-ed25519)", &blob[..blob_len]);

    // The boot path armed the listener before the long network/git
    // chain. Keep `Listen`, `SynReceived`, and especially `Established`
    // intact: re-arming here would abort the very client the early
    // listener accepted. With no early listener (`hwtest`), this arms
    // one and emits the same one-time listen line and marker.
    if !ensure_listener(stack) {
        serial_println!("sshd: cannot listen on :{LISTEN_PORT}; not serving");
        return false;
    }

    let handle = stack.listen_handle;
    let mut served = false;
    for window in 0..SESSIONS_PER_CALL {
        // Window ≥ 1 starts from the previous session's socket, which
        // may still be closing (or dead mid-close): `listen_ssh`
        // aborts whatever is open before listening again.
        if window > 0 && !relisten(stack) {
            serial_println!("sshd: cannot re-listen on :{LISTEN_PORT}");
            break;
        }
        let deadline = clock::now_ms() + ACCEPT_DEADLINE_MS;
        let mut connected = false;
        loop {
            stack.poll();
            let state = stack.sockets.get::<tcp::Socket>(handle).state();
            if state == tcp::State::Established {
                connected = true;
                break;
            }
            // A SYN that immediately resets leaves the socket closed;
            // put it back into Listen (bounded by the window deadline).
            if matches!(state, tcp::State::Closed | tcp::State::TimeWait) && !relisten(stack) {
                serial_println!("sshd: cannot re-listen on :{LISTEN_PORT}");
                return served;
            }
            if clock::now_ms() > deadline {
                break;
            }
            // Nothing to accept and no reset to re-arm this pass: sleep
            // a tick instead of spinning the Core2 at 100%. `hlt` with
            // IF=1 (armed by `arm_interrupts` long before the serve
            // path) wakes on IRQ0 within one tick, so `clock::now_ms`
            // keeps the window deadline exact — SAFETY as in
            // `main::test_interrupts`. The NIC is polled (IRQ0 is the
            // only unmasked line), so a packet arriving mid-sleep is
            // noticed on the next poll: ≤10 ms added latency per idle
            // pass, the accepted price of a quiet machine for SSH.
            idle();
        }
        if !connected {
            // No client in this window. Re-listen and open the next
            // one (the `window > 0` arm at the top of the loop does
            // the re-listen) rather than throwing the listener away:
            // the client VM may simply be seconds behind, and a
            // listener gone for good is what left `smoke-ssh` deaf —
            // losing both the client session and the interop. On the
            // last window the loop simply ends and the boot moves on.
            serial_println!(
                "sshd: no client within {} s; window {}/{} expired",
                ACCEPT_DEADLINE_MS / 1000,
                window + 1,
                SESSIONS_PER_CALL
            );
            continue;
        }

        if let Some(remote) = stack.sockets.get::<tcp::Socket>(handle).remote_endpoint() {
            serial_println!("sshd: client connected from {remote}");
        } else {
            serial_println!("sshd: client connected");
        }

        match super::session(stack, handle, &signing, &blob[..blob_len], cfg) {
            Ok(interop) => {
                served = true;
                serial_println!("sshd: session complete");
                // machine-checked by `cargo xtask smoke-ssh` (server VM)
                serial_println!("SSHD_SESSION_OK");
                if interop {
                    // The session that completed authenticated as the
                    // OpenSSH interop harness user — a real `ssh` run
                    // by xtask, not the guest client (which is always
                    // `git`). Which *window* it used is deliberately
                    // not part of the condition: windows exist to
                    // absorb a late client, so "window N" does not
                    // mean "the interop", while the authenticated user
                    // cannot be minted by the kernel's own client.
                    serial_println!("SSHD_INTEROP_OK");
                }
            }
            Err(reason) => {
                serial_println!("sshd: connection dropped: {reason}");
                remember_fail(reason);
                // Close before returning (audit F2): a failed session
                // must not leave the socket `Established` — the peer
                // sees the death immediately (RST instead of a silent
                // hang) and the next accept window cannot mistake the
                // stale half-dead connection for a fresh client.
                // `abort` (not `close`): the session died on an error,
                // there is no data to drain and no orderly FIN worth
                // waiting for.
                {
                    let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
                    if sock.is_open() {
                        sock.abort();
                    }
                }
                return served;
            }
        }

        // Orderly close: FIN if the peer is still there; a dead
        // connection is simply released.
        {
            let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
            if sock.is_open() {
                sock.close();
            }
        }
        let deadline = clock::now_ms() + STEP_DEADLINE_MS;
        loop {
            stack.poll();
            let state = stack.sockets.get::<tcp::Socket>(handle).state();
            if matches!(state, tcp::State::Closed | tcp::State::TimeWait) {
                break;
            }
            if clock::now_ms() > deadline {
                break; // release anyway: one session, then the next window
            }
            // FIN not acknowledged yet: sleep a tick (as in the accept
            // loop above) rather than spin until the close completes.
            idle();
        }

        // Packet 46 fix (operator-measured 3 MB stall at ~1 %): an
        // authenticated `screenshot` exec armed the one-shot port, but a boot
        // path **without** the services pump (the disk-key chain / the `sshd`
        // module) has no periodic stack poll — the boot chain only polls in
        // its own network phases and the interactive shell does not poll at
        // all. Without a driver the dump stopped the moment those phases
        // ended, while the lane's reader blocked forever on a socket nobody
        // closed. Drive the transfer here in that case, bounded by a hard
        // wall clock: each `screenshot::pump` is one non-blocking row batch,
        // and the arm, transfer and stall deadlines (kernel/src/screenshot.rs)
        // guarantee this loop cannot hold the boot for a slow or absent
        // reader.
        //
        // D-58 ownership: the **combined** mode arms `services::tick_timer`,
        // whose bounded step owns the listener, the accept and the row
        // batches — this loop is for the boots that have no such pump, so it
        // must not take over the port there.
        if crate::screenshot::armed() && !crate::services::timer_pump_armed() {
            let drive_deadline = clock::now_ms() + SCREENSHOT_DRIVE_DEADLINE_MS;
            while crate::screenshot::armed() && clock::now_ms() < drive_deadline {
                stack.poll();
                if crate::screenshot::armed() {
                    idle();
                }
            }
            if crate::screenshot::armed() {
                crate::screenshot::abort(stack, "drive deadline");
            }
        }
    }
    served
}

/// Derive the host signing key and its wire blob from the disk/module
/// configuration. The seed is zeroed after the key is built; the blob is
/// public material (the fingerprint an operator compares out of band).
fn host_identity(
    cfg: &ServerConfig,
) -> Option<(SigningKey, [u8; ssh_wire::ED25519_KEY_BLOB_LEN], usize)> {
    let mut host_seed = cfg.host_seed;
    let signing = SigningKey::from_bytes(&host_seed);
    host_seed.fill(0);
    let mut blob = [0u8; ssh_wire::ED25519_KEY_BLOB_LEN];
    let blob_len = ssh_wire::ed25519_key_blob(&signing.verifying_key().to_bytes(), &mut blob)?;
    Some((signing, blob, blob_len))
}

/// Non-blocking session pump (the D-54 / wedge fix).
///
/// `serve_ready` is called from `services::tick()` inside the `int 0x80` gate
/// (IF=0). A blocking session loop there wedges the single core forever because
/// `clock::now_ms()` (= `pit::ticks()`) only advances on a DELIVERED IRQ0, and
/// IF=0 keeps IRQ0 pending — so every deadline loop spins with no progress.
/// The fix: one bounded step per call, never sleep, never loop waiting. All
/// waits become state stored in `PUMP`; the next tick (after the syscall
/// returns and IF is restored) re-checks the deadline/IO.
#[allow(dead_code)]
struct Pump {
    active: bool,
    handle: Option<SocketHandle>,
    phase: PumpPhase,
    session_deadline: u64,
    step_deadline: u64,
    // plaintext rx buffer
    rx: [u8; RX_CAP],
    got: usize,
    // banner line
    line: [u8; ssh_wire::BANNER_MAX],
    // send-in-progress
    send_buf: [u8; 512],
    send_len: usize,
    send_off: usize,
    // identities / kex
    signing: Option<SigningKey>,
    host_blob: [u8; ssh_wire::ED25519_KEY_BLOB_LEN],
    host_blob_len: usize,
    client_key: [u8; 32],
    client_ident: [u8; ssh_wire::BANNER_MAX],
    client_ident_len: usize,
    i_s: [u8; 320],
    i_s_len: usize,
    kex_cookie: [u8; 16],
    xh: Option<Sha256>,
    seq_tx: u32,
    seq_rx: u32,
    // negotiated / derived
    negotiated: Option<ssh_wire::Negotiated>,
    derived: Option<ssh::Derived>,
    session_id: [u8; 32],
    // encrypted phase
    enc_ready: bool,
    tx_dir: Option<ssh::Direction>,
    rx_dir: Option<ssh::Direction>,
    enc_got: usize,
    enc_base: usize,
    enc_frontier: usize,
    enc_cipher_len: Option<usize>,
    enc_pending: Option<usize>,
    // auth/channel
    service_accepted: bool,
    failures: u32,
    probes: u32,
    noise: u32,
    interop: bool,
    pending_banner: bool,
    auth_limit_hit: bool,
    // channel
    chan_opened: bool,
    client_channel: u32,
    client_max_packet: u32,
    exec_seen: bool,
    exec_reply: bool,
    exec_cmd: [u8; ssh_wire::EXEC_COMMAND_MAX],
    exec_cmd_len: usize,
    channel_tolerated: u32,
    close_tolerated: u32,
    out_buf: [u8; ssh_wire::EXEC_COMMAND_MAX],
    out_len: usize,
    out_status: u32,
    // close-out
    closing: bool,
    close_deadline: u64,
    next_phase: PumpPhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum PumpPhase {
    RecvBanner,
    SendBanner,
    SendKexInit,
    RecvKexInit,
    RecvKexDhInit,
    SendKexDhReply,
    SendNewKeys,
    RecvNewKeys,
    EncSend,
    EncRecvServiceOrAuth,
    EncChannelOpen,
    EncChannelExec,
    EncChannelSendData,
    EncChannelSendEof,
    EncChannelSendStatus,
    EncChannelSendClose,
    EncChannelCloseWait,
    Closing,
}

impl Pump {
    const fn empty() -> Self {
        Self {
            active: false,
            handle: None,
            phase: PumpPhase::RecvBanner,
            session_deadline: 0,
            step_deadline: 0,
            rx: [0; RX_CAP],
            got: 0,
            line: [0; ssh_wire::BANNER_MAX],
            send_buf: [0; 512],
            send_len: 0,
            send_off: 0,
            signing: None,
            host_blob: [0; ssh_wire::ED25519_KEY_BLOB_LEN],
            host_blob_len: 0,
            client_key: [0; 32],
            client_ident: [0; ssh_wire::BANNER_MAX],
            client_ident_len: 0,
            i_s: [0; 320],
            i_s_len: 0,
            kex_cookie: [0; 16],
            xh: None,
            seq_tx: 0,
            seq_rx: 0,
            negotiated: None,
            derived: None,
            session_id: [0; 32],
            enc_ready: false,
            tx_dir: None,
            rx_dir: None,
            enc_got: 0,
            enc_base: 0,
            enc_frontier: 0,
            enc_cipher_len: None,
            enc_pending: None,
            service_accepted: false,
            failures: 0,
            probes: 0,
            noise: 0,
            interop: false,
            pending_banner: false,
            auth_limit_hit: false,
            chan_opened: false,
            client_channel: 0,
            client_max_packet: MAX_PACKET,
            exec_seen: false,
            exec_reply: false,
            exec_cmd: [0; ssh_wire::EXEC_COMMAND_MAX],
            exec_cmd_len: 0,
            channel_tolerated: 0,
            close_tolerated: 0,
            out_buf: [0; ssh_wire::EXEC_COMMAND_MAX],
            out_len: 0,
            out_status: 0,
            closing: false,
            close_deadline: 0,
            next_phase: PumpPhase::RecvBanner,
        }
    }
}

// Single-core: only the `int 0x80`/IRQ0 pump touches this, and they cannot
// preempt each other (both run with IF=0). `UnsafeCell` like the rest of the
// kernel's single-core statics.
struct PumpCell(core::cell::UnsafeCell<Pump>);
// SAFETY: single-core kernel; see comment on `PumpCell`.
unsafe impl Sync for PumpCell {}
static PUMP: PumpCell = PumpCell(core::cell::UnsafeCell::new(Pump::empty()));
// RX buffer for the encrypted phase (EncryptedRx borrows it). Separate from
// Pump.rx to avoid a self-referential struct; single-core pump only.
static mut PUMP_RX: [u8; RX_CAP] = [0; RX_CAP];
static mut PUMP_ENC: Option<ssh_wire::EncryptedRx<'static>> = None;

fn pump() -> &'static mut Pump {
    // SAFETY: single-core, IF=0 on both pump paths, no reentrancy.
    unsafe { &mut *PUMP.0.get() }
}

fn pump_enc() -> &'static mut Option<ssh_wire::EncryptedRx<'static>> {
    // SAFETY: single-core pump only, no aliasing.
    unsafe { &mut *core::ptr::addr_of_mut!(PUMP_ENC) }
}

fn pump_rx() -> &'static mut [u8; RX_CAP] {
    // SAFETY: single-core pump only, no aliasing.
    unsafe { &mut *core::ptr::addr_of_mut!(PUMP_RX) }
}

enum Step {
    Pending,
    Done(bool), // served?
    Fail(&'static str),
}

/// Serve one client that has **already** completed the TCP handshake —
/// the combined-mode (`tabshell` + `sshd` module) mirror of [`serve_once`],
/// called from the service pump (`kernel/src/services.rs`).
///
/// **Non-blocking (wedge fix):** never runs the full blocking `session()`
/// loop. A session in progress is advanced by one bounded step per call; all
/// waits are state (deadline stored, re-checked next tick) so an idle TCP
/// client cannot wedge the core while IF=0. Returns `true` only when a session
/// completed successfully on this call.
pub(crate) fn serve_ready(stack: &mut Stack, cfg: &ServerConfig) -> bool {
    let handle = stack.listen_handle;
    let p = pump();
    if p.active {
        // Drive the in-progress session by one bounded step.
        match step_session(stack, cfg) {
            Step::Pending => return false,
            Step::Done(served) => {
                finish_session(stack, served, None);
                return served;
            }
            Step::Fail(reason) => {
                finish_session(stack, false, Some(reason));
                return false;
            }
        }
    }

    // No active session: only start one on an Established socket. Never
    // block waiting for a client (packet §4 rule 5).
    if stack.sockets.get::<tcp::Socket>(handle).state() != tcp::State::Established {
        ensure_listener(stack);
        return false;
    }
    let Some((signing, blob, blob_len)) = host_identity(cfg) else {
        serial_println!("sshd: host key blob does not fit");
        return false;
    };
    start_session(handle, signing, blob, blob_len, cfg.client_key);
    // Take one bounded step immediately so a fast client makes progress in the
    // same tick it connected; if it would block, we just return.
    match step_session(stack, cfg) {
        Step::Pending => false,
        Step::Done(served) => {
            finish_session(stack, served, None);
            served
        }
        Step::Fail(reason) => {
            finish_session(stack, false, Some(reason));
            false
        }
    }
}

fn start_session(
    handle: SocketHandle,
    signing: SigningKey,
    blob: [u8; ssh_wire::ED25519_KEY_BLOB_LEN],
    blob_len: usize,
    client_key: [u8; 32],
) {
    let p = pump();
    *p = Pump::empty();
    p.active = true;
    p.handle = Some(handle);
    p.phase = PumpPhase::RecvBanner;
    p.session_deadline = clock::now_ms() + SESSION_DEADLINE_MS;
    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
    p.signing = Some(signing);
    p.host_blob = blob;
    p.host_blob_len = blob_len;
    p.client_key = client_key;
    serial_println!("sshd: pump session started");
}

fn finish_session(stack: &mut Stack, served: bool, fail: Option<&'static str>) {
    let p = pump();
    let Some(handle) = p.handle else {
        *p = Pump::empty();
        *pump_enc() = None;
        ensure_listener(stack);
        return;
    };
    let interop = p.interop;
    if served && fail.is_none() {
        serial_println!("sshd: session complete");
        // machine-checked by `cargo xtask smoke-ssh` (server VM)
        serial_println!("SSHD_SESSION_OK");
        if interop {
            serial_println!("SSHD_INTEROP_OK");
        }
    }
    if let Some(reason) = fail {
        serial_println!("sshd: connection dropped: {reason}");
        remember_fail(reason);
    }
    // Close out this connection: abort on failure, orderly FIN on success.
    // (A successful step may have already issued close(); closing again is
    // harmless and keeps the state machine simple.)
    {
        let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
        if sock.is_open() {
            if served && fail.is_none() {
                sock.close();
            } else {
                sock.abort();
            }
        }
    }
    *p = Pump::empty();
    *pump_enc() = None;
    ensure_listener(stack);
}
fn send_nb(stack: &mut Stack, handle: SocketHandle, data: &[u8]) -> Result<usize, &'static str> {
    stack.poll();
    match stack
        .sockets
        .get_mut::<tcp::Socket>(handle)
        .send_slice(data)
    {
        Ok(n) => Ok(n),
        Err(_) => Err("tcp send rejected (connection lost)"),
    }
}

fn recv_nb(stack: &mut Stack, handle: SocketHandle, dst: &mut [u8]) -> Result<usize, &'static str> {
    stack.poll();
    let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
    if sock.can_recv() {
        match sock.recv_slice(dst) {
            Ok(0) | Err(_) => Err("connection closed"),
            Ok(n) => Ok(n),
        }
    } else if !sock.may_recv() {
        Err("connection closed")
    } else {
        Ok(0)
    }
}

fn step_session(stack: &mut Stack, _cfg: &ServerConfig) -> Step {
    let p = pump();
    let handle = p.handle.expect("pump handle");
    // Absolute session budget (audit F1): every step checks it.
    if clock::now_ms() > p.session_deadline {
        return Step::Fail("session deadline exceeded");
    }
    // A closed socket at any point is a dropped connection.
    {
        let sock = stack.sockets.get::<tcp::Socket>(handle);
        if !sock.is_open() && !matches!(p.phase, PumpPhase::Closing) {
            return Step::Fail("connection closed");
        }
    }

    match p.phase {
        PumpPhase::RecvBanner => step_recv_banner(stack),
        PumpPhase::SendBanner => {
            let r = step_send(
                stack,
                PumpPhase::SendKexInit,
                "timeout sending server banner",
            );
            if matches!(r, Step::Pending) {
                let p = pump();
                if matches!(p.phase, PumpPhase::SendKexInit) && p.send_len == p.send_off {
                    let mut kexinit_wire = [0u8; ssh_wire::KEXINIT_WIRE_MAX];
                    let Some(kexinit_len) =
                        ssh_wire::encode_kexinit_server(&p.kex_cookie, &mut kexinit_wire)
                    else {
                        return Step::Fail("server KEXINIT does not fit its buffer");
                    };
                    p.send_buf[..kexinit_len].copy_from_slice(&kexinit_wire[..kexinit_len]);
                    p.send_len = kexinit_len;
                    p.send_off = 0;
                    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
                }
            }
            r
        }
        PumpPhase::SendKexInit => step_send_then(
            stack,
            PumpPhase::RecvKexInit,
            "timeout sending server kexinit",
            |p| {
                p.seq_tx = p.seq_tx.saturating_add(1); // KEXINIT was packet 0
                p.got = 0;
                p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
            },
        ),
        PumpPhase::RecvKexInit => step_recv_kexinit(stack),
        PumpPhase::RecvKexDhInit => step_recv_kexdhinit(stack),
        PumpPhase::SendKexDhReply => {
            let r = step_send(stack, PumpPhase::SendNewKeys, "timeout sending KEXDH_REPLY");
            if matches!(r, Step::Pending) {
                let p = pump();
                if matches!(p.phase, PumpPhase::SendNewKeys) && p.send_len == p.send_off {
                    // KEXDH_REPLY was fully sent: bump seq and queue NEWKEYS.
                    p.seq_tx = p.seq_tx.saturating_add(1);
                    let mut out = [0u8; 64];
                    match ssh_wire::encode_packet(
                        &[ssh_wire::SSH_MSG_NEWKEYS],
                        ssh_wire::BLOCK_SIZE,
                        ssh::fill_random,
                        &mut out,
                    ) {
                        Some(n) => {
                            p.send_buf[..n].copy_from_slice(&out[..n]);
                            p.send_len = n;
                            p.send_off = 0;
                            p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
                        }
                        None => return Step::Fail("NEWKEYS does not fit"),
                    }
                }
            }
            r
        }
        PumpPhase::SendNewKeys => step_send_then(
            stack,
            PumpPhase::RecvNewKeys,
            "timeout sending NEWKEYS",
            |p| {
                p.seq_tx = p.seq_tx.saturating_add(1);
                p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
                // p.got already points at leftover bytes (post-NEWKEYS ciphertext may follow)
            },
        ),
        PumpPhase::RecvNewKeys => step_recv_newkeys(stack),
        PumpPhase::EncSend => {
            let next = pump().next_phase;
            let r = step_send(stack, next, "timeout sending encrypted packet");
            if matches!(r, Step::Pending) {
                let p = pump();
                if p.phase == next {
                    // send completed
                    p.seq_tx = p.seq_tx.saturating_add(1);
                    if p.auth_limit_hit {
                        return Step::Fail("too many authentication failures");
                    }
                }
            }
            r
        }
        PumpPhase::EncRecvServiceOrAuth => step_enc_service_auth(stack),
        PumpPhase::EncChannelOpen => step_enc_channel_open(stack),
        PumpPhase::EncChannelExec => step_enc_channel_exec(stack),
        PumpPhase::EncChannelSendData => step_enc_channel_send_data(stack),
        PumpPhase::EncChannelSendEof => step_enc_channel_send_eof(stack),
        PumpPhase::EncChannelSendStatus => step_enc_channel_send_status(stack),
        PumpPhase::EncChannelSendClose => step_enc_channel_send_close(stack),
        PumpPhase::EncChannelCloseWait => step_enc_channel_close_wait(stack),
        PumpPhase::Closing => step_closing(stack),
    }
}

fn step_send(stack: &mut Stack, next: PumpPhase, timeout_msg: &'static str) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail(timeout_msg);
    }
    let remaining = p.send_len.saturating_sub(p.send_off);
    if remaining == 0 {
        p.phase = next;
        p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
        return Step::Pending; // advance next tick
    }
    let off = p.send_off;
    let end = p.send_len;
    let buf = p.send_buf;
    match send_nb(stack, p.handle.expect("pump handle"), &buf[off..end]) {
        Ok(0) => Step::Pending,
        Ok(n) => {
            let p = pump();
            p.send_off += n;
            if p.send_off >= p.send_len {
                p.phase = next;
                p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
            }
            Step::Pending
        }
        Err(e) => Step::Fail(e),
    }
}

fn step_send_then<F: FnOnce(&mut Pump)>(
    stack: &mut Stack,
    next: PumpPhase,
    timeout_msg: &'static str,
    f: F,
) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail(timeout_msg);
    }
    let remaining = p.send_len.saturating_sub(p.send_off);
    if remaining == 0 {
        p.phase = next;
        f(p);
        return Step::Pending;
    }
    let off = p.send_off;
    let end = p.send_len;
    let buf = p.send_buf;
    match send_nb(stack, p.handle.expect("pump handle"), &buf[off..end]) {
        Ok(0) => Step::Pending,
        Ok(n) => {
            let p = pump();
            p.send_off += n;
            if p.send_off >= p.send_len {
                p.phase = next;
                f(p);
            }
            Step::Pending
        }
        Err(e) => Step::Fail(e),
    }
}
fn step_recv_banner(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for the client banner");
    }
    let got = p.got;
    if got >= p.line.len() {
        return Step::Fail("malformed client banner");
    }
    let handle = p.handle.expect("pump handle");
    let recv_result = {
        let dst = &mut p.line[got..];
        recv_nb(stack, handle, dst)
    };
    match recv_result {
        Ok(0) => return Step::Pending,
        Ok(n) => {
            let p = pump();
            p.got += n;
        }
        Err(e) => return Step::Fail(e),
    }
    let p = pump();
    let got = p.got;
    match ssh_wire::decode_banner(&p.line[..got]) {
        ssh_wire::BannerStep::Incomplete => Step::Pending,
        ssh_wire::BannerStep::Failed(_) => Step::Fail("malformed client banner"),
        ssh_wire::BannerStep::Done { consumed, ident } => {
            let ident_len = ident.len().min(p.client_ident.len());
            p.client_ident[..ident_len].copy_from_slice(&ident[..ident_len]);
            p.client_ident_len = ident_len;
            let mut sbuf = [0u8; SANITIZE_CAP];
            let printable = ssh::sanitize(ident, &mut sbuf);
            serial_println!("sshd: client banner: {printable}");
            let leftover = got - consumed;
            if leftover > p.rx.len() {
                return Step::Fail("banner leftover exceeds the receive buffer");
            }
            p.rx[..leftover].copy_from_slice(&p.line[consumed..got]);
            p.got = leftover;

            // Exchange hash: V_C, V_S (I_C, I_S appended when KEXINITs are exchanged).
            let mut xh = Sha256::new();
            ssh::hash_string(&mut xh, &p.client_ident[..p.client_ident_len]);
            let v_s = ssh_wire::OUR_BANNER
                .strip_suffix(b"\r\n")
                .unwrap_or(ssh_wire::OUR_BANNER);
            ssh::hash_string(&mut xh, v_s);

            // Build server KEXINIT wire and save its payload for the hash.
            let mut cookie = [0u8; 16];
            for word in cookie.chunks_mut(4) {
                word.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
            }
            let mut kexinit_wire = [0u8; ssh_wire::KEXINIT_WIRE_MAX];
            let Some(kexinit_len) = ssh_wire::encode_kexinit_server(&cookie, &mut kexinit_wire)
            else {
                return Step::Fail("server KEXINIT does not fit its buffer");
            };
            let i_s = match ssh_wire::decode_packet(&kexinit_wire[..kexinit_len]) {
                ssh_wire::PacketStep::Done { payload, .. } => payload,
                _ => return Step::Fail("server KEXINIT does not decode (encoder bug)"),
            };
            if i_s.len() > p.i_s.len() {
                return Step::Fail("server KEXINIT payload too large");
            }
            p.i_s[..i_s.len()].copy_from_slice(i_s);
            p.i_s_len = i_s.len();
            p.kex_cookie = cookie;
            p.xh = Some(xh);

            // Queue banner send, then KEXINIT.
            let blen = ssh_wire::OUR_BANNER.len();
            if blen > p.send_buf.len() {
                return Step::Fail("banner does not fit");
            }
            p.send_buf[..blen].copy_from_slice(ssh_wire::OUR_BANNER);
            p.send_len = blen;
            p.send_off = 0;
            p.phase = PumpPhase::SendBanner;
            p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
            Step::Pending
        }
    }
}

fn recv_plain_try(
    p: &mut Pump,
    stack: &mut Stack,
) -> Result<Option<(usize, usize, usize)>, &'static str> {
    // Try to receive more bytes if available.
    if p.got < p.rx.len() {
        match recv_nb(stack, p.handle.expect("pump handle"), &mut p.rx[p.got..]) {
            Ok(0) => {}
            Ok(n) => p.got += n,
            Err(e) => return Err(e),
        }
    }
    match ssh_wire::decode_packet_block(&p.rx[..p.got], ssh_wire::BLOCK_SIZE) {
        ssh_wire::PacketStep::Done { consumed, payload } => {
            let start = payload.as_ptr() as usize - p.rx.as_ptr() as usize;
            let end = start + payload.len();
            Ok(Some((start, end, consumed)))
        }
        ssh_wire::PacketStep::Incomplete => {
            if p.got >= p.rx.len() {
                Err("plaintext packet exceeds the receive buffer")
            } else {
                Ok(None)
            }
        }
        ssh_wire::PacketStep::Failed(_) => Err("malformed plaintext packet"),
    }
}

fn consume_rx(p: &mut Pump, consumed: usize) {
    p.rx.copy_within(consumed..p.got, 0);
    p.got -= consumed;
}
fn step_recv_kexinit(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for a plaintext packet");
    }
    match recv_plain_try(p, stack) {
        Ok(None) => Step::Pending,
        Err(e) => Step::Fail(e),
        Ok(Some((s, e, used))) => {
            let p = pump();
            let payload = &p.rx[s..e];
            let client = match ssh_wire::parse_kexinit(payload) {
                Ok(k) => k,
                Err(_) => return Step::Fail("malformed client KEXINIT"),
            };
            if let Some(xh) = p.xh.as_mut() {
                // I_C then I_S (RFC4253 §8)
                ssh::hash_string(xh, payload);
                let mut i_s = [0u8; 320];
                let i_s_len = p.i_s_len;
                i_s[..i_s_len].copy_from_slice(&p.i_s[..i_s_len]);
                ssh::hash_string(xh, &i_s[..i_s_len]);
            }
            let negotiated = ssh_wire::intersect_as_server(&client);
            if let Err(_missing) = ssh_wire::check_must_have(&negotiated) {
                return Step::Fail("algorithm negotiation failed");
            }
            let mut a = [0u8; 64];
            let mut b = [0u8; 64];
            let kex = ssh::sanitize(choice(negotiated.kex), &mut a);
            serial_println!("sshd: negotiated kex: {kex}");
            let enc = ssh::sanitize(choice(negotiated.enc_c2s), &mut b);
            let mac = ssh::sanitize(choice(negotiated.mac_c2s), &mut a);
            serial_println!("sshd: negotiated enc/mac: {enc} / {mac}");
            serial_println!("SSHD_KEXINIT_OK");
            p.negotiated = Some(negotiated);
            consume_rx(p, used);
            p.seq_rx += 1;
            p.phase = PumpPhase::RecvKexDhInit;
            p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
            Step::Pending
        }
    }
}
fn step_recv_kexdhinit(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for a plaintext packet");
    }
    match recv_plain_try(p, stack) {
        Ok(None) => Step::Pending,
        Err(e) => Step::Fail(e),
        Ok(Some((s, e, used))) => {
            let p = pump();
            let payload = &p.rx[s..e];
            let e_pub = match ssh_wire::parse_kexdh_init(payload) {
                Ok(v) => v,
                Err(_) => return Step::Fail("malformed KEXDH_INIT"),
            };
            let Some(signing) = p.signing.take() else {
                return Step::Fail("host key missing");
            };
            let mut host_key_blob = [0u8; ssh_wire::ED25519_KEY_BLOB_LEN];
            let host_key_blob_len = p.host_blob_len;
            host_key_blob[..host_key_blob_len].copy_from_slice(&p.host_blob[..host_key_blob_len]);

            let mut priv_bytes = [0u8; 32];
            for chunk in priv_bytes.chunks_mut(4) {
                chunk.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
            }
            let secret = StaticSecret::from(priv_bytes);
            priv_bytes.fill(0);
            let f = *PublicKey::from(&secret).as_bytes();
            let shared = secret.diffie_hellman(&PublicKey::from(e_pub));
            if ssh_wire::ct_eq(shared.as_bytes(), &[0u8; 32]) {
                return Step::Fail("all-zero shared secret (small-order client value)");
            }

            // H = SHA256(string(V_C) || string(V_S) || string(I_C) ||
            //     string(I_S) || string(K_S) || string(e) || string(f) ||
            //     mpint(K))
            let Some(xh) = p.xh.take() else {
                return Step::Fail("missing exchange hash");
            };
            let mut xh = xh;
            ssh::hash_string(&mut xh, &host_key_blob[..host_key_blob_len]);
            ssh::hash_string(&mut xh, &e_pub);
            ssh::hash_string(&mut xh, &f);
            let mut kbuf = [0u8; 40];
            let Some(klen) = ssh_wire::encode_mpint(shared.as_bytes(), &mut kbuf) else {
                return Step::Fail("shared secret does not fit the mpint buffer");
            };
            xh.update(&kbuf[..klen]);
            let h: [u8; 32] = xh.finalize().into();

            let signature = signing.sign(&h);
            let mut sig_blob = [0u8; ssh_wire::ED25519_SIG_BLOB_LEN];
            let Some(sig_len) =
                ssh_wire::ed25519_signature_blob(&signature.to_bytes(), &mut sig_blob)
            else {
                return Step::Fail("signature blob does not fit its buffer");
            };
            let mut reply = [0u8; 512];
            let Some(reply_len) = ssh_wire::kexdh_reply_payload(
                &host_key_blob[..host_key_blob_len],
                &f,
                &sig_blob[..sig_len],
                &mut reply,
            ) else {
                return Step::Fail("KEXDH_REPLY does not fit its buffer");
            };
            // frame it for sending
            let mut out = [0u8; 512];
            let Some(n) = ssh_wire::encode_packet(
                &reply[..reply_len],
                ssh_wire::BLOCK_SIZE,
                ssh::fill_random,
                &mut out,
            ) else {
                return Step::Fail("KEXDH_REPLY packet does not fit");
            };

            // derive keys
            let Some(negotiated) = p.negotiated else {
                return Step::Fail("missing negotiation");
            };
            let key_len = match negotiated.enc_c2s {
                Some("aes128-ctr") => 16usize,
                _ => return Step::Fail("negotiated cipher has no key length"),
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
            for (letter, outk) in [
                (b'A', &mut d.iv_c2s[..]),
                (b'B', &mut d.iv_s2c[..]),
                (b'C', &mut d.key_c2s[..key_len]),
                (b'D', &mut d.key_s2c[..key_len]),
                (b'E', &mut d.mac_c2s[..]),
                (b'F', &mut d.mac_s2c[..]),
            ] {
                if ssh::kdf_checked(letter, shared.as_bytes(), &h, outk).is_err() {
                    return Step::Fail("key derivation failed");
                }
            }

            p.derived = Some(d);
            p.session_id = h;
            // keep signing back? no, we took it; not needed after signing
            p.signing = Some(signing);

            consume_rx(p, used);
            p.seq_rx += 1;
            p.send_buf[..n].copy_from_slice(&out[..n]);
            p.send_len = n;
            p.send_off = 0;
            p.phase = PumpPhase::SendKexDhReply;
            p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
            serial_println!("sshd: key exchange complete (host-key signature sent)");
            Step::Pending
        }
    }
}
fn step_recv_newkeys(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for a plaintext packet");
    }
    match recv_plain_try(p, stack) {
        Ok(None) => Step::Pending,
        Err(e) => Step::Fail(e),
        Ok(Some((s, e, used))) => {
            let p = pump();
            let payload = &p.rx[s..e];
            if payload != [ssh_wire::SSH_MSG_NEWKEYS] {
                return Step::Fail("expected a bare SSH_MSG_NEWKEYS from the client");
            }
            consume_rx(p, used);
            p.seq_rx += 1;
            // Activate encrypted transport. Leftover bytes (p.got) are already ciphertext.
            let Some(derived) = p.derived.as_ref() else {
                return Step::Fail("missing derived keys");
            };
            let tx_dir = ssh::direction(
                &derived.key_s2c[..derived.key_len_s2c],
                &derived.iv_s2c,
                derived.mac_s2c,
            );
            let rx_dir = ssh::direction(
                &derived.key_c2s[..derived.key_len_c2s],
                &derived.iv_c2s,
                derived.mac_c2s,
            );
            p.tx_dir = Some(tx_dir);
            p.rx_dir = Some(rx_dir);
            // Move leftover ciphertext into the static enc rx buffer.
            let got = p.got;
            let rxbuf = pump_rx();
            rxbuf[..got].copy_from_slice(&p.rx[..got]);
            *pump_enc() = Some(ssh_wire::EncryptedRx::new(rxbuf, got));
            p.enc_ready = true;
            p.phase = PumpPhase::EncRecvServiceOrAuth;
            p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
            Step::Pending
        }
    }
}
fn queue_enc_send(payload: &[u8], next: PumpPhase) -> Step {
    let p = pump();
    let Some(tx) = p.tx_dir.as_mut() else {
        return Step::Fail("tx direction missing");
    };
    let mut buf = [0u8; 512];
    let Some(n) = ssh_wire::seal_packet(payload, ssh::fill_random, tx, p.seq_tx, &mut buf) else {
        return Step::Fail("sealed outgoing packet does not fit");
    };
    p.send_buf[..n].copy_from_slice(&buf[..n]);
    p.send_len = n;
    p.send_off = 0;
    p.next_phase = next;
    p.phase = PumpPhase::EncSend;
    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
    Step::Pending
}

fn enc_try_recv(stack: &mut Stack, out: &mut [u8]) -> Result<Option<usize>, &'static str> {
    // Feed available bytes.
    let p = pump();
    let handle = p.handle.expect("pump handle");
    let Some(enc) = pump_enc().as_mut() else {
        return Err("encrypted rx missing");
    };
    match enc.spare() {
        Ok(space) => match recv_nb(stack, handle, space) {
            Ok(0) => {}
            Ok(n) => enc.commit(n),
            Err(e) => return Err(e),
        },
        Err(_) => return Err("receive buffer full before the packet completed"),
    }
    let p = pump();
    let Some(enc) = pump_enc().as_mut() else {
        return Err("encrypted rx missing");
    };
    let Some(rx_dir) = p.rx_dir.as_mut() else {
        return Err("rx direction missing");
    };
    match enc.next(rx_dir, p.seq_rx) {
        Ok(Some(range)) => {
            let bytes = enc.bytes();
            let Some(pl) = bytes.get(range.0..range.1) else {
                return Err("encrypted payload range out of bounds");
            };
            let Some(dst) = out.get_mut(..pl.len()) else {
                return Err("encrypted payload exceeds the copy buffer");
            };
            dst.copy_from_slice(pl);
            let len = pl.len();
            enc.consume();
            let p = pump();
            p.seq_rx += 1;
            Ok(Some(len))
        }
        Ok(None) => Ok(None),
        Err(ssh_wire::OpenError::MacMismatch) => Err("encrypted packet MAC mismatch"),
        Err(ssh_wire::OpenError::Full) | Err(ssh_wire::OpenError::TooLarge) => {
            Err("encrypted packet exceeds the receive buffer")
        }
        Err(ssh_wire::OpenError::Packet(_)) => Err("malformed encrypted packet"),
    }
}
fn step_enc_service_auth(stack: &mut Stack) -> Step {
    let p = pump();
    // If a banner is pending after SERVICE_ACCEPT, send it now.
    if p.pending_banner {
        p.pending_banner = false;
        if let Some(msg) = take_fail() {
            let msg = banner_reason(msg);
            let mut bbuf = [0u8; 192];
            if let Some(n) = ssh_wire::userauth_banner_payload(msg, &mut bbuf) {
                serial_println!("sshd: replaying last failure as banner");
                return queue_enc_send(&bbuf[..n], PumpPhase::EncRecvServiceOrAuth);
            } else {
                serial_println!("sshd: banner does not fit");
            }
        }
        // no banner to send, fall through to recv
    }

    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for an encrypted packet");
    }
    let mut payload = [0u8; PAYLOAD_CAP];
    let plen = match enc_try_recv(stack, &mut payload) {
        Ok(None) => return Step::Pending,
        Ok(Some(n)) => n,
        Err(e) => return Step::Fail(e),
    };
    let p = pump();
    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS; // got a packet: refresh step deadline
    let msg = payload[0];
    match msg {
        ssh_wire::SSH_MSG_IGNORE | ssh_wire::SSH_MSG_DEBUG | ssh_wire::SSH_MSG_UNIMPLEMENTED => {
            p.noise += 1;
            if p.noise > super::NOISE_MAX {
                return Step::Fail("too many IGNORE/DEBUG messages");
            }
            Step::Pending
        }
        ssh_wire::SSH_MSG_KEXINIT => Step::Fail("rekey not supported"),
        ssh_wire::SSH_MSG_SERVICE_REQUEST => {
            if p.service_accepted {
                return Step::Fail("duplicate SERVICE_REQUEST");
            }
            let name = match ssh_wire::parse_service_request(&payload[..plen]) {
                Ok(n) => n,
                Err(_) => return Step::Fail("malformed SERVICE_REQUEST"),
            };
            if name != b"ssh-userauth" {
                return Step::Fail("SERVICE_REQUEST named an unknown service");
            }
            let mut buf = [0u8; 64];
            let Some(n) = ssh_wire::service_accept_payload(b"ssh-userauth", &mut buf) else {
                return Step::Fail("SERVICE_ACCEPT does not fit");
            };
            p.service_accepted = true;
            p.pending_banner = true; // send after accept goes out
            queue_enc_send(&buf[..n], PumpPhase::EncRecvServiceOrAuth)
        }
        ssh_wire::SSH_MSG_USERAUTH_REQUEST => {
            if !p.service_accepted {
                return Step::Fail("USERAUTH_REQUEST before the service request");
            }
            // Inline auth decision (non-blocking: only queue sends).
            let req = match ssh_wire::parse_userauth_request(&payload[..plen]) {
                Ok(r) => r,
                Err(_) => return Step::Fail("malformed USERAUTH_REQUEST"),
            };
            if req.service != ssh_wire::AUTH_SERVICE {
                return Step::Fail("USERAUTH_REQUEST named a different service");
            }
            if !SERVER_USERS.contains(&req.user) {
                let mut sbuf = [0u8; SANITIZE_CAP];
                let user = ssh::sanitize(req.user, &mut sbuf);
                serial_println!("sshd: user {user} is not one of the server accounts");
                return queue_auth_failure();
            }
            if req.method == b"none" {
                serial_println!("sshd: auth method none refused (publickey only)");
                return queue_auth_failure();
            }
            let key = match ssh_wire::parse_ed25519_key_blob(req.key_blob) {
                Ok(k) => k,
                Err(_) => return Step::Fail("publickey request carried a malformed key blob"),
            };
            // need cfg.client_key - we don't have cfg stored; compare against?
            // We must check the authorized key. Store it in pump.
            let p = pump();
            if !ssh_wire::ct_eq(&key, &p.client_key) {
                let mut sbuf = [0u8; SANITIZE_CAP];
                let user = ssh::sanitize(req.user, &mut sbuf);
                serial_println!("sshd: user {user}: key is not in authorized_keys");
                return queue_auth_failure();
            }
            if !req.has_signature {
                let mut buf = [0u8; 128];
                let Some(n) = ssh_wire::userauth_pk_ok_payload(req.key_blob, &mut buf) else {
                    return Step::Fail("PK_OK does not fit its buffer");
                };
                let p = pump();
                p.probes += 1;
                if p.probes > super::PROBES_MAX {
                    return Step::Fail("too many publickey probes");
                }
                serial_println!("sshd: authorized key probe accepted (PK_OK)");
                return queue_enc_send(&buf[..n], PumpPhase::EncRecvServiceOrAuth);
            }
            // Signed request: verify.
            let mut signed = [0u8; 4 + 32 + PAYLOAD_CAP];
            let p = pump();
            let session_id = p.session_id;
            let Some(n) =
                ssh_wire::userauth_signed_data(&session_id, req.signed_prefix, &mut signed)
            else {
                return Step::Fail("signed-data buffer is too small");
            };
            let sig = match ssh_wire::parse_ed25519_signature_blob(req.signature) {
                Ok(s) => s,
                Err(_) => {
                    return Step::Fail("publickey request carried a malformed signature blob");
                }
            };
            let vk = match VerifyingKey::from_bytes(&key) {
                Ok(v) => v,
                Err(_) => return Step::Fail("authorized key is not a valid ed25519 key"),
            };
            if vk
                .verify(&signed[..n], &Signature::from_bytes(&sig))
                .is_err()
            {
                serial_println!("sshd: publickey signature does not verify");
                return queue_auth_failure();
            }
            // Accepted.
            let mut buf = [0u8; 8];
            let Some(n) = ssh_wire::userauth_success_payload(&mut buf) else {
                return Step::Fail("USERAUTH_SUCCESS does not fit");
            };
            let mut sbuf = [0u8; SANITIZE_CAP];
            let user = ssh::sanitize(req.user, &mut sbuf);
            serial_println!("sshd: user {user}: authenticated with publickey (ssh-ed25519)");
            let p = pump();
            p.interop = req.user == INTEROP_USER;
            queue_enc_send(&buf[..n], PumpPhase::EncChannelOpen)
        }
        other => {
            serial_println!("sshd: unexpected message {other} before authentication");
            Step::Fail("unexpected pre-auth message")
        }
    }
}

fn queue_auth_failure() -> Step {
    let mut buf = [0u8; 64];
    let Some(n) = ssh_wire::userauth_failure_payload(b"publickey", false, &mut buf) else {
        return Step::Fail("USERAUTH_FAILURE does not fit");
    };
    let p = pump();
    p.failures += 1;
    if p.failures >= AUTH_ATTEMPTS_MAX {
        p.auth_limit_hit = true;
    }
    queue_enc_send(&buf[..n], PumpPhase::EncRecvServiceOrAuth)
}
fn step_enc_channel_open(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for an encrypted packet");
    }
    let mut payload = [0u8; PAYLOAD_CAP];
    let plen = match enc_try_recv(stack, &mut payload) {
        Ok(None) => return Step::Pending,
        Ok(Some(n)) => n,
        Err(e) => return Step::Fail(e),
    };
    let p = pump();
    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
    if payload.first() != Some(&ssh_wire::SSH_MSG_CHANNEL_OPEN) {
        return Step::Fail("expected CHANNEL_OPEN after authentication");
    }
    let open = match ssh_wire::parse_channel_open(&payload[..plen]) {
        Ok(o) => o,
        Err(_) => return Step::Fail("malformed CHANNEL_OPEN"),
    };
    if open.channel_type != b"session" {
        return Step::Fail("CHANNEL_OPEN type is not session");
    }
    p.client_channel = open.sender_channel;
    p.client_max_packet = open.max_packet;
    let mut buf = [0u8; 64];
    let Some(n) = ssh_wire::channel_open_confirmation_payload(
        p.client_channel,
        SERVER_CHANNEL,
        CHANNEL_WINDOW,
        MAX_PACKET,
        &mut buf,
    ) else {
        return Step::Fail("CHANNEL_OPEN_CONFIRMATION does not fit");
    };
    serial_println!(
        "sshd: session channel open (client channel {})",
        p.client_channel
    );
    p.chan_opened = true;
    queue_enc_send(&buf[..n], PumpPhase::EncChannelExec)
}
fn step_enc_channel_exec(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for an encrypted packet");
    }
    let mut payload = [0u8; PAYLOAD_CAP];
    let plen = match enc_try_recv(stack, &mut payload) {
        Ok(None) => return Step::Pending,
        Ok(Some(n)) => n,
        Err(e) => return Step::Fail(e),
    };
    let p = pump();
    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
    let Some(&msg) = payload.first() else {
        return Step::Fail("empty channel payload");
    };
    match msg {
        ssh_wire::SSH_MSG_CHANNEL_REQUEST => {
            let req = match ssh_wire::parse_channel_request(&payload[..plen]) {
                Ok(r) => r,
                Err(_) => return Step::Fail("malformed CHANNEL_REQUEST"),
            };
            if req.recipient_channel != SERVER_CHANNEL {
                return Step::Fail("channel request names another channel");
            }
            if req.request_type != b"exec" {
                if req.want_reply {
                    let mut buf = [0u8; 64];
                    let Some(n) = ssh_wire::channel_number_payload(
                        ssh_wire::SSH_MSG_CHANNEL_FAILURE,
                        SERVER_CHANNEL,
                        &mut buf,
                    ) else {
                        return Step::Fail("CHANNEL_FAILURE does not fit");
                    };
                    return queue_enc_send(&buf[..n], PumpPhase::EncChannelExec);
                }
                return Step::Pending;
            }
            // exec
            let cmd_len = req.exec_command.len().min(p.exec_cmd.len());
            p.exec_cmd[..cmd_len].copy_from_slice(&req.exec_command[..cmd_len]);
            p.exec_cmd_len = cmd_len;
            p.exec_reply = req.want_reply;
            // run command
            let mut cmd = [0u8; ssh_wire::EXEC_COMMAND_MAX];
            cmd[..cmd_len].copy_from_slice(&p.exec_cmd[..cmd_len]);
            let mut out = [0u8; ssh_wire::EXEC_COMMAND_MAX];
            let (out_len, status) = super::exec::run_command(stack, &cmd[..cmd_len], &mut out);
            let p = pump();
            p.out_buf[..out_len].copy_from_slice(&out[..out_len]);
            p.out_len = out_len;
            p.out_status = status;
            let mut sbuf = [0u8; SANITIZE_CAP];
            let text = ssh::sanitize(&p.exec_cmd[..p.exec_cmd_len], &mut sbuf);
            serial_println!("sshd: exec request: {text}");

            if p.exec_reply {
                let mut buf = [0u8; 64];
                let Some(n) = ssh_wire::channel_number_payload(
                    ssh_wire::SSH_MSG_CHANNEL_SUCCESS,
                    SERVER_CHANNEL,
                    &mut buf,
                ) else {
                    return Step::Fail("CHANNEL_SUCCESS does not fit");
                };
                // after success, send data/eof/status/close
                p.next_phase = PumpPhase::EncChannelSendData;
                return queue_enc_send(&buf[..n], PumpPhase::EncChannelSendData);
            }
            // no reply needed, go straight to output
            prepare_channel_output_send()
        }
        ssh_wire::SSH_MSG_CHANNEL_WINDOW_ADJUST | ssh_wire::SSH_MSG_CHANNEL_EOF => {
            p.channel_tolerated += 1;
            if p.channel_tolerated > CHANNEL_TOLERANCE_MAX {
                return Step::Fail("too many non-progress channel messages before exec");
            }
            Step::Pending
        }
        ssh_wire::SSH_MSG_IGNORE | ssh_wire::SSH_MSG_DEBUG | ssh_wire::SSH_MSG_UNIMPLEMENTED => {
            p.noise += 1;
            if p.noise > super::NOISE_MAX {
                return Step::Fail("too many IGNORE/DEBUG messages");
            }
            Step::Pending
        }
        other => {
            serial_println!("sshd: unexpected message {other} before exec");
            Step::Fail("unexpected message before exec")
        }
    }
}

fn prepare_channel_output_send() -> Step {
    let p = pump();
    if p.out_len > 0 {
        // send one data packet (output is small; fits MAX_PACKET/PAYLOAD_CAP)
        let mut buf = [0u8; 512];
        let out_len = p.out_len;
        let mut out = [0u8; ssh_wire::EXEC_COMMAND_MAX];
        out[..out_len].copy_from_slice(&p.out_buf[..out_len]);
        let Some(n) = ssh_wire::channel_data_payload(SERVER_CHANNEL, &out[..out_len], &mut buf)
        else {
            return Step::Fail("exec output does not fit the channel data packet");
        };
        p.out_len = 0; // mark as sent
        return queue_enc_send(&buf[..n], PumpPhase::EncChannelSendEof);
    }
    // no data, go to eof
    queue_eof()
}

fn step_enc_channel_send_data(_stack: &mut Stack) -> Step {
    // Should not be reached directly; data is queued by prepare/exec.
    prepare_channel_output_send()
}

fn queue_eof() -> Step {
    let mut buf = [0u8; 64];
    let Some(n) =
        ssh_wire::channel_number_payload(ssh_wire::SSH_MSG_CHANNEL_EOF, SERVER_CHANNEL, &mut buf)
    else {
        return Step::Fail("CHANNEL_EOF does not fit");
    };
    queue_enc_send(&buf[..n], PumpPhase::EncChannelSendStatus)
}

fn step_enc_channel_send_eof(_stack: &mut Stack) -> Step {
    queue_eof()
}

fn step_enc_channel_send_status(_stack: &mut Stack) -> Step {
    let p = pump();
    let status = p.out_status;
    let mut buf = [0u8; 64];
    let Some(n) = ssh_wire::channel_exit_status_payload(SERVER_CHANNEL, status, &mut buf) else {
        return Step::Fail("exit-status does not fit");
    };
    queue_enc_send(&buf[..n], PumpPhase::EncChannelSendClose)
}

fn step_enc_channel_send_close(_stack: &mut Stack) -> Step {
    let p = pump();
    let status = p.out_status;
    let mut buf = [0u8; 64];
    let Some(n) =
        ssh_wire::channel_number_payload(ssh_wire::SSH_MSG_CHANNEL_CLOSE, SERVER_CHANNEL, &mut buf)
    else {
        return Step::Fail("CHANNEL_CLOSE does not fit");
    };
    serial_println!("sshd: exec status {status}, channel closing");
    queue_enc_send(&buf[..n], PumpPhase::EncChannelCloseWait)
}
fn step_enc_channel_close_wait(stack: &mut Stack) -> Step {
    let p = pump();
    if clock::now_ms() > p.step_deadline {
        return Step::Fail("timeout waiting for an encrypted packet");
    }
    let mut payload = [0u8; PAYLOAD_CAP];
    let _plen = match enc_try_recv(stack, &mut payload) {
        Ok(None) => return Step::Pending,
        Ok(Some(n)) => n,
        Err(e) => return Step::Fail(e),
    };
    let p = pump();
    p.step_deadline = clock::now_ms() + STEP_DEADLINE_MS;
    match payload.first().copied() {
        Some(ssh_wire::SSH_MSG_CHANNEL_CLOSE) => {
            // Orderly close: FIN the socket; the markers are emitted by
            // finish_session to keep one source of truth.
            let sock = stack
                .sockets
                .get_mut::<tcp::Socket>(p.handle.expect("pump handle"));
            if sock.is_open() {
                sock.close();
            }
            Step::Done(true)
        }
        Some(ssh_wire::SSH_MSG_CHANNEL_EOF) | Some(ssh_wire::SSH_MSG_CHANNEL_WINDOW_ADJUST) => {
            p.close_tolerated += 1;
            if p.close_tolerated > CHANNEL_TOLERANCE_MAX {
                return Step::Fail("too many non-progress messages while closing");
            }
            Step::Pending
        }
        Some(ssh_wire::SSH_MSG_IGNORE)
        | Some(ssh_wire::SSH_MSG_DEBUG)
        | Some(ssh_wire::SSH_MSG_UNIMPLEMENTED) => {
            p.noise += 1;
            if p.noise > super::NOISE_MAX {
                return Step::Fail("too many IGNORE/DEBUG messages");
            }
            Step::Pending
        }
        _ => Step::Fail("expected CHANNEL_CLOSE"),
    }
}

fn step_closing(stack: &mut Stack) -> Step {
    let p = pump();
    let handle = p.handle.expect("pump handle");
    stack.poll();
    let state = stack.sockets.get::<tcp::Socket>(handle).state();
    if matches!(state, tcp::State::Closed | tcp::State::TimeWait) {
        return Step::Done(true);
    }
    if clock::now_ms() > p.close_deadline {
        return Step::Done(true);
    }
    Step::Pending
}
