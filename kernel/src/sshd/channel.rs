//! The single session channel and its bounded internal exec commands.

use alloc::string::ToString;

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
    let (out, out_len, status) = run_command(stack, &command[..command_len]);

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

/// The self-terminating shell builtins the remote console may run. Must
/// stay in sync with the arms of `shell::execute` (a name here that the
/// shell does not know only prints its own hint).
const SSH_EXECUTABLE: [&str; 10] = [
    "help", "echo", "about", "uptime", "meminfo", "netinfo", "ping", "resolve", "disks", "fan",
];

/// The S5b internal command handler: `echo <args>` only. A real shell
/// (pipes, builtins, git-upload-pack) is the later shell/session
/// milestone; this exists so bytes demonstrably cross the channel.
pub(super) fn run_command(
    stack: &mut Stack,
    command: &[u8],
) -> ([u8; ssh_wire::EXEC_COMMAND_MAX], usize, u32) {
    const UNKNOWN: &[u8] =
        b"sshd: unknown command (echo|sh|logstatus|showcase|screenshot|reboot)\n";
    let mut out = [0u8; ssh_wire::EXEC_COMMAND_MAX];
    let rest = command.trim_ascii();
    if let Some(args) = rest.strip_prefix(b"echo")
        && (args.is_empty() || args[0] == b' ')
    {
        let msg = args.trim_ascii_start();
        let len = msg.len().min(out.len().saturating_sub(1));
        out[..len].copy_from_slice(&msg[..len]);
        out[len] = b'\n';
        return (out, len + 1, 0);
    }
    if rest == b"logstatus" {
        // Bring-up diagnostic over the one channel this machine has.
        // Reports whether a provisioned log disk was found and attempts
        // a real write so a high-LBA AHCI failure is visible remotely.
        let before = crate::logdisk::count();
        if crate::logdisk::enabled() {
            crate::logdisk::log(0xE3, b"SSH log probe");
        }
        let (probes, fail, ahci, ide) = crate::logdisk::diagnostics();
        let (pcistate, bar0, bar1, psec, pstatus) = crate::ata_pci::diagnostics();
        let text = alloc::format!(
            "log: enabled={} records={}->{} probes={} fail=0x{:02X} ahci={} ide={} pciide={} bar0={:#x} bar1={:#x} sectors={} status={:#x}\n",
            crate::logdisk::enabled(),
            before,
            crate::logdisk::count(),
            probes,
            fail,
            ahci,
            ide,
            pcistate,
            bar0,
            bar1,
            psec,
            pstatus
        );
        let len = text.len().min(out.len());
        out[..len].copy_from_slice(text.as_bytes());
        return (out, len, 0);
    }
    if rest == b"showcase" {
        // Remote visual demo: run the two full-screen apps on the
        // MacBook's VGA with a pause between each so a human at the
        // monitor can see them. Launched over SSH from the dev machine
        // — no reboot, no GRUB, no disk changes.
        serial_println!("ssh: showcase — TUI, editor on VGA");
        crate::fb::enable_mirror();
        crate::apps::tui::boot_proof();
        crate::power::wait_ms(12_000);
        serial_println!("ssh: showcase — editor");
        crate::apps::editor::boot_proof();
        crate::power::wait_ms(12_000);
        // Leave a visible banner written DIRECTLY to the text buffer:
        // the boot_proof calls above clear the real VGA at exit, and
        // vga::mirror only stages into the console buffer, so a mirrored
        // banner would be invisible here. put_cell writes hardware cells.
        crate::vga::clear_screen();
        static BANNER: &[u8] = b"=== reemplazo: TUI + editor on VGA ===";
        let (cols, _rows) = crate::vga::dims().unwrap_or((80, 25));
        let start = cols.saturating_sub(BANNER.len()) / 2;
        for (i, &ch) in BANNER.iter().enumerate() {
            let x = start.saturating_add(i);
            if x < cols {
                crate::vga::put_cell(x, 10, ch, 0x1F); // white on blue
            }
        }
        let hint = b"--- SSH showcase complete ---";
        let hx = cols.saturating_sub(hint.len()) / 2;
        for (i, &ch) in hint.iter().enumerate() {
            let x = hx.saturating_add(i);
            if x < cols {
                crate::vga::put_cell(x, 12, ch, 0x0F);
            }
        }
        let msg = b"showcase ok: tui + editor drawn on VGA\n";
        let len = msg.len().min(out.len());
        out[..len].copy_from_slice(&msg[..len]);
        return (out, len, 0);
    }
    if rest == b"sh" || rest == b"sh " {
        let msg = b"sh: usage: sh <command>  (try: sh help, sh meminfo, sh disks)\n";
        let len = msg.len().min(out.len());
        out[..len].copy_from_slice(&msg[..len]);
        return (out, len, 2);
    }
    // The remote console: run one *self-terminating* shell builtin and
    // return exactly what the VGA would have shown (console.rs captures
    // every mirrored print). Interactive apps (apps, tui, edit, ai) read
    // the physical keyboard and would wedge the single exec channel —
    // refused, not attempted. Besides `sh <builtin>`, a bare builtin name
    // reaches the same path (Issue #16): the hardware cycle's `fan`
    // commands were unreachable in bring-up mode because this dispatcher
    // only accepted them one level down under `sh `.
    let sh_line = rest.strip_prefix(b"sh ");
    let bare_line = core::str::from_utf8(rest).unwrap_or("");
    let bare_cmd = bare_line.split_whitespace().next().unwrap_or("");
    let line = match sh_line {
        Some(inner) => Some(core::str::from_utf8(inner.trim_ascii()).unwrap_or("")),
        None if SSH_EXECUTABLE.contains(&bare_cmd) => Some(bare_line),
        None => None,
    };
    if let Some(line) = line {
        let cmd = line.split_whitespace().next().unwrap_or("");
        if !SSH_EXECUTABLE.contains(&cmd) {
            let msg = alloc::format!(
                "sh: {cmd}: not runnable over ssh (keyboard-bound); try {}\n",
                SSH_EXECUTABLE.join(" ")
            );
            let len = msg.len().min(out.len());
            out[..len].copy_from_slice(&msg.as_bytes()[..len]);
            return (out, len, 2);
        }
        crate::console::begin();
        crate::shell::execute(stack, crate::install::captured(), line);
        let captured = crate::console::end();
        // Two distinct truncation conditions: the console's 8 KiB cap
        // (console::truncated) AND the exec output buffer being smaller
        // than the captured text. Reserve space for the marker in both.
        let truncated = captured.len() > out.len() || crate::console::truncated();
        let len = if truncated {
            captured.len().min(out.len().saturating_sub(12))
        } else {
            captured.len().min(out.len())
        };
        out[..len].copy_from_slice(&captured[..len]);
        if truncated {
            out[len..len + 12].copy_from_slice(b"[truncated]\n");
            return (out, len + 12, 0);
        }
        return (out, len, 0);
    }
    if rest == b"usbdebug" {
        // Why the USB keyboard did not enumerate (controllers tried,
        // availability, the exact bring-up failure). Packet 47 §3 adds the
        // trackpad claim counters and the live cursor: the operator's remote
        // session can tell "not claimed" from "claimed but no motion" from
        // "motion landed in the compositor", and compare the cursor against
        // the screenshot mechanically.
        let (count, avail, err) = crate::usb::debug_info();
        let (sc, outcome) = crate::usb::port_debug();
        let (vid, pid, iface, ep, bint) = crate::usb::keyboard_identity();
        let (tp_claimed, tp_init, tp_reports, tp_events, tp_last_len) =
            crate::usb::trackpad_debug();
        let cursor = match crate::gfx::with_compositor(|compositor| compositor.cursor()) {
            Some((x, y)) => alloc::format!("{x},{y}"),
            None => alloc::string::String::from("none"),
        };
        let text = alloc::format!(
            "usb: controllers={count} available={avail} last_error={err:?} kbd={vid:04x}:{pid:04x} iface={iface} ep={ep:#04x} bInterval={bint} ports={sc:04x?} outcome={outcome:?} tp_claimed={tp_claimed} tp_init={tp_init} tp_reports={tp_reports} tp_events={tp_events} tp_last_len={tp_last_len} cursor={cursor}\n"
        );
        let len = text.len().min(out.len());
        out[..len].copy_from_slice(text.as_bytes());
        return (out, len, 0);
    }
    if rest == b"kbdtest" {
        // Hardware bring-up diagnostic: poll the USB keyboard while the
        // operator presses keys, and report what the interrupt pipe did.
        let (avail, dead, nak, complete, err, byte, st) = crate::usb::poll_debug(60);
        let (mp, mp0, ls, addr) = crate::usb::poll_params();
        let text = alloc::format!(
            "usb: avail={avail} dead={dead} nak={nak} complete={complete} err={err:?} first_byte={byte:?} first_status={st:#010x} maxpkt={mp} maxpkt0={mp0} low_speed={ls} addr={addr}\n"
        );
        let len = text.len().min(out.len());
        out[..len].copy_from_slice(text.as_bytes());
        return (out, len, 0);
    }
    if rest == b"screenshot" {
        // Packet 46 §7 decision 2 / §4 rule 2: this exec only **arms** the
        // one-shot port for the authenticated peer; the 3 MB PPM streams
        // afterwards on :2226, peer-bound and single-transfer. The 256-byte
        // exec output cap is respected because the exec never carries the
        // image. `run_command` is reachable only after `USERAUTH_SUCCESS`.
        let peer = stack
            .sockets
            .get::<tcp::Socket>(stack.listen_handle)
            .remote_endpoint();
        // The operator dials OUR address (the local side of this authenticated
        // connection), never the peer's: the old hint echoed the client's IP
        // back and `nc <client> 2226` could only ever fail.
        let local = stack
            .sockets
            .get::<tcp::Socket>(stack.listen_handle)
            .local_endpoint();
        let text = match peer {
            Some(endpoint) => {
                if crate::screenshot::arm(stack, endpoint.addr) {
                    serial_println!(
                        "sshd: screenshot armed on :{} for {endpoint}",
                        crate::screenshot::PORT
                    );
                    let fetch = match local {
                        Some(local) => alloc::format!(
                            "fetch: nc {} {} > screen.ppm",
                            local.addr,
                            crate::screenshot::PORT
                        ),
                        None => alloc::format!(
                            "fetch: nc <this-host-ip> {} > screen.ppm",
                            crate::screenshot::PORT
                        ),
                    };
                    alloc::format!(
                        "screenshot: armed on :{} for {}; {fetch}\n",
                        crate::screenshot::PORT,
                        endpoint.addr
                    )
                } else {
                    "screenshot: cannot arm the one-shot port\n".to_string()
                }
            }
            None => "screenshot: no authenticated peer endpoint\n".to_string(),
        };
        let len = text.len().min(out.len());
        out[..len].copy_from_slice(&text.as_bytes()[..len]);
        return (out, len, 0);
    }
    if rest == b"reboot" {
        // Remote recovery: the operator can always return the machine
        // to the loader's next entry (the one-shot GRUB cycle).
        serial_println!("sshd: reboot requested over ssh");
        crate::power::reboot();
    }
    let n = UNKNOWN.len().min(out.len());
    out[..n].copy_from_slice(&UNKNOWN[..n]);
    (out, n, 127)
}
