//! The SSH lane: `smoke-ssh` runs **two** co-resident VMs in one container.
//! The server VM runs the sshd (`user/sshd`); its clients are the
//! kernel's own SSH client in the other VM and the container's **real**
//! OpenSSH. Here are also the key material both VMs are built from and the
//! serial predicate that keeps installer output out of the lane.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::build::iso;
use crate::disk::{README_CONTENT, write_fat16_image, write_files_image};
use crate::lane_common::{
    guest_halt_diagnostic, ignore_marker, monitor_port, monitor_port_n, spawn_line_reader,
    vm_container, wait_for_markers,
};
use crate::qemu::{host_qemu, qemu_std_args_ex, qemu_std_args_fw, rm_container, stop_vm};
use crate::{TOOLS_IMAGE, sh};

/// S5 + the OpenSSH interop phase: the two-VM sshd proof
/// (`cargo xtask smoke-ssh`).
///
/// One container, two QEMUs started together:
///
/// - **VM1 (server)** boots the `sshd3` ISO with a FAT16 disk carrying
///   `/HOST.BIN` (a generated ed25519 host-key seed) and `/AUTH.KEY` (the
///   *client* key's `ssh-ed25519 <blob>` line). Its kernel hands the machine to
///   the sshd, which listens on guest :22. A second disk has the files'
///   partition with [`SERVER_FILES`], where `/remote` is.
/// - **VM2 (client)** boots the ordinary ISO with a disk carrying
///   `/CLIENT.BIN` (the matching seed). After its normal boot chain it connects
///   to `10.0.2.2:2223` — slirp's gateway is the container's loopback, where
///   VM1's `hostfwd=tcp:0.0.0.0:2223-:22` listens — authenticates with
///   `publickey`, execs `echo SSHD_EXEC_OK` and prints `SSHD_OK` /
///   `SSHD_EXEC_OK`.
/// - Then xtask `docker exec`s a **real OpenSSH client** against the same
///   server: sessions, two of them at once, an unauthorized key, dropped
///   connections, every remote command, `ls` and `cat` in `/remote`, the screenshot and, last, the reboot. Only a third-party client
///   can expose a bug both of our ends share (the 2026-11-22 finding: Debian's
///   OpenSSH got `Permission denied (publickey)` from the real MacBook while
///   our own client passed).
///
/// VM1's serial goes to `target/iso-root/sshd-server-serial.log` (the
/// bind mount at `/iso`, so the host can read it); after a successful run it
/// is retained under `target/smoke-ssh-logs/` with a per-run filename, outside
/// the directory later ISO builds wipe, and its path is printed. VM2's serial
/// is the container's stdout, drained exactly like `boot_assert`'s. Both VMs
/// die with the container (`docker rm -f`), on every exit path.
///
/// Keys are generated per run from **one** `ssh-keygen` invocation:
/// the OpenSSH private file `target/iso-root/interop_key` (the
/// interop client's `-i` key, never on any disk image the guest
/// reads), `/CLIENT.BIN`'s seed and `/AUTH.KEY`'s line all come from
/// that same key; VM1's host-key seed still comes from
/// `/dev/urandom`. None of it is printed or committed — only the
/// fingerprint the kernels log.
pub(crate) fn smoke_ssh(root: &Path) -> bool {
    if !iso(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let server_disk = iso_dir.join("sshd-server.img");
    let client_disk = iso_dir.join("sshd-client.img");

    let mut client_seed = [0u8; 32];
    let mut server_seed = [0u8; 32];
    let mut authorized = Vec::new();
    if let Err(e) = generate_ssh_smoke_keys(
        &iso_dir,
        &mut client_seed,
        &mut server_seed,
        &mut authorized,
    ) {
        eprintln!("xtask: smoke-ssh: cannot generate the keypair: {e}");
        return false;
    }

    let written = write_ssh_smoke_volumes(
        &server_disk,
        &client_disk,
        &server_seed,
        &client_seed,
        &authorized,
    );
    // The seeds only ever needed to exist in those two images.
    client_seed.fill(0);
    server_seed.fill(0);
    if let Err(e) = written {
        eprintln!("xtask: smoke-ssh: cannot create the disk images: {e}");
        return false;
    }
    if let Err(e) = write_files_image(&iso_dir.join(FILES_DISK), &SERVER_FILES) {
        eprintln!("xtask: smoke-ssh: cannot create the server's files: {e}");
        return false;
    }

    // The server's own ISO (base tree + the service ELF as the `sshd3`
    // module). Built before any VM starts, so a staging
    // failure is a loud harness error rather than a missing marker.
    if build_sshd3_iso(root).is_none() {
        eprintln!("xtask: smoke-ssh: cannot build the sshd ISO");
        return false;
    }

    run_two_vm_ssh(root, &iso_dir, &server_disk, &client_disk)
}

/// Build the SSH lane's two ordinary FAT16 key volumes. Keeping both actual
/// call sites in one helper lets the host suite prove that neither volume can
/// reacquire the installer source magic: a marked volume would run the
/// installer's proofs in both VMs, which this lane explicitly forbids.
pub(crate) fn write_ssh_smoke_volumes(
    server_disk: &Path,
    client_disk: &Path,
    server_seed: &[u8; 32],
    client_seed: &[u8; 32],
    authorized: &[u8],
) -> std::io::Result<()> {
    write_fat16_image(
        server_disk,
        &[
            ("README.TXT", README_CONTENT),
            ("HOST.BIN", &server_seed[..]),
            ("AUTH.KEY", authorized),
        ],
        false,
    )
    .and_then(|()| {
        write_fat16_image(
            client_disk,
            &[
                ("README.TXT", README_CONTENT),
                ("CLIENT.BIN", &client_seed[..]),
            ],
            false,
        )
    })
}

/// Add the SSH server's ELF to the **default** menuentry of a boot menu, as the
/// multiboot2 module `sshd3`. A pure string transform, so the host suite can
/// prove it targets the first `boot` line and never the netinstall entry.
pub(crate) fn sshd3_grub_config(base: &str) -> Option<String> {
    let patched = base.replacen(
        "    boot\n",
        "    module2 /boot/sshd3.elf sshd3\n    boot\n",
        1,
    );
    let default_entry = patched.split("menuentry").nth(1)?;
    // The module must land in the default entry, before that entry's `boot`.
    let module_at = default_entry.find("module2 /boot/sshd3.elf sshd3")?;
    let boot_at = default_entry.find("    boot\n")?;
    if module_at > boot_at {
        return None;
    }
    Some(patched)
}

/// Recursive tree copy for the second ISO root (std only; the staged tree is
/// a few MB of kernel/GRUB artifacts).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Build the SSH server and add it to the ISO tree `tree`, before
/// `grub-mkrescue` packs it.
pub(crate) fn stage_sshd3(root: &Path, tree: &Path) -> bool {
    let Some(elf) = crate::build::build_user_sshd(root) else {
        return false;
    };
    if let Err(e) = std::fs::copy(&elf, tree.join("boot/sshd3.elf")) {
        eprintln!("xtask sshd3: cannot stage {}: {e}", elf.display());
        return false;
    }
    let cfg_path = tree.join("boot/grub/grub.cfg");
    let cfg = match std::fs::read_to_string(&cfg_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("xtask sshd3: cannot read {}: {e}", cfg_path.display());
            return false;
        }
    };
    let Some(patched) = sshd3_grub_config(&cfg) else {
        eprintln!("xtask sshd3: the base grub.cfg has no default boot insertion point");
        return false;
    };
    if let Err(e) = std::fs::write(&cfg_path, patched) {
        eprintln!("xtask sshd3: cannot write {}: {e}", cfg_path.display());
        return false;
    }
    true
}

/// Build the ring-3 service ISO beside the lane's ordinary one. Returns the ISO
/// **inside** `target/iso-root` (the container's `/iso` bind mount).
pub(crate) fn build_sshd3_iso(root: &Path) -> Option<PathBuf> {
    let base = root.join("target/iso-root");
    let tree = root.join("target/iso-root-sshd3");
    let _ = std::fs::remove_dir_all(&tree);
    copy_tree(&base, &tree)
        .map_err(|e| eprintln!("xtask sshd3: cannot copy the ISO tree: {e}"))
        .ok()?;
    // The copied tree carries the lane's own image; it must not be packed into
    // the service image (it is tens of MB and would mask a missing config).
    let _ = std::fs::remove_file(tree.join("os.iso"));
    // Exclude disk images and security-sensitive files that should not be in the ISO.
    // These are the same exclusions as the regular os.iso build.
    for excluded in [
        "sshd-server.img",
        "sshd-client.img",
        FILES_DISK,
        "disk.img",
        "target.img",
        "disk-ahci.img",
        "interop_key",
        "interop_key.pub",
    ] {
        let _ = std::fs::remove_file(tree.join(excluded));
    }
    if !stage_sshd3(root, &tree) {
        return None;
    }
    if !crate::sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &format!("{}:/work", tree.display()),
            TOOLS_IMAGE,
            "grub-mkrescue",
            "-o",
            "/work/os3.iso",
            "/work",
        ],
    ) {
        return None;
    }
    let built = tree.join("os3.iso");
    let dest = base.join("sshd3.iso");
    std::fs::copy(&built, &dest)
        .map_err(|e| eprintln!("xtask sshd3: cannot publish {}: {e}", dest.display()))
        .ok()?;
    println!(
        "xtask sshd3: {} ({} B)",
        dest.display(),
        dest.metadata().map(|m| m.len()).unwrap_or(0)
    );
    Some(dest)
}

