//! Shared harness machinery for every QEMU lane: the per-checkout identity
//! ([`checkout_hash`], [`vm_container`], [`monitor_port`]), the phase budgets,
//! the serial-marker driver ([`boot_assert`] / [`drive_vm`] /
//! [`wait_for_markers`]) with its halt classification, and the HMP monitor
//! channel (`sendkey` plus its reply verdict).
//!
//! Every item is `pub(crate)`: the lane modules and the pre-existing
//! `build`/`qemu`/`git`/`desktop` submodules all drive QEMU through here.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::qemu::{Invocation, qemu_invocation, rm_container, stop_vm};

/// Boot-phase budget for `smoke`: every serial marker up to `SHELL_OK`
/// must appear within this. The keyboard phase afterwards has its own
/// [`KEYBOARD_PHASE_TIMEOUT`] because it starts only once the shell is up.
pub(crate) const SMOKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Budget for `smoke_user`, which includes real GitHub/SSH/AI phases.
/// 60 s gives headroom over the base 30 s smoke; pinned below by
/// `smoke_user_budget_exceeds_smoke_budget`.
pub(crate) const SMOKE_USER_TIMEOUT: Duration = Duration::from_secs(60);

/// Budget for connecting to QEMU's monitor, typing `echo KEYBOARD_OK`
/// with `sendkey`, and waiting for the shell's output. QEMU paces its
/// input queue at ~10 ms per press/delay/release (≈1 s for the
/// 17-key sequence), so this is generous headroom for a phase that
/// should take about a second.
pub(crate) const KEYBOARD_PHASE_TIMEOUT: Duration = Duration::from_secs(15);

/// Budget for `smoke-install`'s boot phase: everything the plain smoke does
/// **plus** the two-disk work (a full depth-1 git checkout of ~114 files onto
/// FAT16, the I1 install, and the I2 network install writing a ~2 MiB kernel
/// through single-sector PIO — the multi-sector DRQ handshake is deliberately
/// never assumed). 30 s proved too tight the day the kernel crossed 2 MiB;
/// 60 s keeps the failure mode honest (the guest is still *working*, not hung
/// — every poll/socket wait has its own bound).
///
/// The installer chain's cost grows with the repository's file count.
/// Measured guest phases on the current tree were ≈ 55 s for boot, network and
/// a git fetch (a 1,644,690-byte pack over TLS), ≈ 34 s for checkout (333
/// files / 94 dirs), ≈ 11 s for the store (426 loose objects, the index, and
/// 95 rebuilt trees), ≈ 3 s for fresh-mount verification, and ≈ 4 s to encode
/// the push pack before the refusal at 108.1 s. The push POST, network
/// installer, host `git index-pack --strict`, and second QEMU boot still
/// follow. 300 s leaves headroom; each poll/socket wait retains its own
/// deadline, so a genuinely hung guest still fails loudly.
pub(crate) const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);

/// Hash of the checkout path — the stable per-checkout discriminator.
/// `DefaultHasher::new()` uses fixed keys, so the same directory always
/// maps to the same value; parallel git worktrees (one per milestone)
/// therefore never collide.
pub(crate) fn checkout_hash(root: &Path) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    hasher.finish()
}

/// Container name unique to this checkout: `rm_container` works by
/// name, so parallel git worktrees must not force-remove each other's
/// VMs.
pub(crate) fn vm_container(root: &Path, kind: &str) -> String {
    format!("reemplazo-{kind}-{:016x}", checkout_hash(root))
}

/// Host TCP port for QEMU's HMP monitor, unique per checkout (same
/// hash as [`vm_container`]) and inside the dynamic/private range so
/// it does not tread on well-known services. The same value is
/// published by Docker (`-p 127.0.0.1:PORT:PORT`) and used by
/// [`type_echo_command`] to connect.
pub(crate) fn monitor_port(root: &Path) -> u16 {
    monitor_port_n(root, 0)
}

/// The same port with an offset — the two-VM harness gives each QEMU
/// its own monitor (only the client VM's is published to the host).
pub(crate) fn monitor_port_n(root: &Path, n: u64) -> u16 {
    49152 + ((checkout_hash(root).wrapping_add(n)) % 16384) as u16
}
/// An action fired immediately after its marker index is observed, before the
/// next marker is awaited. Key names are QEMU HMP `QKeyCode` values.
#[derive(Clone, Copy, Debug)]
pub(crate) enum MarkerAction {
    SendKey(&'static str),
}
/// Drain a child's stdout+stderr into a line channel (the same reader
/// `boot_assert` uses).
pub(crate) fn spawn_line_reader(child: &mut Child) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel::<String>();
    let mut pipes: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        pipes.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        pipes.push(Box::new(err));
    }
    for pipe in pipes {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx);
    rx
}
/// Boot the ISO headless (optionally with `disks` attached as IDE
/// drives, in order: first = master, second = slave) and require
/// `markers` in order, draining serial output for diagnosis. Shared by
/// `smoke` (no disks) and `smoke_install` (two); `label` prefixes
/// every message (`smoke| …`, `smoke-install: PASS …`).
///
/// `keyboard`: after the boot phase (all markers but the last), type
/// `echo <last marker>` through QEMU's HMP monitor and require that
/// exact line — the keyboard milestone's end-to-end proof. The
/// keyboard phase has its own [`KEYBOARD_PHASE_TIMEOUT`] budget.
#[allow(clippy::too_many_arguments)]
pub(crate) fn boot_assert(
    root: &Path,
    label: &str,
    markers: &[&str],
    forbidden: &[&str],
    actions: &[(usize, MarkerAction)],
    timeout: Duration,
    disks: &[&Path],
    ahci_disks: &[&Path],
    keyboard: bool,
) -> bool {
    let boot_target = if keyboard {
        markers.len() - 1
    } else {
        markers.len()
    };
    if let Some((index, _)) = actions.iter().find(|(index, _)| *index >= boot_target) {
        eprintln!(
            "{label}: marker action index {index} is outside the boot-phase marker range 0..{boot_target}"
        );
        return false;
    }
    let iso_path = root.join("target/iso-root/os.iso");
    let Some(invocation) = qemu_invocation(
        root,
        &iso_path,
        &vm_container(root, label),
        disks,
        ahci_disks,
    ) else {
        return false;
    };
    drive_vm_with_forbidden(
        root, label, markers, forbidden, actions, timeout, keyboard, invocation,
    )
}
/// Spawn `invocation`, drain its serial output, and require `markers` in
/// order (plus the optional keyboard phase). This compatibility wrapper keeps
/// `smoke-git` and the disk-boot lane on the original no-forbidden-output API.
pub(crate) fn drive_vm(
    root: &Path,
    label: &str,
    markers: &[&str],
    timeout: Duration,
    keyboard: bool,
    invocation: Invocation,
) -> bool {
    drive_vm_with_forbidden(
        root,
        label,
        markers,
        &[],
        &[],
        timeout,
        keyboard,
        invocation,
    )
}

