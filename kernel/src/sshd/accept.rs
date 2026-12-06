//! Bounded listener, sequential accept windows, and boot-proof coordination.

use super::*;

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

        match session(stack, handle, &signing, &blob[..blob_len], cfg) {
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
        // authenticated `screenshot` exec armed the one-shot port, but this
        // boot path (disk keys / the `sshd` module) has **no periodic
        // services pump** — the boot chain only polls the stack in its own
        // network phases and the interactive shell does not poll at all.
        // Without a driver the dump stopped the moment those phases ended,
        // while the lane's reader blocked forever on a socket nobody closed.
        // Drive the transfer here, bounded by a hard wall clock: each
        // `screenshot::pump` is one non-blocking row batch, and the arm,
        // transfer and stall deadlines (kernel/src/screenshot.rs) guarantee
        // this loop cannot hold the boot for a slow or absent reader.
        if crate::screenshot::armed() {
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

/// Serve one client that has **already** completed the TCP handshake —
/// the combined-mode (`tabshell` + `sshd` module) mirror of [`serve_once`],
/// called from the service pump (`kernel/src/services.rs`).
///
/// Returns `false` immediately unless the listener socket is `Established`
/// (packet §4 rule 5: the pump never blocks without a peer). With a peer, the
/// existing [`session`] runs to completion inside the caller's syscall
/// context — the one deliberate block, bounded by `SESSION_DEADLINE_MS` — and
/// the listener is re-armed so a later client can connect from a later tick.
pub(crate) fn serve_ready(stack: &mut Stack, cfg: &ServerConfig) -> bool {
    let handle = stack.listen_handle;
    if stack.sockets.get::<tcp::Socket>(handle).state() != tcp::State::Established {
        // A previous session may have left the socket closing/closed. Re-arm
        // (only that state; `Listen`/`SynReceived` are preserved untouched so
        // an in-flight handshake is never aborted).
        ensure_listener(stack);
        return false;
    }
    let Some((signing, blob, blob_len)) = host_identity(cfg) else {
        serial_println!("sshd: host key blob does not fit");
        return false;
    };
    if let Some(remote) = stack.sockets.get::<tcp::Socket>(handle).remote_endpoint() {
        serial_println!("sshd: client connected from {remote}");
    } else {
        serial_println!("sshd: client connected");
    }
    let outcome = session(stack, handle, &signing, &blob[..blob_len], cfg);
    let served = match outcome {
        Ok(interop) => {
            serial_println!("sshd: session complete");
            // machine-checked by `cargo xtask smoke-ssh` (server VM)
            serial_println!("SSHD_SESSION_OK");
            if interop {
                serial_println!("SSHD_INTEROP_OK");
            }
            true
        }
        Err(reason) => {
            serial_println!("sshd: connection dropped: {reason}");
            remember_fail(reason);
            false
        }
    };
    // Close out this connection: abort on a failed session (no data to
    // drain), orderly FIN otherwise. Either way the listener is re-armed for
    // the next pump-delivered client.
    {
        let sock = stack.sockets.get_mut::<tcp::Socket>(handle);
        if sock.is_open() {
            if served {
                sock.close();
            } else {
                sock.abort();
            }
        }
    }
    ensure_listener(stack);
    served
}