/// Connect to the server through the container loopback, read its banner and
/// require [`SSHD_BANNER`]: a bare listener would not answer. Waits until the VM's serial
/// shows `SSHD_LISTEN_OK` (bounded by [`SSHD_BOOT_TIMEOUT`]).
pub(crate) fn run_banner_probe(container: &str, serial: &Path) -> bool {
    if !wait_for_file_markers(
        serial,
        &["SSHD_LISTEN_OK"],
        Instant::now() + SSHD_BOOT_TIMEOUT,
    ) {
        eprintln!(
            "smoke-ssh: FAIL — the sshd never printed SSHD_LISTEN_OK \
             within {SSHD_BOOT_TIMEOUT:?}"
        );
        return false;
    }
    // 23 bytes = the whole banner; `head -c` loops until it has them, so a
    // banner split across TCP segments still yields the full line.
    let script = format!(
        "timeout 10 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{SSHD_HOST_PORT}; \
         head -c {} <&3'",
        SSHD_BANNER.len()
    );
    let out = Command::new("docker")
        .args(["exec", container, "sh", "-c", &script])
        .output();
    match out {
        Ok(output) => {
            for line in String::from_utf8_lossy(&output.stderr).lines() {
                eprintln!("smoke-ssh|banner| {line}");
            }
            if output.stdout.as_slice() == SSHD_BANNER {
                println!(
                    "smoke-ssh: banner PASS — the listener on :{SSHD_HOST_PORT} answered \
                     with its SSH banner"
                );
                true
            } else {
                eprintln!(
                    "smoke-ssh: FAIL — the listener's banner was {:?}, expected {:?}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(SSHD_BANNER)
                );
                false
            }
        }
        Err(e) => {
            eprintln!("smoke-ssh: FAIL — cannot run the banner probe: {e}");
            false
        }
    }
}

/// Whole sessions with the real OpenSSH client. An authorized `exec` must round-trip, a key that is not in
/// `/AUTH.KEY` must be refused, and a second authorized session must still
/// work afterwards (the service re-opens its listener per connection).
pub(crate) fn run_sessions(container: &str, serial: &Path) -> bool {
    let port = SSHD_HOST_PORT.to_string();
    if !run_openssh_interop(container, &port) {
        eprintln!("smoke-ssh: FAIL — first OpenSSH session failed");
        return false;
    }
    if !run_wrong_key(container, &port) {
        return false;
    }
    if !run_openssh_interop(container, &port) {
        eprintln!("smoke-ssh: FAIL — the sshd did not serve after a refused key");
        return false;
    }
    // Connect and hang up at once, repeatedly: each one can end before the
    // service accepts it, and none may leave it without a listener. Spaced out
    // so the service is listening again for most of them.
    let before = drops_seen(serial);
    let drops = format!(
        "timeout 30 bash -c 'for i in $(seq {DROPS}); do \
         (exec 3<>/dev/tcp/127.0.0.1/{port}) 2>/dev/null; sleep 0.3; done; true'"
    );
    let dropped = Command::new("docker")
        .args(["exec", container, "sh", "-c", &drops])
        .status();
    if !dropped.is_ok_and(|status| status.success()) {
        eprintln!("smoke-ssh: FAIL — the connect-and-drop burst did not run");
        return false;
    }
    let seen = drops_seen(serial).saturating_sub(before);
    if seen < DROPS_SEEN_MIN {
        eprintln!(
            "smoke-ssh: FAIL — only {seen} of {DROPS} dropped connections reached the \
             ring-3 sshd (need {DROPS_SEEN_MIN})"
        );
        return false;
    }
    if !run_openssh_interop(container, &port) {
        eprintln!("smoke-ssh: FAIL — the sshd went deaf after dropped connections");
        return false;
    }
    if !run_failure_banner(container, &port)
        || !run_no_gap(container, &port)
        || !run_two_at_once(container, &port, serial)
    {
        return false;
    }
    println!(
        "smoke-ssh: sessions PASS — three OpenSSH sessions, unauthorized key refused, \
         {seen} dropped connections survived"
    );
    true
}

/// The port always listens: right after a bare connection, and right after a
/// session, the first try of a client is served. So is one that comes while
/// another connection says nothing, and before that one ends.
fn run_no_gap(container: &str, port: &str) -> bool {
    let bare = |script: &str| {
        let script = format!("timeout 20 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}; {script}'");
        let mut command = Command::new("docker");
        command.args(["exec", container, "sh", "-c", &script]);
        command
    };
    let served = |when: &str| {
        let out = docker_ssh_command(container, port, INTEROP_COMMAND).output();
        let ok = out.as_ref().is_ok_and(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains(INTEROP_TOKEN)
        });
        if !ok {
            eprintln!("smoke-ssh: FAIL — the first try {when} was not served: {out:?}");
        }
        ok
    };
    for _ in 0..5 {
        let probed = bare("true").status().is_ok_and(|status| status.success());
        if !probed || !served("after a bare connection") || !served("after a session") {
            return false;
        }
    }
    // Less than the service waits for a banner (10 s).
    let Ok(mut silent) = bare("sleep 8").spawn() else {
        return false;
    };
    std::thread::sleep(Duration::from_secs(1));
    let beside = served("beside a silent connection");
    let still_there = matches!(silent.try_wait(), Ok(None));
    let hung_up = silent.wait().is_ok_and(|status| status.success());
    if !still_there || !hung_up {
        eprintln!("smoke-ssh: FAIL — a client had to wait for a silent connection to end");
        return false;
    }
    if beside {
        println!("smoke-ssh: no gap PASS — ten first tries served, and one beside a silent peer");
    }
    beside
}

/// The control socket of the first of two OpenSSH clients, in the container.
const FIRST_SESSION: &str = "/tmp/first_session";
/// What the first session says after the second one ended.
const FIRST_TOKEN: &str = "FIRST_SESSION_OK";
/// Budget for the first session to sign in. The service waits 10 s for its command.
const FIRST_SESSION_TIMEOUT: Duration = Duration::from_secs(20);

/// Two sessions of OpenSSH at once (issue #63): the first signs in and stays, the
/// second runs a command from beginning to end, and then the first runs its own on
/// the connection that it had all the time.
fn run_two_at_once(container: &str, port: &str, serial: &Path) -> bool {
    let accepted = || {
        let text = std::fs::read_to_string(serial).unwrap_or_default();
        text.matches("SSHD_ACCEPT_OK").count()
    };
    let first = |options: &[&str], command: &[&str]| {
        let options = [&["-S", FIRST_SESSION], options].concat();
        docker_ssh(container, port, INTEROP_KEY_CONTAINER, &options, command)
    };
    let before = accepted();
    let mut master = match first(&["-M", "-N"], &[]).spawn() {
        Ok(master) => master,
        Err(e) => {
            eprintln!("smoke-ssh: cannot run the first of two sessions: {e}");
            return false;
        }
    };
    // It answers once it has signed in.
    let signed_in = || {
        let check = first(&["-O", "check"], &[]).output();
        check.is_ok_and(|out| out.status.success())
    };
    let deadline = Instant::now() + FIRST_SESSION_TIMEOUT;
    let mut result = Err("the first session did not sign in");
    while Instant::now() < deadline && matches!(master.try_wait(), Ok(None)) {
        if signed_in() {
            result = Ok(());
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let result = result.and_then(|()| {
        let second = docker_ssh_command(container, port, INTEROP_COMMAND).output();
        let served = second.is_ok_and(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains(INTEROP_TOKEN)
        });
        if !served {
            return Err("the second session was not served beside the first");
        }
        if !signed_in() {
            return Err("the first session ended during the second");
        }
        let out = first(&[], &["echo", FIRST_TOKEN]).output();
        if !out.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(FIRST_TOKEN)) {
            return Err("the first session could not run its command after the second");
        }
        // Without the first connection ssh makes a new one, which proves nothing.
        if accepted() != before + 2 {
            return Err("the two sessions were not exactly two connections");
        }
        Ok(())
    });
    if result.is_err() {
        // `docker exec` does not pass a kill on, and the container ends it anyway.
        let _ = first(&["-O", "exit"], &[]).output();
        let _ = master.kill();
    }
    // The service ends the connection after its one command.
    let _ = master.wait();
    match result {
        Ok(()) => {
            println!("smoke-ssh: two at once PASS — the second session ended before the first");
            true
        }
        Err(why) => {
            eprintln!("smoke-ssh: FAIL — {why}");
            false
        }
    }
}

/// Hang up in the middle of a handshake, then require that the next client is
/// told: on a machine without a serial port that is how a failure is seen.
fn run_failure_banner(container: &str, port: &str) -> bool {
    let hang_up = format!("timeout 10 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}; sleep 1'");
    for _ in 0..3 {
        let dropped = Command::new("docker")
            .args(["exec", container, "sh", "-c", &hang_up])
            .status();
        std::thread::sleep(Duration::from_secs(1));
        let out = docker_ssh_command(container, port, INTEROP_COMMAND).output();
        if let (Ok(status), Ok(out)) = (dropped, out)
            && status.success()
            && String::from_utf8_lossy(&out.stderr).contains("previous session: protocol error")
        {
            println!("smoke-ssh: failure banner PASS — the next client was told");
            return true;
        }
    }
    eprintln!("smoke-ssh: FAIL — no client was told why the previous session ended");
    false
}