/// `drive_vm` with a forbidden-substring check over every collected line.
/// Draining stops once the final marker arrives, so a forbidden line printed
/// only after that marker is not covered. The plain lane's compositor install,
/// if it regressed, would happen during boot — long before `KEYBOARD_OK` — so
/// the check covers the neutrality case it exists for without claiming total
/// post-marker coverage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_vm_with_forbidden(
    root: &Path,
    label: &str,
    markers: &[&str],
    forbidden: &[&str],
    actions: &[(usize, MarkerAction)],
    timeout: Duration,
    keyboard: bool,
    (prog, args, container, mut mock): Invocation,
) -> bool {
    if let Some(name) = &container {
        rm_container(name);
    }

    let mut child = match Command::new(&prog)
        .args(&args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("xtask: cannot start {prog}: {e}");
            // The host-backend mock was already spawned — kill it on
            // this exit path too (no orphans).
            if let Some(mock) = mock.as_mut() {
                let _ = mock.kill();
                let _ = mock.wait();
            }
            return false;
        }
    };

    // Drain stdout+stderr in threads; serial (stdout) is where the marker lands.
    let (tx, rx) = mpsc::channel::<String>();
    let mut pipes: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        pipes.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        pipes.push(Box::new(err));
    }
    for pipe in pipes {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx); // channels close when both readers hit EOF → recv errs end the loop

    let mut next_marker = 0usize;
    let mut collected: Vec<String> = Vec::new();

    // Phase 1: boot markers (for the keyboard smoke: up to and
    // including the marker before the keyboard one — SHELL_OK).
    let boot_target = if keyboard {
        markers.len() - 1
    } else {
        markers.len()
    };
    let boot_deadline = Instant::now() + timeout;
    let mut action_failed = false;
    let mut on_boot_marker = |observed: usize| {
        for (index, action) in actions {
            if *index == observed && !perform_marker_action(root, label, *action, boot_deadline) {
                action_failed = true;
                return false;
            }
        }
        true
    };
    let boot_result = wait_for_markers(
        &rx,
        markers,
        &mut next_marker,
        &mut collected,
        boot_target,
        boot_deadline,
        false,
        &mut on_boot_marker,
    );
    let boot_ok = matches!(&boot_result, Ok(true));
    let mut guest_halt = boot_result.err();

    // Phase 2 (keyboard smoke only): type the command through QEMU's
    // monitor, then require the exact KEYBOARD_OK line the shell's
    // echo builtin printed (exact match — the keystroke echo alone
    // does not count).
    let phase_deadline = Instant::now() + KEYBOARD_PHASE_TIMEOUT;
    if keyboard && boot_ok && type_echo_command(root, phase_deadline) {
        let mut no_marker_action = |_| true;
        let keyboard_result = wait_for_markers(
            &rx,
            markers,
            &mut next_marker,
            &mut collected,
            markers.len(),
            phase_deadline,
            true,
            &mut no_marker_action,
        );
        if let Err(line) = keyboard_result {
            guest_halt = Some(line);
        }
    }

    let forbidden_hit = collected.iter().find_map(|line| {
        forbidden
            .iter()
            .copied()
            .find(|needle| line.contains(*needle))
            .map(|needle| (needle, line))
    });
    let markers_passed = next_marker == markers.len();
    let passed =
        markers_passed && !action_failed && forbidden_hit.is_none() && guest_halt.is_none();
    stop_vm(&mut child, container.as_deref(), &mut mock);

    if let Some((needle, line)) = forbidden_hit {
        eprintln!("{label}: FAIL — forbidden output {needle:?} in serial line {line:?}");
    }
    if passed {
        println!("{label}: PASS — kernel reached {}", markers.join(" + "));
    } else {
        if action_failed {
            eprintln!("{label}: FAIL — a mid-marker action failed");
        }
        if let Some(line) = guest_halt.as_deref() {
            eprintln!(
                "{label}: FAIL — {}",
                guest_halt_diagnostic(markers, next_marker, line)
            );
        } else if !markers_passed {
            let missing = markers[next_marker..].join(" + ");
            let budget = if keyboard && next_marker == markers.len() - 1 {
                format!("within {KEYBOARD_PHASE_TIMEOUT:?} of SHELL_OK")
            } else {
                format!("within {timeout:?}")
            };
            eprintln!("{label}: FAIL — missing {missing} {budget}");
        }
        for line in &collected {
            eprintln!("{label}| {line}");
        }
    }
    passed
}
pub(crate) fn ignore_marker(_observed: usize) -> bool {
    true
}

/// Format a halt with both the last matched marker and the exact progress
/// through the chain. The count keeps `after boot` and adjacent phases
/// unambiguous in the 27-marker and two-VM lanes.
pub(crate) fn guest_halt_diagnostic(markers: &[&str], next_marker: usize, line: &str) -> String {
    let after = next_marker
        .checked_sub(1)
        .and_then(|index| markers.get(index))
        .copied()
        .unwrap_or("boot");
    format!(
        "guest halted after {after} ({next_marker}/{} markers matched): {line}",
        markers.len()
    )
}
/// Halt signatures emitted by the kernel and the ring-3 apps, matched as
/// **substrings** of a serial line.
///
/// * `FATAL:` — the kernel's deliberate-failure prefix (`fatal()` helpers) and
///   the ring-3 apps' own failure writes (`user/net`, `user/edit`, …).
/// * `PANIC:` — the kernel's panic handler (`kernel/src/main.rs`), which is
///   also the heap's out-of-memory signature.
/// * `tcp: connect rejected` — the refused-connect halt
///   (`kernel/src/netstack.rs`).
/// * `syscall: exit(…)` **plus** `no process scheduler yet` — the bare
///   `exit` syscall's fail-closed halt (`kernel/src/userland/syscall.rs`).
///
/// The `tcp:` and `syscall:` **prefixes** are not signatures on their own:
/// the same prefixes carry routine lines on the success path of the boot
/// chain's TCP proof (`tcp: connected to …`, `tcp: <status line>`,
/// `tcp: connection closed cleanly …`) and of every ring-3 process's normal
/// exit (`syscall: exit(…) -> back to idle`). Only the phrase discriminates,
/// so a bare `tcp:` / `syscall:` token would abort a *green* lane.
///
/// `EXC:` is deliberately absent: the plain smoke's breakpoint exception
/// resumes cleanly. `USER_FAULT:` is deliberately absent too: it kills the
/// *task*, not the guest.
pub(crate) const HALT_SIGNATURES: [&str; 3] = ["FATAL:", "PANIC:", "tcp: connect rejected"];

/// The two halves of the halting ring-3 `exit`. The routine exit shares the
/// `syscall: exit(` prefix and differs only in the suffix.
pub(crate) const HALT_SYSCALL_SIGNATURE: [&str; 2] = ["syscall: exit(", "no process scheduler yet"];

