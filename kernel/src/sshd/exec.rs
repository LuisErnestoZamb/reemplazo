//! The commands an authenticated SSH session may run, through ABI 80.
//!
//! `ls` and `cat` read a file, and `disks` and `logstatus` keep their answer as one
//! (`userland::remote_files`), all inside `/remote`: a session has no more of the
//! volume than that folder. One that takes a path has
//! to ask `userland::access::resolve` for its place first, as the file system calls
//! do: the current process is still the service here.

use alloc::string::ToString;

use mmpolicy::remote::Reply;
use smoltcp::socket::tcp;

use crate::netstack::Stack;
use crate::userland::sched::current_pid;
use crate::userland::{net, remote_files, turn};

/// The self-terminating shell builtins the remote console may run. Must
/// stay in sync with the arms of `shell::execute` (a name here that the
/// shell does not know only prints its own hint).
const SSH_EXECUTABLE: [&str; 10] = [
    "help", "echo", "about", "uptime", "meminfo", "netinfo", "ping", "resolve", "disks", "fan",
];

/// Copy one reply into `out`, marking a cut instead of hiding it.
fn put(out: &mut [u8], text: &[u8]) -> usize {
    let mut reply = Reply::new(out);
    reply.push(text);
    reply.len()
}

/// Answer `text` and keep it as the session's file `name` in `/remote`. A file
/// that cannot be kept is said after the answer.
fn answer_and_keep(name: &[u8], text: &[u8], out: &mut [u8]) -> (usize, u32) {
    let mut reply = Reply::new(out);
    reply.push(text);
    if let Err(why) = remote_files::save(name, text) {
        reply.push(b"not kept in /remote: ");
        reply.push(why);
        reply.push(b"\n");
    }
    (reply.len(), 0)
}

/// The file in `/remote` that keeps what a state command printed last.
fn kept_file(cmd: &str) -> Option<&'static [u8]> {
    match cmd {
        "disks" => Some(b"/DISKS.TXT"),
        _ => None,
    }
}

/// The diagnostics that take the whole screen or read the keyboard themselves,
/// for people bringing up a machine. Nothing else runs meanwhile.
pub(super) fn needs_the_devices(command: &[u8]) -> bool {
    matches!(command.trim_ascii(), b"showcase" | b"kbdtest")
}