/// The remote commands the sshd must run, besides `screenshot` and
/// `reboot` (their own probes): command, text its output must hold, exit status.
const REMOTE_COMMANDS: [(&str, &str, i32); 20] = [
    ("echo ring3", "ring3", 0),
    // The last line of the list: the whole text arrived, not 256 bytes of it.
    ("sh help", "run a builtin over ssh", 0),
    ("about", "from-scratch Rust OS", 0),
    ("uptime", "ticks @", 0),
    ("meminfo", "frames free", 0),
    ("sh netinfo", "netinfo: 10.0.2.15", 0),
    ("ping 10.0.2.2", "ping: reply from 10.0.2.2", 0),
    // Nobody owns this address. It can only end if the clock runs in the call.
    ("sh ping 10.0.2.77", "ping: no reply (timeout)", 1),
    ("ping nobody", "usage: ping <a.b.c.d>", 2),
    ("resolve github.com", "github.com -> ", 0),
    ("disks", "ide0", 0),
    ("fan", "target ", 0),
    ("logstatus", "log: enabled=", 0),
    ("usbdebug", " cursor=", 0),
    ("kbdtest", "usb: avail=", 0),
    ("showcase", "showcase ok", 0),
    ("sh", "usage: sh <command>", 2),
    // Keyboard-bound, and writing to disks: refused, never run.
    ("sh tui", "not runnable over ssh", 2),
    ("sh install ide0 yes", "not runnable over ssh", 2),
    ("nonsense", "sshd: unknown command", 127),
];

/// Run `command` through the real OpenSSH client: what it gave, and the attempts it
/// took. `None` after one line when ssh cannot run.
fn remote_output(container: &str, serial: &Path, command: &str) -> Option<(Output, usize)> {
    let port = SSHD_HOST_PORT.to_string();
    let requests = || {
        std::fs::read_to_string(serial)
            .unwrap_or_default()
            .matches("sshd: exec request:")
            .count()
    };
    let mut attempt = 0;
    loop {
        attempt += 1;
        let before = requests();
        let out = match docker_ssh_command(container, &port, command).output() {
            Ok(out) => out,
            Err(e) => {
                eprintln!("smoke-ssh: cannot run ssh: {e}");
                return None;
            }
        };
        // 255 is ssh's own failure. Retry it only if the command never
        // started (more connections came than can wait): a drop after that
        // point is a server bug.
        if out.status.code() == Some(255) && attempt < 3 {
            std::thread::sleep(Duration::from_secs(1));
            if requests() == before {
                continue;
            }
        }
        return Some((out, attempt));
    }
}