/// Match a halt **anywhere** in the line. The shell's prompt and the ring-3
/// `write` syscall both print without a newline, so a halt can land
/// mid-line — `reemplazo> FATAL: …` or, when the preceding ring-3 write left
/// no trailing separator, `USER_NET_OK polls=3FATAL: …`. A whole-token or
/// whole-line match would miss the second shape.
///
/// A line explicitly labelled `diagnostic:` is quoted diagnostic prose, not a
/// guest halt emission; its example tokens must not stop the lane.
pub(crate) fn is_guest_halt(line: &str) -> bool {
    let mut tokens = line.split_whitespace();
    let Some(first) = tokens.next() else {
        return false;
    };
    if first == "diagnostic:" {
        return false;
    }
    if HALT_SIGNATURES
        .iter()
        .any(|signature| line.contains(signature))
    {
        return true;
    }
    HALT_SYSCALL_SIGNATURE
        .iter()
        .all(|part| line.contains(part))
}

/// Read serial lines until `*next_marker == target`, the guest halts, or
/// `deadline` passes; every line is logged and kept for the failure dump.
///
/// `Ok(true)` means the target was reached, `Ok(false)` means the deadline or
/// channel EOF arrived first, and `Err(line)` means the guest printed a halt.
/// The real halt emissions are `FATAL:`, `PANIC:`, `syscall: exit(…) — no
/// process scheduler yet` and `tcp: connect rejected`; the routine lines that
/// share their prefixes (`tcp: connected to …`, `syscall: exit(…) -> back to
/// idle`) are not halts. The match is a substring match, so a halt that lands
/// mid-line is still seen; `EXC:` deliberately does not trip because the
/// plain smoke's breakpoint exception resumes cleanly.
///
/// `exact` requires the trimmed line to equal the expected marker
/// instead of merely containing it — used for `KEYBOARD_OK`, which must
/// be the shell's `echo` *output*: the typed characters `echo
/// KEYBOARD_OK` also appear in the input echo, and that alone proves
/// only decoding, not builtin execution. `on_marker` runs synchronously after
/// each observed marker and may fail the whole lane (the mid-marker HMP action).
#[allow(clippy::too_many_arguments)]
pub(crate) fn wait_for_markers(
    rx: &mpsc::Receiver<String>,
    markers: &[&str],
    next_marker: &mut usize,
    collected: &mut Vec<String>,
    target: usize,
    deadline: Instant,
    exact: bool,
    on_marker: &mut dyn FnMut(usize) -> bool,
) -> Result<bool, String> {
    while *next_marker < target {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(line) = rx.recv_timeout(remaining) else {
            break; // VM exited or channel closed before the target
        };
        println!("smoke| {line}");
        if is_guest_halt(&line) {
            collected.push(line.clone());
            return Err(line);
        }
        let expected = markers[*next_marker];
        let matched = if exact {
            line.trim() == expected
        } else {
            line.contains(expected)
        };
        if matched {
            let observed = *next_marker;
            *next_marker += 1;
            if !on_marker(observed) {
                collected.push(line);
                return Ok(false);
            }
        }
        collected.push(line);
    }
    Ok(*next_marker == target)
}

/// Execute one action in the same boot deadline as the marker wait. Failure is
/// deliberately loud and makes `drive_vm_with_forbidden` stop and fail the lane.
pub(crate) fn perform_marker_action(
    root: &Path,
    label: &str,
    action: MarkerAction,
    deadline: Instant,
) -> bool {
    match action {
        MarkerAction::SendKey(key) => {
            send_key_via_monitor(("127.0.0.1", monitor_port(root)), label, key, deadline)
        }
    }
}
/// HMP's answer shape: the banner and a `(qemu) ` prompt on connect, then —
/// after one command — whatever that command printed, then the prompt again.
/// `sendkey` prints nothing when QEMU accepts it, so the bytes between the
/// command and the next prompt are the whole reply: anything there (besides
/// the echoed command itself) is QEMU's rejection text. Reading the reply is
/// what turns a rejected `sendkey` into an immediate, named failure instead of
/// a lane timeout several seconds later with no cause on record (UAL-6 F3-6).
pub(crate) const MONITOR_PROMPT: &str = "(qemu)";

/// HMP answers immediately; a window this wide is still negligible against
/// the lanes' 30–60 s boot deadlines but keeps a wedged monitor from hanging
/// the action.
pub(crate) const MONITOR_REPLY_WINDOW: Duration = Duration::from_secs(3);

/// One `read` at a time; the window above bounds the total wait.
pub(crate) const MONITOR_READ_TIMEOUT: Duration = Duration::from_millis(250);

/// What the monitor sent after a command: the text before its next `(qemu) `
/// prompt (the prompt itself excluded), a window timeout, or an early close.
pub(crate) enum MonitorReply {
    Prompt(String),
    TimedOut,
    Closed,
}