/// Run one command of the **authenticated** session on the connection `conn`: the
/// output goes to `out`, and the result is `(output length, exit status)`.
///
/// The caller is ABI 80 (`ring3.rs`), as a [`turn::Operation`]: whatever waits
/// here lets the other programs run, except what [`needs_the_devices`].
pub(super) fn run_command(
    stack: &mut Stack,
    command: &[u8],
    conn: i64,
    out: &mut [u8],
) -> (usize, u32) {
    const UNKNOWN: &[u8] =
        b"sshd: unknown command (echo|ls|cat|sh|logstatus|showcase|screenshot|reboot)\n";
    let rest = command.trim_ascii();
    if let Some(args) = rest.strip_prefix(b"echo")
        && (args.is_empty() || args[0] == b' ')
    {
        let msg = args.trim_ascii_start();
        let len = msg.len().min(out.len().saturating_sub(1));
        out[..len].copy_from_slice(&msg[..len]);
        out[len] = b'\n';
        return (len + 1, 0);
    }
    if let Some(done) = remote_files::run(rest, out) {
        return done;
    }
    if rest == b"logstatus" {
        // Bring-up diagnostic over the one channel this machine has.
        // Reports whether a provisioned log disk was found and attempts
        // a real write so a high-LBA AHCI failure is visible remotely.
        let before = crate::logdisk::count();
        // The desktop keeps its files on that disk: only look there.
        if crate::logdisk::enabled() && !crate::services::beside_desktop() {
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
        return answer_and_keep(b"/LOGSTATUS.TXT", text.as_bytes(), out);
    }
    if needs_the_devices(rest) && crate::services::beside_desktop() {
        // What somebody types there, a sign-in code too, is not for a command.
        let msg = b"not available beside the desktop: the screen and the keyboard are its own\n";
        return (put(out, msg), 2);
    }
    if rest == b"showcase" {
        // Remote visual demo: run the full-screen app on the MacBook's
        // VGA with a pause so a human at the monitor can see it. Launched
        // over SSH from the dev machine — no reboot, no GRUB, no disk changes.
        serial_println!("ssh: showcase — TUI on VGA");
        crate::fb::enable_mirror();
        crate::apps::tui::boot_proof();
        crate::power::wait_ms(12_000);
        // Leave a visible banner written DIRECTLY to the text buffer:
        // the boot_proof call above clears the real VGA at exit, and
        // vga::mirror only stages into the console buffer, so a mirrored
        // banner would be invisible here. put_cell writes hardware cells.
        crate::vga::clear_screen();
        static BANNER: &[u8] = b"=== reemplazo: TUI on VGA ===";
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
        let msg = b"showcase ok: tui drawn on VGA\n";
        return (put(out, msg), 0);
    }
    if rest == b"sh" || rest == b"sh " {
        let msg = b"sh: usage: sh <command>  (try: sh help, sh meminfo, sh disks)\n";
        return (put(out, msg), 2);
    }
    // The remote console: run one *self-terminating* shell builtin and
    // return exactly what the VGA would have shown (console.rs captures
    // every mirrored print). Interactive apps (apps, tui) read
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
            return (put(out, msg.as_bytes()), 2);
        }
        crate::console::begin();
        let status = crate::shell::execute(stack, crate::install::captured(), line);
        let captured = crate::console::end();
        if let Some(file) = kept_file(cmd) {
            return answer_and_keep(file, captured, out);
        }
        // A capture cut at the console's 8 KiB cap is always longer than
        // `out`, so `put` marks both kinds of truncation.
        return (put(out, captured), status);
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
        return (put(out, text.as_bytes()), 0);
    }
    if rest == b"kbdtest" {
        // Hardware bring-up diagnostic: poll the USB keyboard while the
        // operator presses keys, and report what the interrupt pipe did.
        let (avail, dead, nak, complete, err, byte, st) = crate::usb::poll_debug(60);
        let (mp, mp0, ls, addr) = crate::usb::poll_params();
        let text = alloc::format!(
            "usb: avail={avail} dead={dead} nak={nak} complete={complete} err={err:?} first_byte={byte:?} first_status={st:#010x} maxpkt={mp} maxpkt0={mp0} low_speed={ls} addr={addr}\n"
        );
        return (put(out, text.as_bytes()), 0);
    }
    if rest == b"screenshot" && crate::vga::is_owned() {
        let msg = b"screenshot: not while the sign-in is on the screen\n";
        return (put(out, msg), 2);
    }
    if rest == b"screenshot" {
        // Packet 46 §7 decision 2 / §4 rule 2: this exec only **arms** the
        // one-shot port for the authenticated peer; the 3 MB PPM streams
        // afterwards on :2226, peer-bound and single-transfer, so the image
        // never goes through the exec output. `run_command` is reachable only after `USERAUTH_SUCCESS`.
        let connection = net::accepted(conn, current_pid())
            .map(|socket| stack.sockets.get::<tcp::Socket>(socket));
        let peer = connection.and_then(|socket| socket.remote_endpoint());
        // The operator dials OUR address (the local side of this authenticated
        // connection), never the peer's: the old hint echoed the client's IP
        // back and `nc <client> 2226` could only ever fail.
        let local = connection.and_then(|socket| socket.local_endpoint());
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
        return (put(out, text.as_bytes()), 0);
    }
    if rest == b"reboot" {
        // Remote recovery: the operator can always return the machine
        // to the loader's next entry (the one-shot GRUB cycle).
        serial_println!("sshd: reboot requested over ssh");
        crate::userland::storage::settle();
        turn::alone(|| {
            // The service closed the connection that asked for this. Nobody would
            // tell the clients of the others.
            net::hang_up(stack, current_pid());
            crate::userland::driver_work::trial::clean_end();
            crate::power::reboot()
        });
    }
    (put(out, UNKNOWN), 127)
}