/// Run every command of [`REMOTE_COMMANDS`] through the real OpenSSH client.
fn run_remote_commands(container: &str, serial: &Path) -> bool {
    for (command, expect, status) in REMOTE_COMMANDS {
        let Some((out, attempt)) = remote_output(container, serial, command) else {
            return false;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        if out.status.code() != Some(status) || !text.contains(expect) {
            eprintln!(
                "smoke-ssh: FAIL — `{command}` exited {:?}, wanted {status} and \
                 {expect:?}: {text}{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            );
            return false;
        }
        println!("smoke-ssh: `{command}` PASS (exit {status}, attempt {attempt})");
    }
    true
}

/// The server's second disk, in `target/iso-root`.
const FILES_DISK: &str = "sshd-files.img";

/// What the server's files partition holds. `/HOST.BIN` is a decoy with no key in
/// it: a file of the volume, outside `/remote`, that no session may read.
const SERVER_FILES: [(&str, Option<&[u8]>); 5] = [
    ("/remote", None),
    ("/remote/HELLO.TXT", Some(b"hello from /remote\n")),
    ("/remote/SUB", None),
    ("/remote/SUB/INSIDE.TXT", Some(b"inside SUB\n")),
    ("/HOST.BIN", Some(b"outside /remote\n")),
];

/// `ls` and `cat` on [`SERVER_FILES`]: command, its exact stdout, a line of its
/// stderr, exit status. The messages are those of
/// `kernel/src/userland/remote_files.rs`. A path starts with `/`, which is
/// `/remote` itself; a relative one names nothing.
const FILE_COMMANDS: [(&str, &str, &str, i32); 8] = [
    // `disks` and `logstatus` ran before this, and keep their answers here.
    ("ls", "HELLO.TXT\nSUB/\nDISKS.TXT\nLOGSTATUS.TXT\n", "", 0),
    ("ls /SUB", "INSIDE.TXT\n", "", 0),
    ("cat /HELLO.TXT", "hello from /remote\n", "", 0),
    ("cat /SUB/INSIDE.TXT", "inside SUB\n", "", 0),
    ("cat /SUB", "", "cat: /SUB: is a directory", 1),
    (
        "cat HELLO.TXT",
        "",
        "cat: HELLO.TXT: no such file or directory (/ is the folder /remote)",
        1,
    ),
    (
        "cat /HOST.BIN",
        "",
        "cat: /HOST.BIN: no such file or directory (/ is the folder /remote)",
        1,
    ),
    (
        "cat /../HOST.BIN",
        "",
        "cat: /../HOST.BIN: no such file or directory (/ is the folder /remote)",
        1,
    ),
];

/// Run every command of [`FILE_COMMANDS`] through the real OpenSSH client.
fn run_file_commands(container: &str, serial: &Path) -> bool {
    for (command, stdout, message, status) in FILE_COMMANDS {
        let Some((out, _)) = remote_output(container, serial, command) else {
            return false;
        };
        let stderr = String::from_utf8_lossy(&out.stderr);
        // ssh writes lines of its own there, so one has to be the message.
        let told = message.is_empty() || stderr.lines().any(|line| line == message);
        if out.status.code() != Some(status) || out.stdout != stdout.as_bytes() || !told {
            eprintln!(
                "smoke-ssh: FAIL — `{command}` exited {:?} with stdout {:?} and stderr \
                 {stderr:?}; wanted {status}, {stdout:?} and {message:?}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout)
            );
            return false;
        }
        println!("smoke-ssh: {command} OK");
    }
    true
}

/// Dropped connections in the server's log: ended before the accept, which the
/// kernel says, or accepted and closed before a banner, which the service says.
fn drops_seen(serial: &Path) -> usize {
    let text = std::fs::read_to_string(serial).unwrap_or_default();
    text.matches("sock: peer gone before accept").count()
        + text
            .matches("sshd: session dropped: connection closed before the client banner")
            .count()
}

/// Offer a freshly generated key the volume does not authorize. Only an
/// explicit `Permission denied` counts: a dropped or refused connection is not
/// an authentication verdict, so it is retried until the deadline and fails.
pub(crate) fn run_wrong_key(container: &str, port: &str) -> bool {
    let keygen = Command::new("docker")
        .args(["exec", container, "sh", "-c"])
        .arg(format!(
            "rm -f {WRONG_KEY_CONTAINER} {WRONG_KEY_CONTAINER}.pub && \
             ssh-keygen -q -t ed25519 -N '' -f {WRONG_KEY_CONTAINER}"
        ))
        .status();
    if !keygen.is_ok_and(|status| status.success()) {
        eprintln!("smoke-ssh: FAIL — cannot generate the unauthorized key");
        return false;
    }
    let deadline = Instant::now() + SSH_INTEROP_TIMEOUT;
    loop {
        let out = match docker_ssh_command_with_key(
            container,
            port,
            INTEROP_COMMAND,
            WRONG_KEY_CONTAINER,
        )
        .output()
        {
            Ok(out) => out,
            Err(e) => {
                eprintln!("smoke-ssh: cannot run the wrong-key ssh in {container}: {e}");
                return false;
            }
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        for line in stdout.lines().chain(stderr.lines()) {
            println!("smoke-ssh|wrong-key| {line}");
        }
        if out.status.success() || stdout.contains(INTEROP_TOKEN) {
            eprintln!("smoke-ssh: FAIL — the sshd ACCEPTED an unauthorized key");
            return false;
        }
        if stderr.contains("Permission denied (publickey") {
            return true;
        }
        if Instant::now() >= deadline {
            eprintln!("smoke-ssh: FAIL — no auth verdict for the unauthorized key");
            return false;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The client VM's chain: its normal boot still resolves GitHub
/// (DNS_OK, SSH_KEX_OK), then the S5 leg prints SSHD_OK after auth and
/// SSHD_EXEC_OK after the exec output came back.
pub(crate) const SSH_CLIENT_MARKERS: [&str; 4] =
    ["DNS_OK", "SSH_KEX_OK", "SSHD_OK", "SSHD_EXEC_OK"];
/// The server VM's chain, printed by the ring-3 service itself and asserted
/// from its serial file: listen → a TCP handshake → negotiation → VM2's
/// session → a session of the **real OpenSSH** (`SSHD_INTEROP_OK` is keyed by
/// the authenticated user, so the kernel's own client cannot mint it).
pub(crate) const SSH_SERVER_MARKERS: [&str; 5] = [
    "SSHD_LISTEN_OK",
    "SSHD_ACCEPT_OK",
    "SSHD_KEXINIT_OK",
    "SSHD_SESSION_OK",
    "SSHD_INTEROP_OK",
];

/// The server's port in the guest, `LISTEN_PORT` of the kernel and `user/sshd`.
pub(crate) const SSHD_GUEST_PORT: u16 = 22;

/// Where QEMU publishes it on the container's loopback, `SSHD_PROBE_PORT` of the
/// kernel's client.
pub(crate) const SSHD_HOST_PORT: u16 = 2223;

/// The server's banner, sent before its KEXINIT.
pub(crate) const SSHD_BANNER: &[u8] = b"SSH-2.0-reemplazo_0.1\r\n";

/// Output that proves an SSH-lane VM ran installer work. The lane's
/// volumes are ordinary key volumes, so none of these strings is legitimate in
/// either serial stream. `NETINST_OK` precedes `INST_OK` because the former
/// contains the latter; reporting the more specific marker keeps failures
/// actionable. Network markers (`E1000_OK`, `NET_OK`, `PING_OK`,
/// `DHCP_OK`, `DNS_OK`, `TCP_OK`, `TLS_OK`, `HTTP_OK`, and
/// `AHCI_OK`) are intentionally absent: they are valid in
/// this lane and must never be rejected.
pub(crate) const SSH_FORBIDDEN_SERIAL_MARKERS: [&str; 6] = [
    "BLK_OK",
    "FAT_OK",
    "FS_WRITE_OK",
    "FS_TREE_OK",
    "NETINST_OK",
    "INST_OK",
];

/// Return the first forbidden installer string in one captured serial
/// stream. Both the lane and its hostile-input tests call this exact predicate,
/// so the tests cannot pass against a different rule from the live assertion.
pub(crate) fn forbidden_ssh_serial_marker(serial: &str) -> Option<&'static str> {
    SSH_FORBIDDEN_SERIAL_MARKERS
        .iter()
        .copied()
        .find(|marker| serial.contains(marker))
}

/// Budget for the whole two-VM exchange (both boots + KEX + auth +
/// exec). The client's own boot chain (GitHub TLS/ssh) is the bulk.
pub(crate) const SSH_SMOKE_TIMEOUT: Duration = Duration::from_secs(90);
/// The OpenSSH interop phase's own budget: it starts only after VM2's
/// chain finished, and retries `ssh` while the server is still closing
/// session 1 / opening its second accept window.
pub(crate) const SSH_INTEROP_TIMEOUT: Duration = Duration::from_secs(60);
/// Budget for the server VM to boot and print `SSHD_LISTEN_OK` (seconds; it
/// also covers a cold tools image).
pub(crate) const SSHD_BOOT_TIMEOUT: Duration = Duration::from_secs(60);
/// The per-run interop key file: host path `<iso>/interop_key`,
/// container path [`INTEROP_KEY_CONTAINER`] — one `ssh-keygen` keypair
/// shared by `/CLIENT.BIN`, `/AUTH.KEY` and this file.
pub(crate) const INTEROP_KEY_FILE: &str = "interop_key";
/// Where the tools container sees [`INTEROP_KEY_FILE`] (the bind mount
/// at `/iso`).
pub(crate) const INTEROP_KEY_CONTAINER: &str = "/iso/interop_key";
/// Connections opened and dropped at once against the ring-3 service.
const DROPS: usize = 20;
/// How many of them must show up in the server's log.
const DROPS_SEEN_MIN: usize = 5;
/// Hard limit on one `ssh` run (seconds). `ConnectTimeout` stops at the key
/// exchange, so a server that goes silent later would hang the lane. The
/// longest command, `showcase`, takes about 24 s.
const SSH_RUN_TIMEOUT_SECS: &str = "60";
/// A key generated inside the container for the refusal proof; it never
/// touches the bind mount.
const WRONG_KEY_CONTAINER: &str = "/tmp/wrong_key";
/// The exec command the interop client runs — its echoed output is the
/// assertion token.
pub(crate) const INTEROP_COMMAND: &str = "echo INTEROP_OK";
/// The token the remote `echo` must produce back on the client's
/// stdout.
pub(crate) const INTEROP_TOKEN: &str = "INTEROP_OK";
/// Packet 46: the one-shot PPM port the server VM publishes beside :22.
pub(crate) const SHOT_PORT: u16 = 2226;
/// Budget for arming the screenshot exec (the sshd may still be closing the
/// previous session or opening its next window).
pub(crate) const SSH_SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(60);
/// Budget for the whole :2226 fetch. The reader runs under the container's
/// `timeout`, so a stalled kernel-side write fails the phase loudly instead
/// of hanging the lane (the operator-measured 48-minute hang).
pub(crate) const SSH_FETCH_TIMEOUT_SECS: u64 = 90;
/// Budget for the reboot verdict: the guest serial lines and the `-no-reboot`
/// QEMU exit must both be observed inside it (packet 46 §2 increment 5).
pub(crate) const SSH_REBOOT_TIMEOUT: Duration = Duration::from_secs(10);
/// The server serial lines a remote reboot must produce, in order. The
/// second is `power::reboot`'s own first line (the 8042 reset path), so the
/// command is proven to have reached the self-reset rather than a stub.
pub(crate) const SSH_REBOOT_SERIAL: [&str; 2] = [
    "sshd: reboot requested over ssh",
    "power: reboot via the 8042 reset line",
];

/// One ed25519 keypair for the harness, from **one** `ssh-keygen`
/// invocation: the OpenSSH private-key file (`<iso>/interop_key`,
/// read by the real `ssh` of the interop phase), VM2's `/CLIENT.BIN`
/// seed, and the `/AUTH.KEY` line VM1 compares against all carry the
/// same key; only VM1's host-key seed still comes from
/// `/dev/urandom`. `ed25519-dalek` is xtask-only (review in
/// `xtask/Cargo.toml`).
///
/// The OpenSSH file is parsed here (not converted with another tool)
/// because its `openssh-key-v1` private section is exactly the module
/// layout of `keyfile::module_config`: a 64-byte block of
/// `seed ‖ pub`. Three independent checks must agree before anything
/// is written — the file's own public half, the seed's
/// `ed25519-dalek` derivation, and the `.pub` line ssh-keygen wrote —
/// so a parser bug fails loudly at generation time instead of looking
/// like an auth failure later.
pub(crate) fn generate_ssh_smoke_keys(
    iso_dir: &Path,
    client_seed: &mut [u8; 32],
    server_seed: &mut [u8; 32],
    authorized: &mut Vec<u8>,
) -> std::io::Result<()> {
    use ed25519_dalek::SigningKey;
    use std::io::{Error, Read};

    let key_path = iso_dir.join(INTEROP_KEY_FILE);
    let pub_path = format!("{}.pub", key_path.display());
    // ssh-keygen refuses to overwrite; the previous run's key is
    // dead the moment this one exists.
    let _ = std::fs::remove_file(&key_path);
    let _ = std::fs::remove_file(&pub_path);
    let status = Command::new("ssh-keygen")
        .args([
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "reemplazo-smoke",
            "-f",
        ])
        .arg(&key_path)
        .status()?;
    if !status.success() {
        return Err(Error::other("ssh-keygen could not write the interop key"));
    }

    let (seed, public) = parse_openssh_ed25519(&std::fs::read(&key_path)?)?;

    // Cross-check 1: the seed must derive the public key it ships
    // with (this is the same math the kernel client and sshd do).
    if SigningKey::from_bytes(&seed).verifying_key().to_bytes() != public {
        return Err(Error::other(
            "interop key: seed does not derive the bundled public key",
        ));
    }
    // Cross-check 2: the `.pub` line must carry the same key blob.
    let pub_text = std::fs::read_to_string(&pub_path)?;
    let mut parts = pub_text.split_whitespace();
    let (alg, b64) = match (parts.next(), parts.next()) {
        (Some(alg), Some(b64)) => (alg, b64),
        _ => return Err(Error::other("interop key: malformed .pub line")),
    };
    if alg != "ssh-ed25519" {
        return Err(Error::other("interop key: .pub line is not ssh-ed25519"));
    }
    let mut blob = [0u8; ssh_wire::ED25519_KEY_BLOB_LEN];
    let m = ssh_wire::base64_decode(b64.as_bytes(), &mut blob)
        .ok_or_else(|| Error::other("interop key: .pub line is not base64"))?;
    let from_pub_line =
        ssh_wire::parse_ed25519_key_blob(&blob[..m]).map_err(|_| Error::other("interop key"))?;
    if from_pub_line != public {
        return Err(Error::other(
            "interop key: .pub line and private key disagree",
        ));
    }

    client_seed.copy_from_slice(&seed);

    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    server_seed.copy_from_slice(&bytes);
    bytes.fill(0);

    // The authorized-keys line from the same public half.
    let n = ssh_wire::ed25519_key_blob(&public, &mut blob)
        .ok_or_else(|| Error::other("key blob does not fit"))?;
    let mut b64 = [0u8; 96];
    let m = ssh_wire::base64_encode(&blob[..n], true, &mut b64)
        .ok_or_else(|| Error::other("base64 does not fit"))?;
    authorized.clear();
    authorized.extend_from_slice(b"ssh-ed25519 ");
    authorized.extend_from_slice(&b64[..m]);
    authorized.extend_from_slice(b" reemplazo-smoke\n");
    Ok(())
}

/// Parse an unencrypted `openssh-key-v1` ed25519 private key (what
/// `ssh-keygen -t ed25519 -N ''` writes) into `(seed, public)`.
///
/// Layout (PROTOCOL.key + sshkey.c, verified against a live
/// ssh-keygen file): magic, `ciphername = none`, `kdfname = none`,
/// empty KDF options, `nkeys = 1`, the public section
/// `string "ssh-ed25519" ‖ string <32>`, then the private section:
/// two equal `checkint` words, `string "ssh-ed25519"`, `string <32>`
/// (the public key again), `string <64>` (`seed ‖ pub`), the comment
/// string, and `1,2,3,…` padding to an 8-byte boundary. Fail-closed:
/// every one of those is checked, trailing bytes are refused, and the
/// key bytes themselves never reach an error message.
pub(crate) fn parse_openssh_ed25519(file: &[u8]) -> std::io::Result<([u8; 32], [u8; 32])> {
    use std::io::{Error, ErrorKind};

    fn bad(msg: &'static str) -> Error {
        Error::new(ErrorKind::InvalidData, msg)
    }
    fn take<'a>(buf: &'a [u8], at: &mut usize, n: usize) -> std::io::Result<&'a [u8]> {
        let end = at
            .checked_add(n)
            .ok_or_else(|| bad("key offset overflow"))?;
        let slice = buf.get(*at..end).ok_or_else(|| bad("key file truncated"))?;
        *at = end;
        Ok(slice)
    }
    fn word(buf: &[u8], at: &mut usize) -> std::io::Result<u32> {
        let s = take(buf, at, 4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn field<'a>(buf: &'a [u8], at: &mut usize) -> std::io::Result<&'a [u8]> {
        let n = usize::try_from(word(buf, at)?).map_err(|_| bad("key field length"))?;
        take(buf, at, n)
    }

    // The PEM armor: take the base64 between the BEGIN/END lines and
    // drop interior whitespace (the strict decoder allows it only at
    // the ends).
    let text = std::str::from_utf8(file).map_err(|_| bad("key file is not PEM text"))?;
    let begin = "-----BEGIN OPENSSH PRIVATE KEY-----";
    let end = "-----END OPENSSH PRIVATE KEY-----";
    let body = text
        .split_once(begin)
        .and_then(|(_, rest)| rest.split_once(end))
        .map(|(body, _)| body)
        .ok_or_else(|| bad("key file has no OPENSSH PRIVATE KEY armor"))?;
    let mut b64 = String::with_capacity(body.len());
    for c in body.chars() {
        if !c.is_whitespace() {
            b64.push(c);
        }
    }
    let mut raw = [0u8; 512];
    let n = ssh_wire::base64_decode(b64.as_bytes(), &mut raw)
        .ok_or_else(|| bad("key body is not base64"))?;
    let key = &raw[..n];

    const MAGIC: &[u8] = b"openssh-key-v1\0";
    let mut at = 0usize;
    if take(key, &mut at, MAGIC.len())? != MAGIC {
        return Err(bad("key body is not openssh-key-v1"));
    }
    if field(key, &mut at)? != b"none" {
        return Err(bad("interop key is encrypted (want none cipher)"));
    }
    if field(key, &mut at)? != b"none" {
        return Err(bad("interop key uses a KDF (want none)"));
    }
    let _kdf_options = field(key, &mut at)?;
    if word(key, &mut at)? != 1 {
        return Err(bad("interop key must hold exactly one key"));
    }

    // The public section: `string "ssh-ed25519" ‖ string <32>`.
    let public_section = field(key, &mut at)?;
    let public = ssh_wire::parse_ed25519_key_blob(public_section)
        .map_err(|_| bad("interop key public section is malformed"))?;

    // The private section.
    let priv_section = field(key, &mut at)?;
    let mut p = 0usize;
    let check1 = word(priv_section, &mut p)?;
    let check2 = word(priv_section, &mut p)?;
    if check1 != check2 {
        return Err(bad("interop key checkints differ (corrupt key)"));
    }
    if field(priv_section, &mut p)? != b"ssh-ed25519" {
        return Err(bad("interop key private section is not ed25519"));
    }
    let section_public = field(priv_section, &mut p)?;
    if section_public != public {
        return Err(bad("interop key public halves disagree"));
    }
    let block = field(priv_section, &mut p)?;
    let block: [u8; 64] = block
        .try_into()
        .map_err(|_| bad("private block is not 64 bytes"))?;
    let _comment = field(priv_section, &mut p)?;
    // Trailing padding: 1,2,3,… to the 8-byte boundary.
    let mut pad = 1u8;
    while p < priv_section.len() {
        if priv_section[p] != pad {
            return Err(bad("interop key padding is wrong"));
        }
        pad = pad.wrapping_add(1);
        p += 1;
    }
    if at != key.len() {
        return Err(bad("trailing bytes after the openssh key"));
    }

    // `seed ‖ pub` — the same split `keyfile::module_config` makes of
    // the hardware `sshd` module.
    let seed: [u8; 32] = block[..32]
        .try_into()
        .map_err(|_| bad("seed half is not 32 bytes"))?;
    let block_public: [u8; 32] = block[32..]
        .try_into()
        .map_err(|_| bad("public half is not 32 bytes"))?;
    if block_public != public {
        return Err(bad("private block's public half disagrees"));
    }
    Ok((seed, public))
}

/// Packet 46 increment 5: the third connection — `ssh screenshot` arms the
/// one-shot port for this authenticated peer, the PPM is fetched off the raw
/// port inside the container's namespace, and the bytes are validated on the
/// host (never an HMP screendump).
pub(crate) fn run_screenshot_probe(
    container: &str,
    iso_dir: &Path,
    ssh_port: &str,
    shot_port: u16,
) -> bool {
    let deadline = Instant::now() + SSH_SCREENSHOT_TIMEOUT;
    let mut armed = false;
    while Instant::now() < deadline {
        match docker_ssh_command(container, ssh_port, "screenshot").output() {
            Ok(output) => {
                let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&output.stderr));
                for line in text.lines() {
                    println!("smoke-ssh|screenshot| {line}");
                }
                if output.status.success() && text.contains("screenshot: armed") {
                    armed = true;
                    break;
                }
                if text.contains("Permission denied") {
                    eprintln!(
                        "smoke-ssh: FAIL — OpenSSH got a publickey verdict for the screenshot exec"
                    );
                    return false;
                }
            }
            Err(e) => {
                eprintln!("smoke-ssh: cannot run the screenshot ssh: {e}");
                return false;
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    if !armed {
        eprintln!("smoke-ssh: FAIL — the screenshot exec never armed :{shot_port}");
        return false;
    }

    // A dump left by an earlier phase must not pass for this one.
    let _ = std::fs::remove_file(iso_dir.join("smoke-ssh-shot.ppm"));
    let script =
        format!("exec 3<>/dev/tcp/127.0.0.1/{shot_port}; cat <&3 > /iso/smoke-ssh-shot.ppm");
    // The reader is bounded: without `timeout` a stalled kernel-side stream
    // blocks `cat` forever (the operator-measured hang). A partial file then
    // fails the length check below loudly.
    let timeout = SSH_FETCH_TIMEOUT_SECS.to_string();
    match Command::new("docker")
        .args([
            "exec", container, "timeout", &timeout, "bash", "-c", &script,
        ])
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!(
                "smoke-ssh: FAIL — the PPM fetch exited {status} (timeout {SSH_FETCH_TIMEOUT_SECS} s)"
            );
            return false;
        }
        Err(e) => {
            eprintln!("smoke-ssh: FAIL — cannot run the PPM fetch: {e}");
            return false;
        }
    }
    let path = iso_dir.join("smoke-ssh-shot.ppm");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("smoke-ssh: FAIL — cannot read {}: {e}", path.display());
            return false;
        }
    };
    match validate_shot_dump(&bytes) {
        Ok((width, height)) => {
            println!(
                "smoke-ssh: screenshot PASS — {width}x{height} P6, {} bytes over :{shot_port}",
                bytes.len()
            );
            true
        }
        Err(e) => {
            eprintln!("smoke-ssh: FAIL — {e}");
            false
        }
    }
}

