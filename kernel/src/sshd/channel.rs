//! The single session channel; its commands live in `exec.rs`.

use super::exec::run_command;
use super::*;

/// S5b: wait for `CHANNEL_OPEN(session)`, then one `exec` request, run
/// the internal handler and send its output with EOF/exit-status/close.
pub(super) fn channel_phase(stack: &mut Stack, wire: &mut Conn<'_, '_>) -> Wire {
    let mut payload = [0u8; PAYLOAD_CAP];
    let mut buf = [0u8; 512];
    // RFC4253 §6.1 noise budget (audit F7), shared by both loops
    // below: IGNORE/DEBUG/UNIMPLEMENTED are consumed, bounded.
    let mut noise = 0u32;

    // 1. Channel open.
    let plen = wire.recv_into(stack, &mut payload)?;
    let (client_channel, client_max_packet) = {
        let p = &payload[..plen];
        if p.first() != Some(&ssh_wire::SSH_MSG_CHANNEL_OPEN) {
            return Err("expected CHANNEL_OPEN after authentication");
        }
        let open = match ssh_wire::parse_channel_open(p) {
            Ok(open) => open,
            Err(e) => {
                serial_println!("sshd: malformed CHANNEL_OPEN: {e:?}");
                return Err("malformed CHANNEL_OPEN");
            }
        };
        if open.channel_type != b"session" {
            return Err("CHANNEL_OPEN type is not session");
        }
        // Audit F6: keep the peer's advertised per-packet limit; the
        // parser already rejected a zero window / sub-64 max_packet,
        // so every channel send can now be split to fit it.
        (open.sender_channel, open.max_packet)
    };

    let Some(n) = ssh_wire::channel_open_confirmation_payload(
        client_channel,
        SERVER_CHANNEL,
        CHANNEL_WINDOW,
        MAX_PACKET,
        &mut buf,
    ) else {
        return Err("CHANNEL_OPEN_CONFIRMATION does not fit");
    };
    wire.send(stack, &buf[..n])?;
    serial_println!("sshd: session channel open (client channel {client_channel})");

    // 2. The exec request (window adjust/EOF before it are tolerated).
    enum Found {
        /// A non-exec request: reply with FAILURE only if asked.
        Other(bool),
        /// The `exec` request.
        Exec(bool),
    }
    let mut command = [0u8; ssh_wire::EXEC_COMMAND_MAX];
    let mut command_len = 0usize;
    let want_reply;
    // Audit F1: non-progress messages are tolerated, not unbounded —
    // a flood of them used to restart the step deadline forever.
    let mut tolerated = 0u32;
    loop {
        let plen = wire.recv_into(stack, &mut payload)?;
        let mut found: Option<Found> = None;
        {
            let p = &payload[..plen];
            let Some(&msg) = p.first() else {
                return Err("empty channel payload");
            };
            match msg {
                ssh_wire::SSH_MSG_CHANNEL_REQUEST => {
                    let req = match ssh_wire::parse_channel_request(p) {
                        Ok(req) => req,
                        Err(e) => {
                            serial_println!("sshd: malformed CHANNEL_REQUEST: {e:?}");
                            return Err("malformed CHANNEL_REQUEST");
                        }
                    };
                    if req.recipient_channel != SERVER_CHANNEL {
                        return Err("channel request names another channel");
                    }
                    if req.request_type != b"exec" {
                        found = Some(Found::Other(req.want_reply));
                    } else {
                        let Some(dst) = command.get_mut(..req.exec_command.len()) else {
                            return Err("exec command exceeds the handler buffer");
                        };
                        dst.copy_from_slice(req.exec_command);
                        command_len = req.exec_command.len();
                        found = Some(Found::Exec(req.want_reply));
                    }
                }
                ssh_wire::SSH_MSG_CHANNEL_WINDOW_ADJUST | ssh_wire::SSH_MSG_CHANNEL_EOF => {
                    tolerated += 1;
                    if tolerated > CHANNEL_TOLERANCE_MAX {
                        return Err("too many non-progress channel messages before exec");
                    }
                }
                // RFC4253 §6.1 noise, bounded as in the pre-auth loop
                // (audit F7).
                ssh_wire::SSH_MSG_IGNORE
                | ssh_wire::SSH_MSG_DEBUG
                | ssh_wire::SSH_MSG_UNIMPLEMENTED => {
                    noise += 1;
                    if noise > NOISE_MAX {
                        return Err("too many IGNORE/DEBUG messages");
                    }
                }
                other => {
                    serial_println!("sshd: unexpected message {other} before exec");
                    return Err("unexpected message before exec");
                }
            }
        }
        match found {
            None => {}
            Some(Found::Other(reply)) => {
                if reply {
                    let Some(n) = ssh_wire::channel_number_payload(
                        ssh_wire::SSH_MSG_CHANNEL_FAILURE,
                        SERVER_CHANNEL,
                        &mut buf,
                    ) else {
                        return Err("CHANNEL_FAILURE does not fit");
                    };
                    wire.send(stack, &buf[..n])?;
                }
            }
            Some(Found::Exec(reply)) => {
                want_reply = reply;
                break;
            }
        }
    }

    // 3. Accept the request, then run the tiny internal handler.
    if want_reply {
        let Some(n) = ssh_wire::channel_number_payload(
            ssh_wire::SSH_MSG_CHANNEL_SUCCESS,
            SERVER_CHANNEL,
            &mut buf,
        ) else {
            return Err("CHANNEL_SUCCESS does not fit");
        };
        wire.send(stack, &buf[..n])?;
    }
    let mut sbuf = [0u8; SANITIZE_CAP];
    let text = ssh::sanitize(&command[..command_len], &mut sbuf);
    serial_println!("sshd: exec request: {text}");
    let mut out = [0u8; ssh_wire::EXEC_COMMAND_MAX];
    let (out_len, status) = run_command(stack, &command[..command_len], &mut out);

    // 4. Data, EOF, exit-status, close.
    // F6: split the exec output into packets that fit the peer's
    // max_packet (it validated >= 64 in the parser), never violating
    // the credit it advertised.
    let mut sent = 0usize;
    while sent < out_len {
        let limit = client_max_packet as usize;
        let chunk = (out_len - sent).min(limit);
        let Some(n) =
            ssh_wire::channel_data_payload(SERVER_CHANNEL, &out[sent..sent + chunk], &mut buf)
        else {
            return Err("exec output does not fit the channel data packet");
        };
        wire.send(stack, &buf[..n])?;
        sent += chunk;
    }
    let Some(n) =
        ssh_wire::channel_number_payload(ssh_wire::SSH_MSG_CHANNEL_EOF, SERVER_CHANNEL, &mut buf)
    else {
        return Err("CHANNEL_EOF does not fit");
    };
    wire.send(stack, &buf[..n])?;
    let Some(n) = ssh_wire::channel_exit_status_payload(SERVER_CHANNEL, status, &mut buf) else {
        return Err("exit-status does not fit");
    };
    wire.send(stack, &buf[..n])?;
    let Some(n) =
        ssh_wire::channel_number_payload(ssh_wire::SSH_MSG_CHANNEL_CLOSE, SERVER_CHANNEL, &mut buf)
    else {
        return Err("CHANNEL_CLOSE does not fit");
    };
    wire.send(stack, &buf[..n])?;
    serial_println!("sshd: exec status {status}, channel closing");

    // 5. Wait (bounded) for the client's close; either way we are done.
    //    Audit F1: EOF/WINDOW_ADJUST no longer keep this alive
    //    unbounded — both a message counter and the session deadline
    //    (funneled through `wire.recv_into`) end the wait.
    let mut tolerated = 0u32;
    loop {
        let plen = wire.recv_into(stack, &mut payload)?;
        let done = {
            let p = &payload[..plen];
            match p.first() {
                Some(&ssh_wire::SSH_MSG_CHANNEL_CLOSE) => true,
                Some(&ssh_wire::SSH_MSG_CHANNEL_EOF)
                | Some(&ssh_wire::SSH_MSG_CHANNEL_WINDOW_ADJUST) => {
                    tolerated += 1;
                    if tolerated > CHANNEL_TOLERANCE_MAX {
                        return Err("too many non-progress messages while closing");
                    }
                    false
                }
                // RFC4253 §6.1 noise (audit F7): consumed, bounded.
                Some(&ssh_wire::SSH_MSG_IGNORE)
                | Some(&ssh_wire::SSH_MSG_DEBUG)
                | Some(&ssh_wire::SSH_MSG_UNIMPLEMENTED) => {
                    noise += 1;
                    if noise > NOISE_MAX {
                        return Err("too many IGNORE/DEBUG messages");
                    }
                    false
                }
                _ => return Err("expected CHANNEL_CLOSE"),
            }
        };
        if done {
            return Ok(());
        }
    }
}