/// Read from `stream` until the next [`MONITOR_PROMPT`] or the bounded reply
/// window (also capped by the lane `deadline`). The text **before** the prompt
/// is returned, so the caller never mistakes the prompt for output.
pub(crate) fn read_monitor_reply(stream: &mut TcpStream, deadline: Instant) -> MonitorReply {
    let limit = (Instant::now() + MONITOR_REPLY_WINDOW).min(deadline);
    let _ = stream.set_read_timeout(Some(MONITOR_READ_TIMEOUT));
    let mut reply = Vec::new();
    let mut chunk = [0u8; 512];
    while Instant::now() < limit {
        match stream.read(&mut chunk) {
            Ok(0) => return MonitorReply::Closed,
            Ok(n) => {
                reply.extend_from_slice(&chunk[..n]);
                if let Some(at) = reply
                    .windows(MONITOR_PROMPT.len())
                    .position(|window| window == MONITOR_PROMPT.as_bytes())
                {
                    return MonitorReply::Prompt(
                        String::from_utf8_lossy(&reply[..at]).into_owned(),
                    );
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return MonitorReply::Closed,
        }
    }
    MonitorReply::TimedOut
}

/// Remove ANSI CSI sequences — QEMU's readline decorates its HMP echo with
/// them (`\x1b[K` erase-to-end, `\x1b[D` cursor-left, one burst per typed
/// character). Only well-formed CSI sequences (ESC [ params* intermediates* final )
/// are stripped; malformed/unterminated sequences are preserved so the verdict
/// sees garbage and fails closed. Unknown escape shapes are left in place as before.
pub(crate) fn strip_ansi_csi(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == 0x1b && bytes.get(at + 1) == Some(&b'[') {
            // CSI: ESC [ 0x30..0x3F (params) 0x20..0x2F (intermediates) 0x40..0x7E (final)
            let mut cursor = at + 2;
            // consume parameter bytes (0x30..0x3F)
            while cursor < bytes.len() && (0x30..=0x3F).contains(&bytes[cursor]) {
                cursor += 1;
            }
            // consume intermediate bytes (0x20..0x2F)
            while cursor < bytes.len() && (0x20..=0x2F).contains(&bytes[cursor]) {
                cursor += 1;
            }
            // must have exactly one final byte (0x40..0x7E)
            if cursor < bytes.len() && (0x40..=0x7E).contains(&bytes[cursor]) {
                // complete CSI sequence: skip it entirely
                at = cursor + 1;
            } else {
                // malformed or unterminated: preserve the ESC and continue
                plain.push(bytes[at]);
                at += 1;
            }
        } else {
            plain.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

/// Is `echo` the echo of `command`? QEMU's HMP readline answers every typed
/// character by redrawing the whole line, so the ANSI-stripped echo of
/// `sendkey a` is the chain `s` + `se` + … + `sendkey a` — increasing
/// prefixes of the command, each one character longer — and it may stop
/// short of the full command when the final redraw races past the reply
/// window. A monitor may also not echo at all (empty). Every redraw step
/// must add exactly one character: a chain that jumps or diverges is an echo
/// shape we do not recognize and fails closed.
pub(crate) fn is_monitor_echo(echo: &str, command: &str) -> bool {
    if echo.is_empty() {
        return true; // a monitor that does not echo
    }
    let command = command.as_bytes();
    let echo = echo.as_bytes();
    let mut at = 0;
    for len in 1..=command.len() {
        if !echo[at..].starts_with(&command[..len]) {
            return false;
        }
        at += len;
        if at == echo.len() {
            return true; // a truncated chain stops at a redraw boundary
        }
    }
    false // longer than the complete chain: not this command's echo
}

/// Classify the bytes a monitor sent between our command and its next
/// [`MONITOR_PROMPT`]. `Ok(())` — the reply is only the command's echo (QEMU
/// accepted it; the guest's own `USER_EVENT` marker, not this reply, remains
/// the authoritative success signal — this read only makes failures fast).
/// `Err` — the reply carries QEMU's rejection text (returned ANSI-stripped),
/// or its echo is neither empty nor the command's redraw chain (fail closed).
pub(crate) fn monitor_reply_verdict(reply: &str, command: &str) -> Result<(), String> {
    let plain = strip_ansi_csi(reply);
    let mut lines = plain.lines();
    let echo = lines.next().unwrap_or("");
    let output: Vec<&str> = lines
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if !output.is_empty() {
        return Err(output.join(" | "));
    }
    if is_monitor_echo(echo, command) {
        Ok(())
    } else {
        Err(format!("unrecognized echo {echo:?}"))
    }
}

/// Type `sendkey {key}` into QEMU's HMP monitor at `addr` and read its reply
/// (see [`read_monitor_reply`]). Silent on success; a rejection — or a monitor
/// that never answers — is a loud, named failure that stops the lane.
pub(crate) fn send_key_via_monitor(
    addr: (&str, u16),
    label: &str,
    key: &str,
    deadline: Instant,
) -> bool {
    let command = format!("sendkey {key}");
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() < deadline => {
                println!("smoke| monitor {} not ready ({error}); retrying", addr.1);
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => {
                eprintln!(
                    "{label}: cannot reach QEMU monitor for {command} at {}:{}: {error}",
                    addr.0, addr.1
                );
                return false;
            }
        }
    };
    // Consume the banner and its prompt first, so the reply scan below only
    // ever sees this command's own output. A monitor that never prompts is
    // broken — fail the lane here rather than read its banner as a rejection.
    match read_monitor_reply(&mut stream, deadline) {
        MonitorReply::Prompt(_) => {}
        MonitorReply::TimedOut => {
            eprintln!("{label}: QEMU monitor never showed its prompt for {command}");
            return false;
        }
        MonitorReply::Closed => {
            eprintln!(
                "{label}: QEMU monitor closed the connection before its prompt for {command}"
            );
            return false;
        }
    }
    if let Err(error) = writeln!(stream, "{command}") {
        eprintln!("{label}: monitor write failed for {command}: {error}");
        return false;
    }
    match read_monitor_reply(&mut stream, deadline) {
        MonitorReply::Prompt(reply) => {
            // The echo is ANSI-decorated and fragmented — QEMU redraws the
            // whole line after every character, so a plain `replace` never
            // matches the raw bytes; classify the reply structurally instead
            // (see `monitor_reply_verdict`).
            if let Err(reason) = monitor_reply_verdict(&reply, &command) {
                eprintln!("{label}: QEMU monitor rejected {command}: {reason}");
                return false;
            }
        }
        MonitorReply::TimedOut => {
            eprintln!("{label}: QEMU monitor never answered {command}");
            return false;
        }
        MonitorReply::Closed => {
            eprintln!("{label}: QEMU monitor closed the connection before answering {command}");
            return false;
        }
    }
    println!("{label}: marker action {command}");
    true
}

/// Connect to QEMU's HMP monitor (bounded retry — it may not be
/// listening yet) and type `echo KEYBOARD_OK` key by key with
/// `sendkey`, followed by Enter. Key names are QEMU's `QKeyCode` enum
/// (qapi/ui.json): letters as-is, `spc` space, `ret` Enter,
/// `shift-<key>` presses the chord (uppercase), `_` is `shift-minus`.
/// QEMU's input queue paces press/delay/release at ~10 ms each and
/// preserves order, so the burst needs no host-side sleeps.
pub(crate) fn type_echo_command(root: &Path, deadline: Instant) -> bool {
    let addr = ("127.0.0.1", monitor_port(root));
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(s) => break s,
            Err(e) if Instant::now() < deadline => {
                println!("smoke| monitor {} not ready ({e}); retrying", addr.1);
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!(
                    "smoke: cannot reach QEMU monitor at {}:{}: {e}",
                    addr.0, addr.1
                );
                return false;
            }
        }
    };
    const KEYS: [&str; 17] = [
        "e",
        "c",
        "h",
        "o",
        "spc",
        "shift-k",
        "shift-e",
        "shift-y",
        "shift-b",
        "shift-o",
        "shift-a",
        "shift-r",
        "shift-d",
        "shift-minus",
        "shift-o",
        "shift-k",
        "ret",
    ];
    for key in KEYS {
        if let Err(e) = writeln!(stream, "sendkey {key}") {
            eprintln!("smoke: monitor write failed: {e}");
            return false;
        }
    }
    true
}

/// The in-repo vendored userland copy (gitignored). Holds `user/` and
/// `userlib/` in the same layout as the sibling userland repository.
pub(crate) fn vendor_userland_dir(root: &Path) -> std::path::PathBuf {
    root.join("vendor/userland")
}

/// The file whose presence means a userland tree is complete: both the
/// sibling source check and the vendor copy's "already synced" check use it.
const USERLAND_MARKER: &str = "user/hello/Cargo.toml";

/// How long a vendor sync waits for another sync's lock before failing
/// loudly. A full source-tree copy takes well under a minute; the bound only
/// exists so a wedged/crashed holder cannot hang a test run forever.
const VENDOR_LOCK_TIMEOUT: Duration = Duration::from_secs(120);

/// A lock file older than this is treated as abandoned (its holder died
/// without unwinding) and broken. The sync itself is a seconds-scale copy,
/// so a ten-minute-old lock has no live holder doing useful work.
const VENDOR_LOCK_STALE: Duration = Duration::from_secs(600);

/// Poll interval while waiting for the vendor sync lock.
const VENDOR_LOCK_POLL: Duration = Duration::from_millis(25);

/// The sibling userland repository checkout (the source of truth after D-56).
fn sibling_userland_dir(root: &Path) -> Option<std::path::PathBuf> {
    let p = root.join("../userland");
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    (p.join(USERLAND_MARKER).is_file() && p.join("userlib/src/lib.rs").is_file()).then_some(p)
}

/// Resolve the userland source root (the directory that contains `user/` and
/// `userlib/`).
///
/// **The sibling checkout is the source of truth (D-56) and wins when it is
/// present.** The in-repo `vendor/userland/` copy is a fallback for a
/// kernel-only checkout: preferring the snapshot after the sibling exists
/// silently builds stale sources, and its shared-crate symlinks
/// (`fontkit`/`mmpolicy -> ../reemplazo/...`) resolve outside the vendored
/// tree. The userland manifests reference those shared crates by the
/// canonical sibling path, which is also the only layout where Cargo sees one
/// `fontkit` package identity across both workspaces.
pub(crate) fn userland_root(root: &Path) -> Result<std::path::PathBuf, String> {
    if let Some(sibling) = sibling_userland_dir(root) {
        return Ok(sibling);
    }
    let vendor = vendor_userland_dir(root);
    if vendor.join(USERLAND_MARKER).is_file() {
        return Ok(vendor);
    }
    Err(format!(
        "userland source not found: neither ../userland nor {} exist; \
         clone the userland repo next to this checkout",
        vendor.display()
    ))
}

/// The lock file guarding the vendor sync. It sits beside the vendor
/// directory (not inside it): the sync replaces that directory wholesale.
fn vendor_lock_path(root: &Path) -> std::path::PathBuf {
    root.join("vendor/userland.lock")
}

/// An exclusive lock over one checkout's vendor sync. Holding it is the
/// right to replace `vendor/userland`; dropping it removes the lock file.
struct VendorLock {
    path: std::path::PathBuf,
}

impl Drop for VendorLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Is the lock file old enough to be abandoned? A lock whose metadata cannot
/// be read has just vanished — the waiter retries and races for `create_new`.
fn vendor_lock_is_stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > VENDOR_LOCK_STALE)
}