/// Header and size validation for one fetched P6 dump: the exact
/// `P6\n<w> <h>\n255\n` header and `len == header + w*h*3` (3 bytes per
/// pixel, not the 4-byte framebuffer element). Host-tested with fixtures.
pub(crate) fn validate_shot_dump(bytes: &[u8]) -> Result<(usize, usize), String> {
    let frame = crate::wmtest::Ppm::parse(bytes)
        .map_err(|e| format!("the fetched screenshot is not a P6 PPM: {e}"))?;
    let header = format!("P6\n{} {}\n255\n", frame.width, frame.height);
    if !bytes.starts_with(header.as_bytes()) {
        return Err("the screenshot header is not `P6\\n<w> <h>\\n255\\n`".into());
    }
    let expected = header.len() + frame.width * frame.height * 3;
    if bytes.len() != expected {
        return Err(format!(
            "screenshot length {} != header + w*h*3 ({expected})",
            bytes.len()
        ));
    }
    Ok((frame.width, frame.height))
}

/// Packet 46 increment 5: the remote `reboot`. The client must end by itself with
/// status 0, which it only gets if the service closed the session before the machine
/// went (issue #63). The exec must reach `power::reboot` (both serial lines), and `-no-reboot` must end the server
/// QEMU process within [`SSH_REBOOT_TIMEOUT`]. It never installs: the command
/// path in `sshd/exec.rs` only calls `crate::power::reboot`.
pub(crate) fn run_reboot_probe(
    container: &str,
    server_log: &Path,
    ssh_port: &str,
    disk: &str,
) -> bool {
    let begun = Instant::now();
    match docker_ssh_command(container, ssh_port, "reboot").output() {
        Ok(output) => {
            let took = begun.elapsed();
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            for line in text.lines() {
                println!("smoke-ssh|reboot| {line}");
            }
            if text.contains("Permission denied") {
                eprintln!("smoke-ssh: FAIL — OpenSSH got a publickey verdict for reboot");
                return false;
            }
            if !output.status.success() || took > SSH_REBOOT_TIMEOUT {
                eprintln!(
                    "smoke-ssh: FAIL — `ssh … reboot` ended with {:?} after {took:?}; wanted 0 \
                     within {SSH_REBOOT_TIMEOUT:?}",
                    output.status.code()
                );
                return false;
            }
            println!("smoke-ssh: reboot: the client ended by itself with 0, in {took:?}");
        }
        Err(e) => {
            eprintln!("smoke-ssh: cannot run the reboot ssh: {e}");
            return false;
        }
    }
    if !wait_for_file_markers(
        server_log,
        &SSH_REBOOT_SERIAL,
        Instant::now() + SSH_REBOOT_TIMEOUT,
    ) {
        eprintln!(
            "smoke-ssh: FAIL — server serial did not show {:?} within {SSH_REBOOT_TIMEOUT:?}",
            SSH_REBOOT_SERIAL
        );
        return false;
    }
    // `-no-reboot`: a guest reset ends the server QEMU process. Scan /proc
    // rather than depend on `pgrep`. The scan must **not** match its own
    // command line: grepping every cmdline for the literal `sshd-server.img`
    // always matched the scanning `sh -c` itself, so the old form reported
    // the VM alive forever. Filter on `comm` first (sh/grep are not QEMU),
    // then match the disk path in QEMU's cmdline.
    let scan = format!(
        "for p in /proc/[0-9]*; do c=$(cat \"$p/comm\" 2>/dev/null || true); if [ \"$c\" = qemu-system-x86 ]; then if grep -qa {disk} \"$p/cmdline\" 2>/dev/null; then exit 0; fi; fi; done; exit 1"
    );
    let deadline = Instant::now() + SSH_REBOOT_TIMEOUT;
    loop {
        let status = Command::new("docker")
            .args(["exec", container, "sh", "-c", &scan])
            .status();
        if matches!(status, Ok(s) if !s.success()) {
            println!("smoke-ssh: reboot PASS — the 8042 reset exited the server VM (-no-reboot)");
            return true;
        }
        if Instant::now() >= deadline {
            eprintln!(
                "smoke-ssh: FAIL — the server VM is still running {SSH_REBOOT_TIMEOUT:?} after the reboot request"
            );
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Build and run the two QEMUs in one container; assert the client's markers
/// on stdout and the server's on its serial file. Every exit path kills the
/// container (the orphan discipline).
pub(crate) fn run_two_vm_ssh(
    root: &Path,
    iso_dir: &Path,
    server_disk: &Path,
    client_disk: &Path,
) -> bool {
    if host_qemu() {
        // Two VMs need a shared `hostfwd` on :2223; the documented
        // backend for the smokes is the tools container (AGENTS.md).
        eprintln!(
            "xtask: smoke-ssh runs the two VMs inside {TOOLS_IMAGE}; \
             the host-QEMU backend is not supported for this mode"
        );
        return false;
    }
    let container = vm_container(root, "smoke-ssh");
    rm_container(&container); // stale VM from a killed session
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }

    let server_log = iso_dir.join("sshd-server-serial.log");
    let _ = std::fs::remove_file(&server_log);

    let server_name = match server_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };
    let client_name = match client_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };

    // VM1: serial to the bind-mounted iso dir, guest :22 published on
    // the container's loopback (VM2's slirp gateway), plus packet 46's
    // one-shot screenshot port :2226.
    let mut server_args = qemu_std_args_fw(
        "/iso/sshd3.iso",
        &format!("tcp:0.0.0.0:{},server,nowait", monitor_port_n(root, 1)),
        "file:/iso/sshd-server-serial.log",
        &[
            ("0.0.0.0", SSHD_HOST_PORT, SSHD_GUEST_PORT),
            ("0.0.0.0", SHOT_PORT, SHOT_PORT),
        ],
    );
    server_args.push("-drive".into());
    server_args.push(format!("file=/iso/{server_name},if=ide,format=raw"));
    server_args.push("-drive".into());
    server_args.push(format!("file=/iso/{FILES_DISK},if=ide,format=raw"));

    // VM2: serial on the container's stdout (the markers xtask reads).
    let mut client_args = qemu_std_args_ex(
        "/iso/os.iso",
        &format!("tcp:127.0.0.1:{},server,nowait", monitor_port(root)),
        "stdio",
        None,
    );
    client_args.push("-drive".into());
    client_args.push(format!("file=/iso/{client_name},if=ide,format=raw"));

    let server_cmd = format!("qemu-system-x86_64 {}", join_shell_args(&server_args));
    let script = format!("{server_cmd} >/dev/null 2>&1 & exec qemu-system-x86_64 \"$@\"");

    let mut docker_args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "-i".into(),
        "--name".into(),
        container.clone(),
        "-v".into(),
        format!("{}:/iso", iso_dir.display()),
        TOOLS_IMAGE.into(),
        "sh".into(),
        "-c".into(),
        script,
        "qemu-system-x86_64".into(),
    ];
    docker_args.extend(client_args.iter().cloned());

    let mut child = match Command::new("docker")
        .args(&docker_args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("xtask: smoke-ssh: cannot start docker: {e}");
            rm_container(&container);
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);

    let mut next_marker = 0usize;
    let mut collected: Vec<String> = Vec::new();
    let (client_ok, client_halt) = match wait_for_markers(
        &rx,
        &SSH_CLIENT_MARKERS,
        &mut next_marker,
        &mut collected,
        SSH_CLIENT_MARKERS.len(),
        Instant::now() + SSH_SMOKE_TIMEOUT,
        false,
        &mut ignore_marker,
    ) {
        Ok(ok) => (ok, None),
        Err(line) => (false, Some(line)),
    };

    // Every later phase is another connection of the same boot. The real `ssh`
    // runs *inside* the container, whose loopback the host cannot reach. The
    // reboot is last: it ends the server VM.
    let port = SSHD_HOST_PORT.to_string();
    let phases_ok = if client_ok {
        run_banner_probe(&container, &server_log)
            && run_sessions(&container, &server_log)
            && run_remote_commands(&container, &server_log)
            && run_file_commands(&container, &server_log)
            && run_screenshot_probe(&container, iso_dir, &port, SHOT_PORT)
            && run_reboot_probe(&container, &server_log, &port, server_name)
    } else {
        eprintln!("smoke-ssh: OpenSSH phases skipped (the client VM's chain failed first)");
        false
    };

    let mut no_mock = None;
    stop_vm(&mut child, Some(&container), &mut no_mock);

    // `wait_for_markers` stops at the final positive marker. Drain the rest of
    // the now-stopped client's pipe before applying the negative assertion, so
    // trailing installer output cannot hide behind an early SSHD_EXEC_OK.
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let remaining = drain_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => collected.push(line),
            Err(_) => break,
        }
    }

    // The server's serial is a host-visible file (bind mount). Its last
    // marker may still be in flight when the client finishes, so poll
    // briefly before judging.
    let server_ok = wait_for_file_markers(
        &server_log,
        &SSH_SERVER_MARKERS,
        Instant::now() + Duration::from_secs(5),
    );
    let client_serial = collected.join("\n");
    let server_serial = std::fs::read_to_string(&server_log).unwrap_or_default();
    let client_forbidden = forbidden_ssh_serial_marker(&client_serial);
    let server_forbidden = forbidden_ssh_serial_marker(&server_serial);
    let serials_ok = client_forbidden.is_none() && server_forbidden.is_none();
    let positive_ok = client_ok && phases_ok && server_ok && serials_ok;

    // A successful run must leave its server stream available for independent
    // review. Do not call the lane green if that evidence cannot be retained.
    let mut retained_server_log = None;
    if positive_ok {
        match retain_ssh_server_serial(root, &server_log) {
            Ok(path) => retained_server_log = Some(path),
            Err(e) => eprintln!(
                "smoke-ssh: FAIL — cannot retain the successful server serial outside \
                 target/iso-root: {e}"
            ),
        }
    }

    if let Some(retained) = retained_server_log {
        println!(
            "smoke-ssh: PASS — client {}; ring-3 server {}; OpenSSH echoed {INTEROP_TOKEN}; \
             {} remote commands; screenshot PPM over :{SHOT_PORT}; remote reboot reset the VM",
            SSH_CLIENT_MARKERS.join(" + "),
            SSH_SERVER_MARKERS.join(" + "),
            REMOTE_COMMANDS.len()
        );
        println!(
            "smoke-ssh: server serial retained at {}",
            retained.display()
        );
        return true;
    }

    if let Some(line) = client_halt.as_deref() {
        eprintln!(
            "smoke-ssh: FAIL — client {}",
            guest_halt_diagnostic(&SSH_CLIENT_MARKERS, next_marker, line)
        );
    } else if !client_ok {
        let missing = SSH_CLIENT_MARKERS[next_marker..].join(" + ");
        eprintln!("smoke-ssh: FAIL — client missing {missing} within {SSH_SMOKE_TIMEOUT:?}");
    }
    if client_ok && !phases_ok {
        eprintln!("smoke-ssh: FAIL — an OpenSSH phase failed (its own line is above)");
    }
    if !server_ok {
        eprintln!(
            "smoke-ssh: FAIL — server did not print {} in order",
            SSH_SERVER_MARKERS.join(" + ")
        );
    }
    if let Some(marker) = client_forbidden {
        eprintln!("smoke-ssh: FAIL — client serial contains forbidden installer output {marker:?}");
    }
    if let Some(marker) = server_forbidden {
        eprintln!("smoke-ssh: FAIL — server serial contains forbidden installer output {marker:?}");
    }
    for line in &collected {
        eprintln!("smoke-ssh| {line}");
    }
    for line in server_serial.lines() {
        eprintln!("smoke-ssh|srv| {line}");
    }
    false
}

