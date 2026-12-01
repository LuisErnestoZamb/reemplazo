//! Encrypted public-key authentication and bounded pre-auth diagnostics.

use super::*;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};

pub(super) enum AuthOutcome {
    /// A signed publickey request verified: the client is in.
    Accepted,
    /// `none`, or an unauthorized key, or a bad signature.
    Rejected,
    /// A `publickey` probe for an authorized key: `PK_OK` was sent.
    ProbeAccepted,
}

/// Handle one `SSH_MSG_USERAUTH_REQUEST` payload. Sends the answer;
/// never halts. `Ok(Rejected)` means "answered FAILURE", `Err` means
/// the payload itself was illegal (drop the connection).
pub(super) fn auth_request(
    stack: &mut Stack,
    wire: &mut Conn<'_, '_>,
    payload: &[u8],
    session_id: &[u8; 32],
    cfg: &ServerConfig,
) -> Result<AuthOutcome, &'static str> {
    let req = match ssh_wire::parse_userauth_request(payload) {
        Ok(req) => req,
        Err(e) => {
            serial_println!("sshd: malformed USERAUTH_REQUEST: {e:?}");
            return Err("malformed USERAUTH_REQUEST");
        }
    };
    if req.service != ssh_wire::AUTH_SERVICE {
        return Err("USERAUTH_REQUEST named a different service");
    }
    // Account binding (audit F4): the key check below must not grant
    // any name the peer cares to claim — only the deployed users.
    if !SERVER_USERS.contains(&req.user) {
        let mut sbuf = [0u8; SANITIZE_CAP];
        let user = ssh::sanitize(req.user, &mut sbuf);
        serial_println!("sshd: user {user} is not one of the server accounts");
        send_failure(stack, wire)?;
        return Ok(AuthOutcome::Rejected);
    }

    if req.method == b"none" {
        serial_println!("sshd: auth method none refused (publickey only)");
        send_failure(stack, wire)?;
        return Ok(AuthOutcome::Rejected);
    }

    // publickey (the parser already restricted method + algorithm).
    let Ok(key) = ssh_wire::parse_ed25519_key_blob(req.key_blob) else {
        return Err("publickey request carried a malformed key blob");
    };
    if !ssh_wire::ct_eq(&key, &cfg.client_key) {
        let mut sbuf = [0u8; SANITIZE_CAP];
        let user = ssh::sanitize(req.user, &mut sbuf);
        serial_println!("sshd: user {user}: key is not in authorized_keys");
        send_failure(stack, wire)?;
        return Ok(AuthOutcome::Rejected);
    }

    if !req.has_signature {
        let mut buf = [0u8; 128];
        let Some(n) = ssh_wire::userauth_pk_ok_payload(req.key_blob, &mut buf) else {
            return Err("PK_OK does not fit its buffer");
        };
        wire.send(stack, &buf[..n])?;
        serial_println!("sshd: authorized key probe accepted (PK_OK)");
        return Ok(AuthOutcome::ProbeAccepted);
    }

    // The client signs `string session_id || request-without-signature`
    // (RFC4252 §7 — the session id is an RFC4251 `string`, so it is
    // length-prefixed). Buffers are bounded by the parser's own caps.
    let mut signed = [0u8; 4 + 32 + PAYLOAD_CAP];
    let Some(n) = ssh_wire::userauth_signed_data(session_id, req.signed_prefix, &mut signed) else {
        return Err("signed-data buffer is too small");
    };
    let Ok(sig) = ssh_wire::parse_ed25519_signature_blob(req.signature) else {
        return Err("publickey request carried a malformed signature blob");
    };
    let Ok(vk) = VerifyingKey::from_bytes(&key) else {
        return Err("authorized key is not a valid ed25519 key");
    };
    if vk
        .verify(&signed[..n], &Signature::from_bytes(&sig))
        .is_err()
    {
        serial_println!("sshd: publickey signature does not verify");
        send_failure(stack, wire)?;
        return Ok(AuthOutcome::Rejected);
    }

    let mut buf = [0u8; 8];
    let Some(n) = ssh_wire::userauth_success_payload(&mut buf) else {
        return Err("USERAUTH_SUCCESS does not fit");
    };
    wire.send(stack, &buf[..n])?;
    let mut sbuf = [0u8; SANITIZE_CAP];
    let user = ssh::sanitize(req.user, &mut sbuf);
    serial_println!("sshd: user {user}: authenticated with publickey (ssh-ed25519)");
    Ok(AuthOutcome::Accepted)
}

/// `USERAUTH_FAILURE` listing the one method we support.
fn send_failure(stack: &mut Stack, wire: &mut Conn<'_, '_>) -> Wire {
    let mut buf = [0u8; 64];
    let Some(n) = ssh_wire::userauth_failure_payload(b"publickey", false, &mut buf) else {
        return Err("USERAUTH_FAILURE does not fit");
    };
    wire.send(stack, &buf[..n])
}