/// Take the vendor sync lock, waiting (bounded) for a concurrent syncer.
/// `create_new` is atomic across threads and processes, which is exactly the
/// race issue #3 recorded: two `cargo test -p xtask` test threads syncing the
/// same vendor tree used to interleave `remove_dir_all` with the copy.
fn acquire_vendor_lock(root: &Path) -> Result<VendorLock, String> {
    let path = vendor_lock_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let deadline = Instant::now() + VENDOR_LOCK_TIMEOUT;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "pid {}", std::process::id());
                return Ok(VendorLock { path });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if vendor_lock_is_stale(&path) {
                    // Best effort: another waiter may win the remove, and
                    // then `create_new` above decides who holds the lock.
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "vendor sync lock {} still held after {VENDOR_LOCK_TIMEOUT:?}; \
                         remove it if no sync is running",
                        path.display()
                    ));
                }
                std::thread::sleep(VENDOR_LOCK_POLL);
            }
            Err(error) => {
                return Err(format!(
                    "cannot create vendor sync lock {}: {error}",
                    path.display()
                ));
            }
        }
    }
}

/// A unique staging directory beside the vendor tree: the copy lands here
/// first, so a failed or concurrent sync never leaves a half-written vendor.
fn vendor_staging_dir(root: &Path) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_nanos())
        .unwrap_or(0);
    root.join(format!(
        "vendor/.userland-staging-{}-{nanos}",
        std::process::id()
    ))
}