/// Preserve one successful server serial per run outside `target/iso-root`,
/// whose contents later ISO builds wipe. The nanosecond timestamp and process
/// id make the name per-run; `create_new` refuses to overwrite prior evidence.
pub(crate) fn retain_ssh_server_serial(root: &Path, server_log: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join("target/smoke-ssh-logs");
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_nanos();
    let retained = dir.join(format!(
        "sshd-server-serial-{stamp}-{}.log",
        std::process::id()
    ));
    let mut input = std::fs::File::open(server_log)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&retained)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(retained)
}

/// One real-OpenSSH invocation inside the tools container, with the
/// interop phase's exact flags. Shared by the interop `echo`, the
/// screenshot exec and the remote reboot so all three exercise the same
/// client path (packet 46 §2 increment 5).
///
/// The macOS client sends `env LANG=…` before `exec` (its ssh_config has
/// `SendEnv LANG LC_*`); the container shipped without LANG, so the env
/// request never happened here and a server that drops on it (the
/// `TrailingGarbage` bug behind the live-hardware exec failure) passed
/// QEMU. Setting LANG makes this harness exercise the same request path
/// as the real machine.
fn docker_ssh_command(container: &str, port: &str, command: &str) -> Command {
    docker_ssh_command_with_key(container, port, command, INTEROP_KEY_CONTAINER)
}

/// [`docker_ssh_command`] with an explicit private key path.
pub(crate) fn docker_ssh_command_with_key(
    container: &str,
    port: &str,
    command: &str,
    key: &str,
) -> Command {
    docker_ssh(container, port, key, &[], &[command])
}

