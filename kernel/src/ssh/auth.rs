//! Authenticated-phase SSH wire state, public-key authentication, and the
//! two-VM harness' bounded session-channel exec proof.

use super::transport::{fatal, recv_enc, send_sealed};
use super::{AUTH_BANNER_MAX, AuthKey, Direction, SANITIZE_CAP, sanitize};
use crate::netstack::Stack;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use smoltcp::iface::SocketHandle;

/// The live wire state of an authenticated phase: per-direction keys,
/// the shared receive buffer and both sequence counters. Grouped so a
/// user-auth step borrows one value instead of six; the counters belong
/// to the connection and are never reset (RFC4253 §6.4).
pub(super) struct AuthWire<'a, 'b> {
    pub(super) handle: SocketHandle,
    pub(super) tx_dir: &'a mut Direction,
    pub(super) rx_dir: &'a mut Direction,
    pub(super) enc_rx: &'a mut ssh_wire::EncryptedRx<'b>,
    pub(super) seq_tx: &'a mut u32,
    pub(super) seq_rx: &'a mut u32,
}

impl AuthWire<'_, '_> {
    /// Seal and send one payload, advancing the transmit counter.
    fn send(&mut self, stack: &mut Stack, payload: &[u8]) {
        send_sealed(stack, self.handle, payload, self.tx_dir, *self.seq_tx);
        *self.seq_tx += 1;
    }

    /// Receive one user-auth answer, skipping up to [`AUTH_BANNER_MAX`]
    /// `SSH_MSG_USERAUTH_BANNER` packets first (RFC4252 §5.4 lets a
    /// server send them at any point during authentication). Banners
    /// are parsed, printed sanitized and bounded — never treated as an
    /// answer.
    ///
    /// Returns the payload's range in [`Self::bytes`]; the caller reads
    /// it, then calls [`Self::consume`]. The receive counter advances
    /// for **every** packet received, the returned one included.
    fn recv_answer(&mut self, stack: &mut Stack) -> (usize, usize) {
        let mut banners = 0usize;
        loop {
            let (s, e) = recv_enc(stack, self.handle, self.enc_rx, self.rx_dir, *self.seq_rx);
            *self.seq_rx += 1;
            let bytes = self.enc_rx.bytes();
            let Some(p) = bytes.get(s..e) else {
                fatal("encrypted payload range out of bounds");
            };
            let Some(&msg) = p.first() else {
                fatal("empty encrypted payload");
            };
            if msg != ssh_wire::SSH_MSG_USERAUTH_BANNER {
                return (s, e);
            }
            if banners >= AUTH_BANNER_MAX {
                fatal("too many USERAUTH_BANNER packets (auth answer never came)");
            }
            banners += 1;
            match ssh_wire::parse_userauth_banner(p) {
                Ok(banner) => {
                    if !banner.message.is_empty() {
                        // Wire bytes: sanitize before the macro (it
                        // evaluates its arguments twice).
                        let mut sbuf = [0u8; SANITIZE_CAP];
                        let text = sanitize(banner.message, &mut sbuf);
                        serial_println!("ssh: server banner: {text}");
                    }
                }
                Err(err) => {
                    serial_println!("ssh: malformed USERAUTH_BANNER: {err:?}");
                    crate::halt();
                }
            }
            self.enc_rx.consume();
        }
    }

    /// The decrypted payload bytes of the last received packet.
    fn bytes(&self) -> &[u8] {
        self.enc_rx.bytes()
    }

    /// Release the last received packet.
    fn consume(&mut self) {
        self.enc_rx.consume();
    }
}