/// Copy the sibling userland checkout into `vendor/userland/` (gitignored).
/// Kept for an explicit refresh; the sibling-first resolver above no longer
/// calls it implicitly.
///
/// Issue #3: the sync is serialized by [`acquire_vendor_lock`] and the copy is
/// staged beside the vendor tree, then renamed into place. Concurrent callers
/// therefore either see the previous complete tree or the new complete tree,
/// never a half-copied one. A caller that finds the tree already complete
/// (another syncer finished while it waited) does nothing: re-copying under a
/// live reader would reintroduce the race this exists to close. To force a
/// refresh, remove `vendor/userland` first.
#[allow(dead_code)]
pub(crate) fn sync_vendor_userland(root: &Path, sibling: &Path) -> Result<(), String> {
    let vendor = vendor_userland_dir(root);
    let _lock = acquire_vendor_lock(root)?;
    if vendor.join(USERLAND_MARKER).is_file() {
        return Ok(());
    }
    let staging = vendor_staging_dir(root);
    let _ = std::fs::remove_dir_all(&staging);
    let staged = copy_dir_recursive(sibling, &staging).and_then(|()| {
        if vendor.exists() {
            std::fs::remove_dir_all(&vendor)
                .map_err(|e| format!("cannot clear {}: {e}", vendor.display()))?;
        }
        std::fs::rename(&staging, &vendor).map_err(|e| {
            format!(
                "cannot move {} -> {}: {e}",
                staging.display(),
                vendor.display()
            )
        })
    });
    if staged.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    staged
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("cannot create {}: {e}", dst.display()))?;
    for entry in
        std::fs::read_dir(src).map_err(|e| format!("cannot read {}: {e}", src.display()))?
    {
        let entry = entry.map_err(|e| format!("cannot read entry in {}: {e}", src.display()))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Skip VCS and build outputs; the vendor copy is source-only.
        if name == ".git" || name == "target" || name == ".DS_Store" {
            continue;
        }
        let ty = entry
            .file_type()
            .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
        let to = dst.join(name.as_ref());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else if ty.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            std::fs::copy(entry.path(), &to).map_err(|e| {
                format!(
                    "cannot copy {} -> {}: {e}",
                    entry.path().display(),
                    to.display()
                )
            })?;
        } else if ty.is_symlink() {
            let target = std::fs::read_link(entry.path())
                .map_err(|e| format!("cannot readlink {}: {e}", entry.path().display()))?;
            let _ = std::fs::remove_file(&to);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &to).map_err(|e| {
                format!(
                    "cannot symlink {} -> {}: {e}",
                    to.display(),
                    target.display()
                )
            })?;
            #[cfg(not(unix))]
            {
                let _ = target;
                return Err(format!(
                    "symlink copy unsupported: {}",
                    entry.path().display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A preloaded halt line must end the wait while its sender is still open:
    /// waiting for channel EOF or the 30-second deadline would fail this test.
    #[test]
    fn marker_wait_fatal_returns_early_and_preserves_serial() {
        let (tx, rx) = mpsc::channel();
        let fatal = "FATAL: git: store: push: pack object refused: PackTooLarge";
        tx.send("BOOT_OK".to_string()).unwrap();
        tx.send(fatal.to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();
        let started = Instant::now();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK", "NET_OK"],
            &mut next_marker,
            &mut collected,
            2,
            Instant::now() + Duration::from_secs(30),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Err(fatal.to_string()));
        assert_eq!(next_marker, 1);
        assert_eq!(collected, vec!["BOOT_OK".to_string(), fatal.to_string()]);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the halt was only noticed at the deadline"
        );
        drop(tx);
    }

    /// The plain lane's breakpoint proof is a resumed exception, not a halt.
    #[test]
    fn marker_wait_resumed_exception_does_not_trip_halt() {
        let (tx, rx) = mpsc::channel();
        let exception = "EXC: breakpoint at rip=0x1234 — resumed cleanly";
        tx.send(exception.to_string()).unwrap();
        tx.send("BOOT_OK".to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() + Duration::from_secs(1),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Ok(true));
        assert_eq!(next_marker, 1);
        assert_eq!(collected[0], exception);
        drop(tx);
    }

    /// An empty, still-open channel at an expired deadline is a timeout, which
    /// must stay distinguishable from the `Err` guest-halt outcome.
    #[test]
    fn marker_wait_timeout_is_distinct_from_guest_halt() {
        let (tx, rx) = mpsc::channel();
        let mut next_marker = 0;
        let mut collected = Vec::new();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() - Duration::from_secs(1),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Ok(false));
        assert_eq!(next_marker, 0);
        assert!(collected.is_empty());
        drop(tx);
    }

    /// Only the kernel/ring-3 halt prefix is fatal; an incidental mention in
    /// the middle of an otherwise legitimate serial line must not stop a lane.
    #[test]
    fn marker_wait_embedded_fatal_text_does_not_trip_halt() {
        let (tx, rx) = mpsc::channel();
        tx.send("diagnostic: the words FATAL: and EXC: are quoted here".to_string())
            .unwrap();
        tx.send("BOOT_OK".to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();

        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() + Duration::from_secs(1),
            false,
            &mut ignore_marker,
        );

        assert_eq!(outcome, Ok(true));
        assert_eq!(next_marker, 1);
        drop(tx);
    }

    fn assert_halt_line(line: &str) {
        let (tx, rx) = mpsc::channel();
        tx.send(line.to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();
        let outcome = wait_for_markers(
            &rx,
            &["BOOT_OK"],
            &mut next_marker,
            &mut collected,
            1,
            Instant::now() + Duration::from_millis(50),
            false,
            &mut ignore_marker,
        );
        assert_eq!(outcome, Err(line.to_string()));
        assert_eq!(next_marker, 0);
        assert_eq!(collected, vec![line.to_string()]);
        drop(tx);
    }

    #[test]
    fn marker_wait_panic_returns_early() {
        assert_halt_line("PANIC: memory allocation of 8388608 bytes failed");
    }

    #[test]
    fn marker_wait_syscall_exit_returns_early() {
        assert_halt_line("syscall: exit(1) — no process scheduler yet");
    }

    #[test]
    fn marker_wait_tcp_connect_rejection_returns_early() {
        assert_halt_line("tcp: connect rejected: ConnectionRefused");
    }

    #[test]
    fn marker_wait_fatal_prefix_is_a_halt_token() {
        assert_halt_line("FATAL: git: push: refused");
    }

    #[test]
    fn marker_wait_midline_halts_return_early() {
        assert_halt_line("reemplazo> FATAL: git: store: push: pack object refused: PackTooLarge");
        assert_halt_line("USER_NET_OK polls=3 PANIC: memory allocation failed");
        // The **halting** ring-3 exit carries the `— no process scheduler
        // yet` suffix; the routine one says `-> back to idle` and is pinned
        // as a non-halt in `routine_tcp_and_syscall_lines_are_not_halts`.
        assert_halt_line("USER_NET_OK polls=3 syscall: exit(1) — no process scheduler yet");
        assert_halt_line("USER_NET_OK polls=3 tcp: connect rejected: ConnectionRefused");
    }

    /// The ring-3 `write` syscall prints **without a newline**, so the next
    /// kernel emission is concatenated onto it with no separator at all. A
    /// whole-token or whole-line match misses that shape; a substring match
    /// catches it.
    #[test]
    fn marker_wait_unterminated_ring3_write_halts_return_early() {
        assert_halt_line("USER_NET_OK polls=3FATAL: unet: recv errno 5");
        assert_halt_line("USER_NET_OK polls=3PANIC: memory allocation failed");
        assert_halt_line("USER_NET_OK polls=3tcp: connect rejected: ConnectionRefused");
        assert_halt_line("USER_NET_OK polls=3syscall: exit(1) — no process scheduler yet");
    }

    /// The routine lines that share the `tcp:` and `syscall:` prefixes with
    /// the two halting emissions. Every one of them is on the **success**
    /// path of a lane — the boot chain's `TCP_OK` proof and every ring-3
    /// process's normal exit — so classifying them as halts aborts a green
    /// lane. This is the regression the bare `tcp:` / `syscall:` tokens
    /// introduced.
    #[test]
    fn routine_tcp_and_syscall_lines_are_not_halts() {
        for routine in [
            "tcp: connected to 140.82.113.4:80",
            "tcp: connected to 140.82.112.3:80",
            "tcp: HTTP/1.1 200 OK",
            "tcp: (status line contains non-printable bytes)",
            "tcp: connection closed cleanly (TimeWait)",
            "tcp: connection closed cleanly (Closed)",
            "syscall: exit(0) -> back to idle",
            "syscall: exit(1) -> back to idle",
        ] {
            assert!(
                !is_guest_halt(routine),
                "the routine line {routine} was classified as a guest halt"
            );
        }
    }

    /// The exhaustive list of the guest's halting emissions (re-derived from
    /// the kernel and the ring-3 apps): the two prefixes and the two phrases.
    #[test]
    fn every_halting_emission_is_a_halt() {
        for halting in [
            "FATAL: git: push: refused",
            "FATAL: unet: recv errno 5",
            "PANIC: memory allocation of 8388608 bytes failed",
            "tcp: connect rejected: ConnectionRefused",
            "syscall: exit(1) — no process scheduler yet",
        ] {
            assert!(
                is_guest_halt(halting),
                "the halting line {halting} was not classified as a guest halt"
            );
        }
    }

    #[test]
    fn halt_tokens_do_not_match_user_fault_or_quoted_prose() {
        assert!(!is_guest_halt("USER_FAULT: page fault — killing task"));
        assert!(!is_guest_halt(
            "diagnostic: the words FATAL: and EXC: are quoted here"
        ));
        assert!(!is_guest_halt("diagnostic: \"PANIC:\" is quoted too"));
        assert!(!is_guest_halt(
            "EXC: breakpoint at rip=0x1234 — resumed cleanly"
        ));
        assert!(!is_guest_halt(
            "EXC: unexpected IRQ 33 (all but IRQ0 masked)"
        ));
    }

    #[test]
    fn guest_halt_diagnostic_reports_exact_marker_progress() {
        assert_eq!(
            guest_halt_diagnostic(&["BOOT_OK", "NET_OK", "TCP_OK"], 0, "PANIC: oom"),
            "guest halted after boot (0/3 markers matched): PANIC: oom"
        );
        assert_eq!(
            guest_halt_diagnostic(&["BOOT_OK", "NET_OK", "TCP_OK"], 2, "FATAL: no"),
            "guest halted after NET_OK (2/3 markers matched): FATAL: no"
        );
    }

    /// A failed mid-marker action stops before the next already-available
    /// marker is consumed; it can never degrade into a silent skip.
    #[test]
    fn marker_wait_action_failure_stops_before_the_next_marker() {
        let (tx, rx) = mpsc::channel();
        tx.send("USER_EVENT_WAITING".to_string()).unwrap();
        tx.send("USER_EVENT_OK".to_string()).unwrap();
        let mut next_marker = 0;
        let mut collected = Vec::new();
        let mut observed = Vec::new();
        let mut fail_first = |index| {
            observed.push(index);
            false
        };

        let outcome = wait_for_markers(
            &rx,
            &["USER_EVENT_WAITING", "USER_EVENT_OK"],
            &mut next_marker,
            &mut collected,
            2,
            Instant::now() + Duration::from_secs(1),
            false,
            &mut fail_first,
        );

        assert_eq!(outcome, Ok(false));
        assert_eq!(observed, vec![0]);
        assert_eq!(next_marker, 1);
        assert_eq!(collected, vec!["USER_EVENT_WAITING".to_string()]);
        drop(tx);
    }

    /// F3-6: `perform_marker_action` must read the monitor's reply, so a
    /// rejected `sendkey` is diagnosed immediately instead of failing the lane
    /// seconds later as a timeout with no cause. The fake monitor answers
    /// exactly like QEMU's HMP: banner + prompt on connect, then the command's
    /// echo and the next prompt — plus the command's own output when rejected.
    ///
    /// The fixtures are the operator-measured QEMU 10.0.13 HMP bytes. The
    /// readline echoes every keystroke by **redrawing the whole line** — for
    /// `sendkey a` the ANSI-stripped echo is `s` + `se` + … + `sendkey a`
    /// (increasing prefixes of the command concatenated), with a `\x1b[K`
    /// erase and one `\x1b[D` cursor-return per redrawn character between
    /// redraws — so the command's bytes never appear contiguously except in
    /// the final redraw, and the final redraw can arrive after the reply
    /// window (the chain stays truncated). A rejection adds its error on its
    /// own line **after** the echo. A reply whose echo is neither empty nor a
    /// prefix chain, or anything beyond the echo, must fail loudly.
    #[test]
    fn marker_action_reads_the_monitor_reply_and_reports_a_rejection() {
        // QEMU's measured per-redraw decoration: the whole line redrawn, then
        // `\x1b[K`, then one `\x1b[D` per redrawn character (cursor back to
        // column 1), then a final `\x1b[K` + CRLF before the prompt/output.
        fn hmp_echo(redraws: &[&str]) -> Vec<u8> {
            let mut raw = Vec::new();
            for redraw in redraws {
                raw.extend_from_slice(redraw.as_bytes());
                raw.extend_from_slice(b"\x1b[K");
                for _ in 0..redraw.len() {
                    raw.extend_from_slice(b"\x1b[D");
                }
            }
            raw.extend_from_slice(b"\x1b[K\r\n");
            raw
        }
        // `sendkey a`: the exact bytes the RED lane captured — the read window
        // closed before the final redraw, so the chain stops at `sendkey`.
        const LANE_SUCCESS_ECHO: &[u8] = b"s\x1b[K\x1b[Dse\x1b[K\x1b[D\x1b[Dsen\x1b[K\x1b[D\x1b[D\x1b[Dsend\x1b[K\x1b[D\x1b[D\x1b[D\x1b[Dsendk\x1b[K\x1b[D\x1b[D\x1b[D\x1b[D\x1b[Dsendke\x1b[K\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[Dsendkey\x1b[K\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x1b[K";
        // The same echo rendered completely: one whole-line redraw per typed
        // character (the probe's success capture, ANSI-stripped, is exactly
        // `ssesensendsendksendkesendkeysendkey sendkey a`).
        let full_success_echo = hmp_echo(&[
            "s",
            "se",
            "sen",
            "send",
            "sendk",
            "sendke",
            "sendkey",
            "sendkey ",
            "sendkey a",
        ]);
        // `sendkey bogus` rejected, as the probe captured it (ANSI-stripped:
        // `ssesensendsendksendkesendkeysendkey sendkey bogus` — the redraws
        // jump from the 8-char prefix straight to the whole line) followed by
        // the error on its own line.
        let full_rejection_echo = hmp_echo(&[
            "s",
            "se",
            "sen",
            "send",
            "sendk",
            "sendke",
            "sendkey",
            "sendkey ",
            "sendkey bogus",
        ]);
        let mut rejection_reply = full_rejection_echo;
        rejection_reply.extend_from_slice(b"invalid parameter: bogus\r\n");
        // The fixtures strip to exactly the operator's measured bytes.
        assert_eq!(
            strip_ansi_csi(&String::from_utf8_lossy(&full_success_echo)).trim_end(),
            "ssesensendsendksendkesendkeysendkey sendkey a"
        );
        assert_eq!(
            strip_ansi_csi(&String::from_utf8_lossy(&rejection_reply)).trim_end(),
            "ssesensendsendksendkesendkeysendkey sendkey bogus\r\ninvalid parameter: bogus"
        );
        assert_eq!(
            strip_ansi_csi(&String::from_utf8_lossy(LANE_SUCCESS_ECHO)),
            "ssesensendsendksendkesendkey"
        );
        let with_prompt = |mut body: Vec<u8>| -> Vec<u8> {
            body.extend_from_slice(b"(qemu) ");
            body
        };
        // Five sequential connections: the lane's truncated echo (accepted),
        // the complete echo (accepted), a monitor that does not echo
        // (accepted), the real rejection (rejected), and a reply that is
        // neither echo nor known error shape (rejected — fail closed).
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "sendkey a",
                with_prompt([LANE_SUCCESS_ECHO, b"\r\n".as_slice()].concat()),
            ),
            ("sendkey a", with_prompt(full_success_echo)),
            ("sendkey a", with_prompt(b"\r\n".to_vec())),
            ("sendkey bogus", with_prompt(rejection_reply)),
            ("sendkey a", with_prompt(b"monitor says no\r\n".to_vec())),
        ];
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("the listener's address");
        let ip = addr.ip().to_string();
        let port = addr.port();
        let server = std::thread::spawn(move || {
            for (command, reply) in cases {
                let (mut stream, _) = listener.accept().expect("the action connects");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("a read timeout on the fake monitor");
                use std::io::Write as _;
                stream
                    .write_all(b"QEMU 8.2.0 monitor - type 'help' for more information\n(qemu) ")
                    .expect("write the banner");
                let mut line = String::new();
                std::io::BufRead::read_line(
                    &mut std::io::BufReader::new(stream.try_clone().expect("clone the socket")),
                    &mut line,
                )
                .expect("read the sendkey line");
                assert_eq!(
                    line.trim(),
                    command,
                    "the action must send the exact sendkey line"
                );
                stream.write_all(&reply).expect("write the reply");
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        assert!(send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        assert!(send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        assert!(!send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "bogus",
            deadline
        ));
        assert!(!send_key_via_monitor(
            (ip.as_str(), port),
            "test",
            "a",
            deadline
        ));
        server.join().expect("the fake monitor thread");
    }

    /// Malformed or unterminated CSI sequences must be preserved as text
    /// so the verdict sees garbage and fails closed. This test verifies the
    /// strict CSI grammar: ESC [ 0x30..0x3F (params) 0x20..0x2F (intermediates) 0x40..0x7E (final).
    #[test]
    fn strip_ansi_csi_preserves_malformed_sequences() {
        // Four malformed inputs from the reviewer's probe:
        // - unterminated CSI with digits (no final byte)
        // - unterminated CSI followed by CR LF
        // - ESC [ at end of string (nothing after)
        // - ESC [ followed by byte outside CSI grammar (0x80 is not 0x20..0x7E)
        let replies = [
            "\x1b[123",     // unterminated: digits but no final byte
            "\x1b[123\r\n", // unterminated with CRLF after
            "s\x1b[",       // ESC [ at end of string
            "\x1b[\u{80}",  // ESC [ followed by non-guard byte (0x80)
        ];
        for reply in &replies {
            // After stripping, malformed CSI is preserved as visible text
            let stripped = strip_ansi_csi(reply);
            // The reply should NOT be empty (malformed CSI preserved)
            // A valid strip of a complete CSI would produce empty, so non-empty
            // means malformed input is preserved (fail-closed)
            assert!(
                !stripped.is_empty(),
                "malformed CSI {reply:?} was incorrectly stripped to empty"
            );
        }
        // Verify monitor_reply_verdict rejects these as non-echo input
        for reply in &replies {
            let verdict = monitor_reply_verdict(reply, "sendkey a");
            assert!(
                verdict.is_err(),
                "malformed CSI {reply:?} should be rejected, got {verdict:?}"
            );
        }
    }

    /// DCS and OSC sequences are not CSI and must remain in place (fail-closed).
    #[test]
    fn strip_ansi_csi_preserves_dcs_and_osc() {
        // ESC P ... ESC \ is DCS (Device Control String), not CSI.
        // The real DCS shape (ESC P, no space) must be exercised: a fixture
        // with ESC + SPACE would let a swallow-everything strip pass (M3).
        let dcs = "\x1bPresponse\x1b\\";
        let dcs_stripped = strip_ansi_csi(dcs);
        // The ENTIRE DCS sequence must survive byte-exact: an
        // escape-swallowing strip would drop the ESC P intro and fail this.
        assert_eq!(
            dcs_stripped, dcs,
            "DCS must be preserved byte-exact, not partially stripped"
        );

        // ESC ] ... ESC \ is OSC (Operating System Command), not CSI.
        let osc = "\x1b]0;title\x1b\\";
        let osc_stripped = strip_ansi_csi(osc);
        // Same byte-exact requirement for OSC.
        assert_eq!(
            osc_stripped, osc,
            "OSC must be preserved byte-exact, not partially stripped"
        );

        // Both DCS and OSC remain in stripped text, so monitor_reply_verdict rejects them
        assert!(
            monitor_reply_verdict(dcs, "sendkey a").is_err(),
            "DCS reply should be rejected as non-echo"
        );
        assert!(
            monitor_reply_verdict(osc, "sendkey a").is_err(),
            "OSC reply should be rejected as non-echo"
        );
    }

    /// The `smoke_user` budget must stay strictly above the base `smoke`
    /// budget: the user lane carries the full GitHub/SSH/AI chain plus the
    /// userland proofs, and was measurably starved at 30 s (the operator's
    /// RED run timed out at `USER_RUN_OK`). Mutating `SMOKE_USER_TIMEOUT`
    /// back to 30 s must turn this red.
    #[test]
    fn smoke_user_budget_exceeds_smoke_budget() {
        // Pin the exact value, not just the ordering: the operator's RED run
        // timed out at `USER_RUN_OK` under 30 s, so silently dropping back to
        // 30 s (or below) must be a test failure, not a quiet regression.
        assert_eq!(SMOKE_USER_TIMEOUT, Duration::from_secs(60));
        assert_eq!(SMOKE_TIMEOUT, Duration::from_secs(30));
        assert!(
            SMOKE_USER_TIMEOUT > SMOKE_TIMEOUT,
            "SMOKE_USER_TIMEOUT ({SMOKE_USER_TIMEOUT:?}) must exceed SMOKE_TIMEOUT \
             ({SMOKE_TIMEOUT:?}) — the user lane carries the full boot chain plus the \
             userland proofs and was measurably starved at the base budget"
        );
    }

    /// Issue #3: the vendor sync used to `remove_dir_all` the live tree and
    /// then copy into it, so concurrent syncs (test threads inside one
    /// `cargo test -p xtask` run) interleaved removal with copying and
    /// produced half-populated vendor trees. Eight threads run eight forced
    /// rounds against a private temp root; every call must be green and each
    /// round must leave the complete path set (the bytes are compared once at
    /// the end). The completeness marker is removed between rounds because it
    /// is exactly what lets a waiter skip a tree another syncer just finished.
    #[test]
    fn concurrent_vendor_syncs_serialize_and_complete() {
        fn paths(root: &Path) -> Vec<std::path::PathBuf> {
            fn walk(base: &Path, dir: &Path, out: &mut Vec<std::path::PathBuf>) {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        walk(base, &path, out);
                    } else {
                        out.push(path.strip_prefix(base).unwrap().to_path_buf());
                    }
                }
            }
            let mut out = Vec::new();
            walk(root, root, &mut out);
            out.sort();
            out
        }

        fn bytes(root: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
            paths(root)
                .into_iter()
                .map(|relative| {
                    let content = std::fs::read(root.join(&relative)).unwrap();
                    (relative, content)
                })
                .collect()
        }

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "reemplazo-vendor-sync-{}-{nanos}",
            std::process::id()
        ));
        let sibling = base.join("sibling/userland");
        let root = base.join("checkout");
        for dir in ["user/hello/src", "userlib/src", "user/stdpal/patches"] {
            std::fs::create_dir_all(sibling.join(dir)).unwrap();
        }
        std::fs::write(
            sibling.join(USERLAND_MARKER),
            "[package]\nname = \"hello\"\n",
        )
        .unwrap();
        std::fs::write(sibling.join("userlib/src/lib.rs"), "// lib\n").unwrap();
        // Large enough that a copy takes long enough to interleave with a
        // concurrent remove: the real userland checkout is thousands of files.
        for index in 0..200 {
            let dir = format!("user/hello/src/dir{}", index % 20);
            std::fs::create_dir_all(sibling.join(&dir)).unwrap();
            std::fs::write(
                sibling.join(format!("{dir}/file{index}.rs")),
                vec![b'x'; 16 * 1024],
            )
            .unwrap();
            std::fs::write(
                sibling.join(format!("userlib/src/chunk{index}.rs")),
                format!("// chunk {index}\n"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();

        let vendor = vendor_userland_dir(&root);
        let expected = paths(&sibling);
        for round in 0..8 {
            let _ = std::fs::remove_file(vendor.join(USERLAND_MARKER));
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        sync_vendor_userland(&root, &sibling).unwrap_or_else(|error| {
                            panic!("round {round}: a concurrent vendor sync failed: {error}")
                        });
                    });
                }
            });
            assert_eq!(
                paths(&vendor),
                expected,
                "round {round}: the vendor tree is not a complete copy"
            );
        }
        assert_eq!(
            bytes(&vendor),
            bytes(&sibling),
            "the final vendor tree is not byte-exact"
        );
        assert!(
            !vendor_lock_path(&root).exists(),
            "the vendor sync lock must not outlive the syncs"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