/// `ssh` in the container with these `options` more, and a command or none.
fn docker_ssh(
    container: &str,
    port: &str,
    key: &str,
    options: &[&str],
    command: &[&str],
) -> Command {
    let mut cmd = Command::new("docker");
    cmd.args([
        "exec",
        "-e",
        "LANG=en_US.UTF-8",
        container,
        "timeout",
        SSH_RUN_TIMEOUT_SECS,
        "ssh",
        "-i",
        key,
        "-p",
        port,
        "-o",
        "StrictHostKeyChecking=no",
        "-o",
        "GlobalKnownHostsFile=/dev/null",
        "-o",
        "UserKnownHostsFile=/dev/null",
        "-o",
        "BatchMode=yes",
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        "PreferredAuthentications=publickey",
        "-o",
        "ConnectTimeout=3",
    ]);
    cmd.args(options).arg("reemplazo@127.0.0.1").args(command);
    cmd
}

/// The OpenSSH interop phase of `smoke-ssh`: run a **real** OpenSSH
/// client (the tools container's `ssh`, Debian's own package) against
/// VM1's sshd as its *second* connection, and require the exec output
/// to come back.
///
/// Why `docker exec`: VM1's `-netdev user,...,hostfwd=tcp:0.0.0.0:2223-:22`
/// publishes guest :22 on the **container's** loopback (that is
/// where VM2's slirp gateway leads too), and on Docker Desktop the
/// container's loopback is not reachable from the host — so the
/// client must run inside that network namespace. The container is
/// still alive here (`stop_vm` comes later), so a plain `docker exec`
/// is the whole story; no sidecar container is needed.
///
/// Retry policy: `ssh` exits for two very different reasons.
/// Connection-level failures (`refused`/`timed out` — the server is
/// still closing session 1 or opening its second accept window) are
/// retried until [`SSH_INTEROP_TIMEOUT`]; an **auth verdict** —
/// `Permission denied` after a full handshake — is definitive and
/// ends the loop at once, so the exact failure the real MacBook hit
/// is reported verbatim instead of being masked by later retries.
/// Every attempt's output is echoed into the harness log either way.
pub(crate) fn run_openssh_interop(container: &str, port: &str) -> bool {
    // Belt and braces: bind-mounted files can surface with loose
    // modes on some Docker Desktop filesystems, and ssh refuses a
    // private key that is not its owner's to read only.
    let _ = Command::new("docker")
        .args(["exec", container, "chmod", "600", INTEROP_KEY_CONTAINER])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let deadline = Instant::now() + SSH_INTEROP_TIMEOUT;
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        let out = docker_ssh_command(container, port, INTEROP_COMMAND).output();
        match out {
            Ok(o) => {
                let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&o.stderr));
                for line in text.lines() {
                    println!("smoke-ssh|interop| {line}");
                }
                if o.status.success() && text.contains(INTEROP_TOKEN) {
                    println!(
                        "smoke-ssh|interop: PASS — real OpenSSH authenticated (attempt {attempt})"
                    );
                    return true;
                }
                // A full handshake that ends in `Permission denied` is
                // the server's verdict on the auth path itself — no
                // retry can change it, and retrying would bury it.
                if text.contains("Permission denied") {
                    eprintln!("smoke-ssh: FAIL — OpenSSH got a publickey verdict from the sshd");
                    return false;
                }
            }
            Err(e) => {
                eprintln!("smoke-ssh: cannot run the interop ssh in {container}: {e}");
                return false;
            }
        }
        if Instant::now() >= deadline {
            eprintln!(
                "smoke-ssh: FAIL — OpenSSH interop gave up after {attempt} attempts \
                 within {SSH_INTEROP_TIMEOUT:?} (last output above)"
            );
            return false;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The remote console (`sh <builtin>`) through the container's real
/// OpenSSH client: the exec output must contain the builtin's own
/// console text, proving the `console.rs` capture round-trip
/// (ssh exec → shell builtin → mirrored print → captured → channel).
/// One attempt per probe; a failure is a FAIL, not a retry loop.
pub(crate) fn run_openssh_sh(container: &str, port: &str) -> bool {
    const PROBES: [(&str, &str); 2] = [("sh help", "commands:"), ("sh meminfo", "frames free")];
    for (command, expect) in PROBES {
        let out = docker_ssh_command(container, port, command).output();
        match out {
            Ok(o) => {
                let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&o.stderr));
                for line in text.lines() {
                    println!("hwtest|sh| {line}");
                }
                if o.status.success() && text.contains(expect) {
                    println!("hwtest: sh PASS — {command} returned its console output");
                } else {
                    eprintln!(
                        "hwtest: sh FAIL — {command} did not return {expect:?} (output above)"
                    );
                    return false;
                }
            }
            Err(e) => {
                eprintln!("hwtest: sh FAIL — cannot run ssh in {container}: {e}");
                return false;
            }
        }
    }
    true
}
/// Join already-space-free QEMU arguments into one `sh -c` word list.
/// Every argument this harness builds is a path/flag with no spaces
/// (asserted), so a plain join is exact — no shell quoting ambiguity.
pub(crate) fn join_shell_args(args: &[String]) -> String {
    debug_assert!(
        args.iter().all(|a| !a.contains(char::is_whitespace)),
        "qemu args must be space-free for the two-VM shell command"
    );
    args.join(" ")
}
/// Read `path` until every marker appears in order (or the deadline
/// passes). Used for the background server VM's serial file.
pub(crate) fn wait_for_file_markers(path: &Path, markers: &[&str], deadline: Instant) -> bool {
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            let mut next = 0usize;
            for line in text.lines() {
                if next < markers.len() && line.contains(markers[next]) {
                    next += 1;
                }
            }
            if next == markers.len() {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    use crate::{checkout_hash, repo_root};

    /// Pin the two *actual* volume-builder call sites used by `smoke_ssh`, not
    /// merely `write_fat16_image(..., false)` in isolation. Flipping either
    /// literal to `true` writes the source magic here and fails this test.
    #[test]
    fn ssh_lane_volume_call_sites_stay_unmarked() {
        const SOURCE_MAGIC: &[u8] = b"reemplazo-disk-v1";
        let dir = std::env::temp_dir().join(format!(
            "reemplazo-ssh-lane-volumes-{:016x}-{}",
            checkout_hash(&repo_root()),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temporary SSH volume directory");
        let server = dir.join("server.img");
        let client = dir.join("client.img");
        write_ssh_smoke_volumes(
            &server,
            &client,
            &[0x11; 32],
            &[0x22; 32],
            b"ssh-ed25519 AAAA reemplazo-test\n",
        )
        .expect("the SSH lane's actual volume builder succeeds");

        for (label, path) in [("server", &server), ("client", &client)] {
            let mut boot = [0u8; 512];
            std::fs::File::open(path)
                .and_then(|mut file| file.read_exact(&mut boot))
                .expect("read the SSH volume's boot sector");
            let marker_end = 62 + SOURCE_MAGIC.len() + 1; // magic + checksum
            assert!(
                boot[62..marker_end].iter().all(|&byte| byte == 0),
                "{label} SSH volume carries the forbidden installer source magic"
            );
            assert_eq!(&boot[0..11], b"\xEB<\x90MSDOS5.0");
            assert_eq!(&boot[510..512], &[0x55, 0xAA]);
        }
        std::fs::remove_dir_all(&dir).expect("remove temporary SSH volumes");
    }

    /// The server's second disk, read as the kernel reads it: `ls` gives the
    /// entries in the order of their slots.
    #[test]
    fn the_server_disk_has_the_files_of_the_sessions() {
        let path = std::env::temp_dir().join(format!(
            "reemplazo-ssh-lane-files-{:016x}-{}.img",
            checkout_hash(&repo_root()),
            std::process::id()
        ));
        write_files_image(&path, &SERVER_FILES).expect("the lane's own image");
        let part = crate::disk::FilesPart::open(&path).expect("a files' partition");
        let volume = filestore::volume::Volume::mount(&part, part.sectors)
            .expect("a volume of this version");
        let mut found = Vec::new();
        for (slot, entry) in volume.entries().iter().enumerate() {
            let data = (entry.kind == filestore::Kind::File).then(|| {
                let mut out = vec![0u8; entry.size as usize];
                volume
                    .read(&entry.path, 0, &mut out)
                    .expect("a file reads back");
                out
            });
            found.push((slot, entry.path.clone(), data));
        }
        std::fs::remove_file(&path).expect("remove the temporary image");
        let wanted: Vec<_> = SERVER_FILES
            .iter()
            .enumerate()
            .map(|(slot, (path, data))| (slot, path.as_bytes().to_vec(), data.map(<[u8]>::to_vec)))
            .collect();
        assert_eq!(found, wanted);
    }

    /// Hostile serial input goes through the lane's own predicate. Every
    /// forbidden string is independently rejected.
    #[test]
    fn ssh_serial_rejects_every_installer_marker() {
        for marker in SSH_FORBIDDEN_SERIAL_MARKERS {
            let serial = format!("BOOT_OK\nsmoke| {marker}\nSSHD_OK\n");
            assert_eq!(
                forbidden_ssh_serial_marker(&serial),
                Some(marker),
                "the SSH lane accepted forbidden serial output {marker:?}"
            );
        }
    }

    /// The negative gate must not reject the SSH lane's legitimate network,
    /// boot, client, server, or OpenSSH-interop evidence.
    #[test]
    fn ssh_serial_accepts_all_allowed_markers() {
        let allowed = [
            "BOOT_OK",
            "VGA_OK",
            "FB_OK",
            "MEM_OK",
            "ALLOC_OK",
            "RTC_OK",
            "PCI_OK",
            "USB_KBD_OK",
            "E1000_OK",
            "AHCI_OK",
            "NET_OK",
            "PING_OK",
            "DHCP_OK",
            "DNS_OK",
            "TCP_OK",
            "TLS_OK",
            "HTTP_OK",
            "SSH_KEXINIT_OK",
            "SSH_KEX_OK",
            "SSHD_LISTEN_OK",
            "SSHD_ACCEPT_OK",
            "SSHD_KEXINIT_OK",
            "SSHD_INTEROP_OK",
            "SSHD_OK",
            "SSHD_EXEC_OK",
            "INTEROP_OK",
            "SHELL_OK",
        ];
        let serial = allowed.join("\n");
        assert_eq!(forbidden_ssh_serial_marker(&serial), None);
    }

    /// Packet 46: the screenshot validation accepts exactly a P6 with the
    /// header it prints and `header + w*h*3` bytes, and refuses a short body
    /// or a non-P6 header (the two ways a truncated/teed dump could look
    /// "close enough").
    #[test]
    fn screenshot_dump_validation_is_header_and_size_exact() {
        let mut valid = b"P6\n4 3\n255\n".to_vec();
        valid.extend(std::iter::repeat_n(0u8, 4 * 3 * 3));
        assert_eq!(validate_shot_dump(&valid), Ok((4, 3)));

        let mut short = valid.clone();
        short.pop();
        assert!(
            validate_shot_dump(&short).is_err(),
            "a short body must be refused (by the parser or the length check)"
        );

        let mut wrong_magic = valid.clone();
        wrong_magic[1] = b'3';
        assert!(validate_shot_dump(&wrong_magic).is_err());

        // 4 B/px (the framebuffer element) is not a P6 body.
        let mut four_byte = b"P6\n4 3\n255\n".to_vec();
        four_byte.extend(std::iter::repeat_n(0u8, 4 * 3 * 4));
        assert!(validate_shot_dump(&four_byte).is_err());
    }

    /// Packet 46: the reboot verdict strings are the kernel's own, pinned so
    /// a reworded `exec.rs`/`power.rs` cannot silently turn the phase into
    /// a no-op assertion.
    #[test]
    fn reboot_serial_vector_is_pinned() {
        assert_eq!(
            SSH_REBOOT_SERIAL,
            [
                "sshd: reboot requested over ssh",
                "power: reboot via the 8042 reset line"
            ]
        );
        assert_eq!(SHOT_PORT, 2226);
    }

    /// The `sshd3` module must be injected into the
    /// **default** GRUB entry, before its `boot`, and never into the
    /// netinstall entry. A module appended after `boot` is silently ignored by
    /// GRUB, and one landing in the second
    /// entry would only be loaded by a menu choice the lane never makes.
    #[test]
    fn sshd3_module_lands_in_the_default_menuentry_only() {
        const BASE: &str = "menuentry \"reemplazo\" {\n    multiboot2 /boot/kernel.elf\n    module2 /boot/kernel.elf payload\n    boot\n}\n\nmenuentry \"reemplazo (netinstall)\" {\n    multiboot2 /boot/kernel.elf\n    module2 /boot/install.flag install\n    boot\n}\n";
        let patched = sshd3_grub_config(BASE).expect("the default entry has an insertion point");
        let entries: Vec<&str> = patched.split("menuentry").collect();
        assert!(
            entries[1].contains("module2 /boot/sshd3.elf sshd3"),
            "the module must land in the default entry: {patched}"
        );
        assert!(
            !entries[2].contains("sshd3"),
            "the netinstall entry must stay unchanged: {patched}"
        );
        assert_eq!(
            patched.matches("module2 /boot/sshd3.elf sshd3").count(),
            1,
            "exactly one module line, never duplicated"
        );
        assert!(
            sshd3_grub_config("menuentry \"x\" {\n    multiboot2 /boot/kernel.elf\n}\n").is_none(),
            "a config with no boot line must be refused, not patched blindly"
        );
    }

    /// No stock client can exercise these two (OpenSSH refuses to sign with a
    /// mismatched key, and its first channel is always 0), so they are pinned
    /// in the service source: a bad signature is refused, and every channel
    /// reply names the client's channel.
    #[test]
    fn sshd_refuses_bad_signatures_and_answers_the_clients_channel() {
        use crate::f15_pins::tests::{block_after, code, index_of};
        let sshd = code("user/sshd/src/main.rs");
        let auth = block_after(&sshd, "fn auth_request(", "user/sshd");
        let verify = index_of(auth, ".verify(&signed[..n]", "auth_request");
        let accepted = index_of(auth, "Ok(AuthOutcome::Accepted)", "auth_request");
        assert!(verify < accepted, "the signature is checked first");
        assert_eq!(auth.matches("AuthOutcome::Accepted").count(), 1);
        let bad = block_after(&auth[verify..], ".is_err()", "user/sshd");
        assert!(
            bad.contains("send_failure(wire)?") && bad.contains("Ok(AuthOutcome::Rejected)"),
            "a signature that does not verify is rejected"
        );

        let channel = block_after(&sshd, "fn channel_phase(", "user/sshd");
        assert_eq!(
            channel.matches("SERVER_CHANNEL").count(),
            2,
            "our own number appears only in the confirmation and the inbound check"
        );
        assert!(channel.contains("req.recipient_channel != SERVER_CHANNEL"));
    }

    /// A peer that vanished before the accept costs the service nothing: its socket
    /// listens again, the lane counts the drop, and the service keeps its one
    /// listener from the first connection to the last.
    #[test]
    fn a_vanished_peer_is_reported_and_the_port_keeps_listening() {
        use crate::f15_pins::tests::{block_after, code, index_of};
        let socket = code("kernel/src/userland/socket.rs");
        let accept = block_after(&socket, "pub fn sys_accept(", "socket.rs");
        let taken = index_of(accept, "programs.accept(", "sys_accept");
        assert!(taken < index_of(accept, "programs.take_lost()", "sys_accept"));
        assert!(accept.contains("Ok(None) => return EAGAIN,"));
        let said = "sock: peer gone before accept";
        let text = std::fs::read_to_string(repo_root().join("kernel/src/userland/socket.rs"));
        assert_eq!(text.unwrap().matches(said).count(), 1);
        let close = block_after(&socket, "pub fn sys_close(", "socket.rs");
        let flushed = index_of(close, "stack.poll()", "sys_close");
        let closed = index_of(close, "programs.close(index)", "sys_close");
        assert!(
            flushed < closed && closed < index_of(close, "settle();", "sys_close"),
            "close flushes queued data, then puts the reset on the wire"
        );
        let send = block_after(&socket, "pub fn sys_send(", "socket.rs");
        let queued = index_of(send, "sock.send_slice(bytes)", "sys_send");
        assert!(
            send[queued..].contains("stack.poll();"),
            "the last chunk is offered to the wire before returning"
        );
        // Every listening socket is made in the tested table.
        assert_eq!(socket.matches(".listen(").count(), 0);
        let table = code("socktable/src/programs.rs");
        assert_eq!(table.matches("socket.listen(").count(), 1);
        let listen = block_after(&table, "fn listen<", "programs.rs");
        assert!(
            index_of(listen, "set_timeout(Some(LISTEN_TIMEOUT))", "listen")
                < index_of(listen, "socket.listen(", "listen"),
            "a half-open peer cannot hold a listener"
        );
        let sshd = code("user/sshd/src/main.rs");
        let main = block_after(&sshd, "fn main(", "user/sshd");
        assert_eq!(main.matches("listen_once()").count(), 1);
        let opened = index_of(main, "let listener = listen_once();", "main");
        let serving = &main[opened..];
        index_of(serving, "sys::sock_accept(listener)", "main");
        assert!(!serving.contains("sock_close2(listener)"));
        // Without keys at once, and else at the end of the connection's own thread.
        assert_eq!(serving.matches("sys::sock_close2(conn);").count(), 1);
        assert!(serving.contains("sessions.start(conn)"));
        let serve = block_after(&sshd, "fn serve(", "user/sshd");
        let closed = index_of(serve, "sys::sock_close2(conn);", "serve");
        assert!(
            closed < index_of(serve, "restart();", "serve"),
            "the client hears the end of its session before the machine restarts"
        );
    }

    /// The server's markers are the service's own lines: a kernel that printed
    /// one would let the lane pass without a process behind it.
    #[test]
    fn server_markers_are_the_service_own_lines() {
        let service = std::fs::read_to_string(
            crate::lane_common::userland_root(&repo_root())
                .expect("the userland tree")
                .join("user/sshd/src/main.rs"),
        )
        .expect("the service source");
        for marker in SSH_SERVER_MARKERS {
            let print = format!("say(b\"{marker}\\n\")");
            assert!(service.contains(&print), "{marker}");
        }
        for file in [
            "sshd.rs",
            "sshd/ring3.rs",
            "sshd/exec.rs",
            "hwtest.rs",
            "services.rs",
        ] {
            let source = std::fs::read_to_string(repo_root().join("kernel/src").join(file))
                .expect("a kernel source");
            assert!(!source.contains("\"SSHD_"), "{file}");
        }
        assert_eq!(SSHD_BANNER, b"SSH-2.0-reemplazo_0.1\r\n");
        assert_eq!(SSHD_BANNER.len(), 23);
        // The lanes forward to the port that the service has, and the kernel's
        // client dials the forward.
        assert_eq!(SSHD_GUEST_PORT, 22);
        let has = |file: &str, line: String| {
            assert!(
                crate::f15_pins::tests::code(file).contains(&line),
                "{file}: {line}"
            );
        };
        for file in ["kernel/src/sshd.rs", "user/sshd/src/main.rs"] {
            has(file, format!("const LISTEN_PORT: u16 = {SSHD_GUEST_PORT};"));
        }
        has(
            "kernel/src/ssh.rs",
            format!("const SSHD_PROBE_PORT: u16 = {SSHD_HOST_PORT};"),
        );
    }
}