/// Print an ed25519 public blob and its SHA-256 fingerprint — the only
/// key material that ever reaches the log. `key_blob` is public by
/// construction (RFC4252 §7: the blob is sent on the wire in the clear
/// to every server).
pub(crate) fn print_public_key(prefix: &str, key_blob: &[u8]) {
    let mut hasher = Sha256::new();
    hasher.update(key_blob);
    let digest: [u8; 32] = hasher.finalize().into();
    let mut fp = [0u8; ssh_wire::FINGERPRINT_LEN];
    let n = match ssh_wire::write_fingerprint(&digest, &mut fp) {
        Some(n) => n,
        None => return, // unreachable: the buffer is the exact size
    };
    let text = core::str::from_utf8(&fp[..n]).unwrap_or("?");

    let mut b64 = [0u8; 96];
    let text64 = match ssh_wire::base64_encode(key_blob, true, &mut b64) {
        Some(m) => core::str::from_utf8(&b64[..m]).unwrap_or("?"),
        None => "?",
    };
    serial_println!("{prefix} ssh-ed25519 {text64} ({text})");
}

/// S3 (docs/git-ssh-deps.md §B.4): probe-then-sign `publickey` auth.
///
/// 1. derive the ed25519 key from the seed ([`AuthKey`]),
/// 2. send the RFC4252 §7 **probe** — `boolean FALSE`, no signature,
/// 3. `SSH_MSG_USERAUTH_PK_OK` → sign `session_id || probe` (the probe
///    bytes are exactly the signed request's prefix, boolean FALSE
///    included — RFC4252 §7) and send the signed request; then
///    `SUCCESS` (authenticated) or `FAILURE` (key registered nowhere),
/// 4. `SSH_MSG_USERAUTH_FAILURE` → the boot path's expected verdict:
///    the request encoding, blob shapes and framing were all accepted
///    by the server, the key is simply not authorized.
///
/// Nothing here halts on a *verdict* — only on a message that is not a
/// legal answer, a `PK_OK` for someone else's key, or an impossible
/// `SUCCESS` without a signature.
pub(super) fn publickey_step(
    stack: &mut Stack,
    wire: &mut AuthWire<'_, '_>,
    session_id: &[u8; 32],
    keys: &AuthKey,
) -> bool {
    // The seed never outlives this function: `SigningKey` keeps its
    // own copy of the scalar.
    let mut seed = match keys {
        AuthKey::Seed(seed) => *seed,
        AuthKey::Ephemeral => {
            let mut seed = [0u8; 32];
            for chunk in seed.chunks_mut(4) {
                chunk.copy_from_slice(&crate::entropy::boot_entropy().to_le_bytes());
            }
            seed
        }
    };
    let signing = SigningKey::from_bytes(&seed);
    // Best-effort scrub (see `AuthKey`'s docs for what is and is not
    // guaranteed); the `SigningKey` already holds its own copy.
    seed.fill(0);

    let public = signing.verifying_key().to_bytes();
    let mut key_blob = [0u8; ssh_wire::ED25519_KEY_BLOB_LEN];
    let blob_len = match ssh_wire::ed25519_key_blob(&public, &mut key_blob) {
        Some(n) => n,
        None => fatal("public key blob does not fit its buffer"),
    };
    print_public_key("ssh: publickey", &key_blob[..blob_len]);

    // 1. The probe: "would this key be acceptable?" — the bytes the
    //    signed request will sign, minus the session-id prefix.
    let mut probe = [0u8; 256];
    let probe_len = match ssh_wire::userauth_publickey_payload(
        ssh_wire::AUTH_USER,
        &key_blob[..blob_len],
        None,
        &mut probe,
    ) {
        Some(n) => n,
        None => fatal("USERAUTH_REQUEST/publickey probe does not fit"),
    };
    wire.send(stack, &probe[..probe_len]);

    let (s, e) = wire.recv_answer(stack);
    let wants_signature = {
        let bytes = wire.bytes();
        let Some(p) = bytes.get(s..e) else {
            fatal("encrypted payload range out of bounds");
        };
        let Some(&msg) = p.first() else {
            fatal("empty encrypted payload");
        };
        match msg {
            ssh_wire::SSH_MSG_USERAUTH_PK_OK => {
                let ok = match ssh_wire::parse_userauth_pk_ok(p) {
                    Ok(ok) => ok,
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_PK_OK: {err:?}");
                        crate::halt();
                    }
                };
                if ok.key_blob != key_blob.get(..blob_len).unwrap_or(&[]) {
                    // The server answered about a key we did not send:
                    // refuse to sign anything for it.
                    fatal("USERAUTH_PK_OK echoes a different public key");
                }
                serial_println!("ssh: server accepts the public key (PK_OK), signing");
                true
            }
            ssh_wire::SSH_MSG_USERAUTH_FAILURE => {
                match ssh_wire::parse_userauth_failure(p) {
                    Ok(f) => {
                        if f.partial_success {
                            fatal("publickey probe returned partial_success");
                        }
                        let mut mbuf = [0u8; SANITIZE_CAP];
                        let methods = sanitize(f.methods, &mut mbuf);
                        serial_println!("ssh: auth methods offered: {methods}");
                    }
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_FAILURE: {err:?}");
                        crate::halt();
                    }
                }
                false
            }
            ssh_wire::SSH_MSG_USERAUTH_SUCCESS => {
                fatal("publickey probe succeeded without a signature (impossible)")
            }
            other => {
                serial_println!("ssh: unexpected message {other} during publickey auth");
                crate::halt();
            }
        }
    };
    wire.consume();

    if !wants_signature {
        // The expected boot outcome: the encoding was accepted, the key
        // is not registered on any account. Not an error — and not a
        // marker (the chain stays at 29; see docs/git-ssh-deps.md
        // §B.4 row S3).
        serial_println!("ssh: publickey refused (key not registered on the account)");
        return false;
    }

    // 2. The signed request: ed25519 over `string session_id || request`
    //    (RFC4252 §7 — the session id is a length-prefixed `string`,
    //    RFC4251 §5) where `request` is the signed form (boolean TRUE)
    //    with its signature field omitted. Signing the probe
    //    (boolean FALSE) is *not* what the RFC specifies and no server
    //    accepts it; `userauth_signed_prefix` builds the exact bytes.
    let mut prefix = [0u8; 256];
    let prefix_len = match ssh_wire::userauth_signed_prefix(
        ssh_wire::AUTH_USER,
        &key_blob[..blob_len],
        &mut prefix,
    ) {
        Some(n) => n,
        None => fatal("signed-request prefix does not fit"),
    };
    let mut signed = [0u8; 256];
    let signed_len =
        match ssh_wire::userauth_signed_data(session_id, &prefix[..prefix_len], &mut signed) {
            Some(n) => n,
            None => fatal("signed-data buffer is too small"),
        };
    let signature = signing.sign(&signed[..signed_len]);
    let mut sig_blob = [0u8; ssh_wire::ED25519_SIG_BLOB_LEN];
    let sig_len = match ssh_wire::ed25519_signature_blob(&signature.to_bytes(), &mut sig_blob) {
        Some(n) => n,
        None => fatal("signature blob does not fit its buffer"),
    };
    let mut request = [0u8; 512];
    let request_len = match ssh_wire::userauth_publickey_payload(
        ssh_wire::AUTH_USER,
        &key_blob[..blob_len],
        Some(&sig_blob[..sig_len]),
        &mut request,
    ) {
        Some(n) => n,
        None => fatal("signed USERAUTH_REQUEST does not fit"),
    };
    wire.send(stack, &request[..request_len]);

    let (s, e) = wire.recv_answer(stack);
    let mut ok = false;
    {
        let bytes = wire.bytes();
        let Some(p) = bytes.get(s..e) else {
            fatal("encrypted payload range out of bounds");
        };
        let Some(&msg) = p.first() else {
            fatal("empty encrypted payload");
        };
        match msg {
            ssh_wire::SSH_MSG_USERAUTH_SUCCESS => {
                if let Err(err) = ssh_wire::parse_userauth_success(p) {
                    serial_println!("ssh: malformed USERAUTH_SUCCESS: {err:?}");
                    crate::halt();
                }
                serial_println!("ssh: authenticated with publickey (ssh-ed25519)");
                ok = true;
            }
            ssh_wire::SSH_MSG_USERAUTH_FAILURE => {
                // A registered-but-unauthorized key, or GitHub's
                // attempt limit: the crypto path is correct either way.
                match ssh_wire::parse_userauth_failure(p) {
                    Ok(f) => {
                        if f.partial_success {
                            fatal("signed publickey request returned partial_success");
                        }
                        let mut mbuf = [0u8; SANITIZE_CAP];
                        let methods = sanitize(f.methods, &mut mbuf);
                        serial_println!("ssh: auth methods offered: {methods}");
                    }
                    Err(err) => {
                        serial_println!("ssh: malformed USERAUTH_FAILURE: {err:?}");
                        crate::halt();
                    }
                }
                serial_println!("ssh: signed publickey request refused");
            }
            other => {
                serial_println!("ssh: unexpected message {other} after the signed request");
                crate::halt();
            }
        }
    }
    wire.consume();
    ok
}

/// S5b (docs/git-ssh-deps.md §B.4 row S5): the harness' `exec` leg.
/// Open a `session` channel, send `exec <command>`, collect the
/// returned channel data (bounded), read `exit-status` and the close,
/// then print the output and the `SSHD_EXEC_OK` marker **only when**
/// the expected token came back with status 0. Any other shape is
/// fail-closed (`FATAL`) — this leg exists to prove bytes crossed the
/// channel, not to be lenient about what crossed it.
pub(super) fn exec_step(stack: &mut Stack, wire: &mut AuthWire<'_, '_>, command: &[u8]) {
    /// Our sender channel id (the only client channel we open).
    const CLIENT_CHANNEL: u32 = 0;
    const WINDOW: u32 = 64 * 1024;
    const MAX_PACKET: u32 = 32 * 1024;
    const OUT_CAP: usize = 1024;

    let mut buf = [0u8; 512];
    let n = match ssh_wire::channel_open_session_payload(
        CLIENT_CHANNEL,
        WINDOW,
        MAX_PACKET,
        &mut buf,
    ) {
        Some(n) => n,
        None => fatal("CHANNEL_OPEN does not fit the buffer"),
    };
    wire.send(stack, &buf[..n]);

    let (s, e) = wire.recv_answer(stack);
    let server_channel = {
        let bytes = wire.bytes();
        let Some(p) = bytes.get(s..e) else {
            fatal("channel payload range out of bounds");
        };
        let Some(&msg) = p.first() else {
            fatal("empty channel payload");
        };
        match msg {
            ssh_wire::SSH_MSG_CHANNEL_OPEN_CONFIRMATION => {
                let conf = match ssh_wire::parse_channel_open_confirmation(p) {
                    Ok(conf) => conf,
                    Err(err) => {
                        serial_println!("ssh: malformed CHANNEL_OPEN_CONFIRMATION: {err:?}");
                        crate::halt();
                    }
                };
                if conf.recipient_channel != CLIENT_CHANNEL {
                    fatal("CHANNEL_OPEN_CONFIRMATION names another channel");
                }
                serial_println!(
                    "ssh: session channel open (server channel {})",
                    conf.sender_channel
                );
                conf.sender_channel
            }
            ssh_wire::SSH_MSG_CHANNEL_OPEN_FAILURE => fatal("server refused the session channel"),
            other => {
                serial_println!("ssh: unexpected message {other} for CHANNEL_OPEN");
                crate::halt();
            }
        }
    };
    wire.consume();

    let n = match ssh_wire::channel_request_exec_payload(server_channel, command, true, &mut buf) {
        Some(n) => n,
        None => fatal("exec CHANNEL_REQUEST does not fit the buffer"),
    };
    wire.send(stack, &buf[..n]);

    let mut out = [0u8; OUT_CAP];
    let mut out_len = 0usize;
    let mut exit_status = None;
    loop {
        let (s, e) = wire.recv_answer(stack);
        let close = {
            let bytes = wire.bytes();
            let Some(p) = bytes.get(s..e) else {
                fatal("channel payload range out of bounds");
            };
            let Some(&msg) = p.first() else {
                fatal("empty channel payload");
            };
            match msg {
                ssh_wire::SSH_MSG_CHANNEL_SUCCESS => {
                    let channel = match ssh_wire::parse_channel_number(
                        p,
                        ssh_wire::SSH_MSG_CHANNEL_SUCCESS,
                    ) {
                        Ok(channel) => channel,
                        Err(err) => {
                            serial_println!("ssh: malformed CHANNEL_SUCCESS: {err:?}");
                            crate::halt();
                        }
                    };
                    if channel != server_channel {
                        fatal("CHANNEL_SUCCESS names another channel");
                    }
                    serial_println!("ssh: exec request accepted");
                    false
                }
                ssh_wire::SSH_MSG_CHANNEL_FAILURE => fatal("server refused the exec request"),
                ssh_wire::SSH_MSG_CHANNEL_DATA => {
                    let (channel, data) = match ssh_wire::parse_channel_data(p) {
                        Ok(pair) => pair,
                        Err(err) => {
                            serial_println!("ssh: malformed CHANNEL_DATA: {err:?}");
                            crate::halt();
                        }
                    };
                    if channel != server_channel {
                        fatal("CHANNEL_DATA names another channel");
                    }
                    let Some(space) = out.get_mut(out_len..out_len + data.len()) else {
                        fatal("exec output exceeds the receive buffer");
                    };
                    space.copy_from_slice(data);
                    out_len += data.len();
                    false
                }
                ssh_wire::SSH_MSG_CHANNEL_EOF => false,
                ssh_wire::SSH_MSG_CHANNEL_WINDOW_ADJUST => false,
                ssh_wire::SSH_MSG_CHANNEL_REQUEST => match ssh_wire::parse_channel_exit_status(p) {
                    Ok((channel, status)) if channel == server_channel => {
                        exit_status = Some(status);
                        false
                    }
                    Ok(_) => fatal("exit-status names another channel"),
                    Err(err) => {
                        serial_println!("ssh: malformed channel request: {err:?}");
                        crate::halt();
                    }
                },
                ssh_wire::SSH_MSG_CHANNEL_CLOSE => true,
                other => {
                    serial_println!("ssh: unexpected message {other} on the session channel");
                    crate::halt();
                }
            }
        };
        wire.consume();
        if close {
            // RFC4254 §5.3: answer the peer's close with ours.
            let n = match ssh_wire::channel_number_payload(
                ssh_wire::SSH_MSG_CHANNEL_CLOSE,
                server_channel,
                &mut buf,
            ) {
                Some(n) => n,
                None => fatal("CHANNEL_CLOSE does not fit the buffer"),
            };
            wire.send(stack, &buf[..n]);
            break;
        }
    }

    let mut sbuf = [0u8; SANITIZE_CAP];
    let text = sanitize(&out[..out_len], &mut sbuf);
    serial_println!("ssh: exec output: {text}");
    match exit_status {
        Some(0) => {}
        Some(status) => {
            serial_println!("ssh: exec exit-status {status}");
            crate::halt();
        }
        None => fatal("exec closed without an exit-status"),
    }
    if !out[..out_len]
        .windows(b"SSHD_EXEC_OK".len())
        .any(|w| w == b"SSHD_EXEC_OK")
    {
        fatal("exec output does not contain SSHD_EXEC_OK");
    }
    // machine-checked by `cargo xtask smoke-ssh`
    serial_println!("SSHD_EXEC_OK");
}
