//! The SSH lane: `smoke-ssh` runs **two** co-resident VMs in one container —
//! our client against the kernel's sshd, then the container's **real**
//! OpenSSH client as the second connection — plus the key material both VMs
//! are built from and the serial predicate that keeps installer/push output
//! out of the lane.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::build::iso;
use crate::disk::{README_CONTENT, write_fat16_image};
use crate::lane_common::{
    guest_halt_diagnostic, ignore_marker, monitor_port, monitor_port_n, spawn_line_reader,
    vm_container, wait_for_markers,
};
use crate::mocks::write_chat_mock;
use crate::qemu::{host_qemu, qemu_std_args_ex, qemu_std_args_fw, rm_container, stop_vm};
use crate::{TOOLS_IMAGE, sh};

/// S5 + the OpenSSH interop phase: the two-VM sshd proof
/// (`cargo xtask smoke-ssh`).
///
/// One container, two QEMUs started together:
///
/// - **VM1 (server)** boots with a FAT16 disk carrying `/HOST.BIN` (a
///   generated ed25519 host-key seed) and `/AUTH.KEY` (the *client*
///   key's `ssh-ed25519 <blob>` line). Its kernel starts the sshd on
///   guest :2222 and waits for connections — first VM2's own client,
///   then the interop phase below.
/// - **VM2 (client)** boots with a disk carrying `/CLIENT.BIN` (the
///   matching seed). After its normal boot chain it connects to
///   `10.0.2.2:2222` — slirp's gateway is the container's loopback,
///   where VM1's `-netdev user,...,hostfwd=tcp:0.0.0.0:2222-:2222`
///   listens — authenticates with `publickey`, execs
///   `echo SSHD_EXEC_OK` and prints `SSHD_OK` / `SSHD_EXEC_OK`.
/// - **Interop**: once VM2's chain passed, xtask `docker exec`s a
///   **real OpenSSH client** inside the same container (its loopback
///   is where :2222 is published) against the same sshd, as the
///   second connection of the same boot, and requires the exec output
///   `INTEROP_OK` — plus the kernel's `SSHD_INTEROP_OK` on VM1's
///   serial. This is the regression net for the live-hardware finding
///   (Debian's OpenSSH got `Permission denied (publickey)` against the
///   real MacBook while our own client passed; see
///   docs/git-ssh-deps.md §B).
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
    let sshd3_disk = iso_dir.join("sshd3.img");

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
        &sshd3_disk,
        &server_seed,
        &client_seed,
        &authorized,
    );
    // The seeds only ever needed to exist in those three images.
    client_seed.fill(0);
    server_seed.fill(0);
    if let Err(e) = written {
        eprintln!("xtask: smoke-ssh: cannot create the disk images: {e}");
        return false;
    }

    // D-57 increment 2: the ring-3 service's own ISO (base tree + the `sshd3`
    // module + the service ELF). Built before any VM starts, so a staging
    // failure is a loud harness error rather than a missing marker.
    if build_sshd3_iso(root).is_none() {
        eprintln!("xtask: smoke-ssh: cannot build the ring-3 sshd ISO");
        return false;
    }

    run_two_vm_ssh(root, &iso_dir, &server_disk, &client_disk, &sshd3_disk)
}

/// Build the SSH lane's two ordinary FAT16 key volumes. Keeping both actual
/// call sites in one helper lets the host suite prove that neither volume can
/// reacquire the installer source magic: a marked volume would run the
/// checkout/store/push proofs in both VMs, which this lane explicitly forbids.
pub(crate) fn write_ssh_smoke_volumes(
    server_disk: &Path,
    client_disk: &Path,
    sshd3_disk: &Path,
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
    // D-57 increment 2: the ring-3 VM's own copy of the same key set. Its own
    // image (not the server's) keeps the two VMs from sharing a mutable
    // volume; the same host key and authorized key mean the same OpenSSH
    // client can talk to either service.
    .and_then(|()| {
        write_fat16_image(
            sshd3_disk,
            &[
                ("README.TXT", README_CONTENT),
                ("HOST.BIN", &server_seed[..]),
                ("AUTH.KEY", authorized),
            ],
            false,
        )
    })
}

/// D-57 increment 2: the dedicated ring-3 `sshd3` ISO. The base lane image is
/// the ordinary `iso()` build (same kernel, same grubpayload), so this only
/// copies that tree, adds the service ELF as the multiboot2 module `sshd3`,
/// patches the **default** menuentry, and re-runs `grub-mkrescue`.
///
/// The patch is a pure string transform so the host suite can prove it targets
/// the first `boot` line (the default entry) and never the netinstall one.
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

/// Build the ring-3 service ISO beside the lane's ordinary one. Returns the ISO
/// **inside** `target/iso-root` (the container's `/iso` bind mount).
pub(crate) fn build_sshd3_iso(root: &Path) -> Option<PathBuf> {
    let elf = crate::build::build_user_sshd(root)?;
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
        "disk.img",
        "target.img",
        "disk-ahci.img",
        "interop_key",
        "interop_key.pub",
    ] {
        let _ = std::fs::remove_file(tree.join(excluded));
    }
    let dest_elf = tree.join("boot/sshd3.elf");
    std::fs::copy(&elf, &dest_elf)
        .map_err(|e| eprintln!("xtask sshd3: cannot stage {}: {e}", elf.display()))
        .ok()?;
    let cfg_path = tree.join("boot/grub/grub.cfg");
    let cfg = std::fs::read_to_string(&cfg_path)
        .map_err(|e| eprintln!("xtask sshd3: cannot read {}: {e}", cfg_path.display()))
        .ok()?;
    let Some(patched) = sshd3_grub_config(&cfg) else {
        eprintln!("xtask sshd3: the base grub.cfg has no default boot insertion point");
        return None;
    };
    std::fs::write(&cfg_path, patched)
        .map_err(|e| eprintln!("xtask sshd3: cannot write {}: {e}", cfg_path.display()))
        .ok()?;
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
        "xtask sshd3: {} → {} ({} B)",
        elf.display(),
        dest.display(),
        dest.metadata().map(|m| m.len()).unwrap_or(0)
    );
    Some(dest)
}

/// Connect to the ring-3 service through the container loopback, read its
/// banner and require [`SSHD3_BANNER`]. The connect is what mints
/// `SSHD_RING3_ACCEPT_OK`; the banner proves the accepted socket reached the
/// CPL3 SSH engine rather than a bare listener. Retries until the VM's serial
/// shows `SSHD_RING3_LISTEN_OK` (bounded by [`SSHD3_TIMEOUT`]).
pub(crate) fn run_ring3_probe(container: &str, serial: &Path) -> bool {
    if !wait_for_file_markers(
        serial,
        &["SSHD_RING3_LISTEN_OK"],
        Instant::now() + SSHD3_TIMEOUT,
    ) {
        eprintln!(
            "smoke-ssh: FAIL — the ring-3 service never printed SSHD_RING3_LISTEN_OK \
             within {SSHD3_TIMEOUT:?}"
        );
        return false;
    }
    // 23 bytes = the whole banner; `head -c` loops until it has them, so a
    // banner split across TCP segments still yields the full line.
    let script = format!(
        "timeout 10 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{SSHD3_HOST_PORT}; \
         head -c {} <&3'",
        SSHD3_BANNER.len()
    );
    let out = Command::new("docker")
        .args(["exec", container, "sh", "-c", &script])
        .output();
    match out {
        Ok(output) => {
            for line in String::from_utf8_lossy(&output.stderr).lines() {
                eprintln!("smoke-ssh|ring3| {line}");
            }
            if output.stdout.as_slice() == SSHD3_BANNER {
                println!(
                    "smoke-ssh: ring-3 PASS — CPL3 listener on :{SSHD3_HOST_PORT} answered \
                     with its SSH banner"
                );
                true
            } else {
                eprintln!(
                    "smoke-ssh: FAIL — the ring-3 listener's banner was {:?}, expected {:?}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(SSHD3_BANNER)
                );
                false
            }
        }
        Err(e) => {
            eprintln!("smoke-ssh: FAIL — cannot run the ring-3 probe: {e}");
            false
        }
    }
}

/// D-57 increment 3: whole sessions against the CPL3 service with the real
/// OpenSSH client. An authorized `exec` must round-trip, a key that is not in
/// `/AUTH.KEY` must be refused, and a second authorized session must still
/// work afterwards (the service re-opens its listener per connection).
pub(crate) fn run_ring3_sessions(container: &str, serial: &Path) -> bool {
    let port = SSHD3_HOST_PORT.to_string();
    if !run_openssh_interop(container, &port) {
        eprintln!("smoke-ssh: FAIL — first OpenSSH session against the ring-3 sshd");
        return false;
    }
    if !run_ring3_wrong_key(container, &port) {
        return false;
    }
    if !run_openssh_interop(container, &port) {
        eprintln!("smoke-ssh: FAIL — the ring-3 sshd did not serve after a refused key");
        return false;
    }
    // Connect and hang up at once, repeatedly: each one can end before the
    // service accepts it, and none may leave it without a listener. Spaced out
    // so the service is listening again for most of them.
    let before = ring3_drops_seen(serial);
    let drops = format!(
        "timeout 30 bash -c 'for i in $(seq {RING3_DROPS}); do \
         (exec 3<>/dev/tcp/127.0.0.1/{port}) 2>/dev/null; sleep 0.3; done; true'"
    );
    let dropped = Command::new("docker")
        .args(["exec", container, "sh", "-c", &drops])
        .status();
    if !dropped.is_ok_and(|status| status.success()) {
        eprintln!("smoke-ssh: FAIL — the connect-and-drop burst did not run");
        return false;
    }
    let seen = ring3_drops_seen(serial).saturating_sub(before);
    if seen < RING3_DROPS_SEEN_MIN {
        eprintln!(
            "smoke-ssh: FAIL — only {seen} of {RING3_DROPS} dropped connections reached the \
             ring-3 sshd (need {RING3_DROPS_SEEN_MIN})"
        );
        return false;
    }
    if !run_openssh_interop(container, &port) {
        eprintln!("smoke-ssh: FAIL — the ring-3 sshd went deaf after dropped connections");
        return false;
    }
    println!(
        "smoke-ssh: ring-3 PASS — three OpenSSH sessions, unauthorized key refused, \
         {seen} dropped connections survived"
    );
    true
}

/// The remote commands the ring-3 sshd must run, besides `screenshot` and
/// `reboot` (their own probes): command, text its output must hold, exit status.
const RING3_COMMANDS: [(&str, &str, i32); 19] = [
    ("echo ring3", "ring3", 0),
    // The last line of the list: the whole text arrived, not 256 bytes of it.
    ("sh help", "run a builtin over ssh", 0),
    ("about", "from-scratch Rust OS", 0),
    ("uptime", "ticks @", 0),
    ("meminfo", "frames free", 0),
    ("sh netinfo", "netinfo: 10.0.2.15", 0),
    ("ping 10.0.2.2", "ping: reply from 10.0.2.2", 0),
    // Nobody owns this address. It can only end if the clock runs in the call.
    ("ping 10.0.2.77", "ping: no reply (timeout)", 0),
    ("resolve github.com", "github.com -> ", 0),
    ("disks", "ide0", 0),
    ("fan", "target ", 0),
    ("logstatus", "log: enabled=", 0),
    ("usbdebug", " cursor=", 0),
    ("kbdtest", "usb: avail=", 0),
    ("showcase", "showcase ok", 0),
    ("sh", "usage: sh <command>", 2),
    // Keyboard-bound, and writing to disks: refused, never run.
    ("sh edit", "not runnable over ssh", 2),
    ("sh install ide0 yes", "not runnable over ssh", 2),
    ("nonsense", "sshd: unknown command", 127),
];

/// Run every command of [`RING3_COMMANDS`] through the real OpenSSH client.
fn run_ring3_commands(container: &str, serial: &Path) -> bool {
    let port = SSHD3_HOST_PORT.to_string();
    let requests = || {
        std::fs::read_to_string(serial)
            .unwrap_or_default()
            .matches("sshd: exec request:")
            .count()
    };
    for (command, expect, status) in RING3_COMMANDS {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let before = requests();
            let out = match docker_ssh_command(container, &port, command).output() {
                Ok(out) => out,
                Err(e) => {
                    eprintln!("smoke-ssh: cannot run the ring-3 ssh: {e}");
                    return false;
                }
            };
            let text = String::from_utf8_lossy(&out.stdout);
            if out.status.code() == Some(status) && text.contains(expect) {
                println!("smoke-ssh: ring-3 `{command}` PASS (exit {status}, attempt {attempt})");
                break;
            }
            // 255 is ssh's own failure. Retry it only if the command never
            // started (the one listener was still closing the previous
            // session): a drop after that point is a server bug.
            if out.status.code() == Some(255) && attempt < 3 {
                std::thread::sleep(Duration::from_secs(1));
                if requests() == before {
                    continue;
                }
            }
            eprintln!(
                "smoke-ssh: FAIL — ring-3 `{command}` exited {:?}, wanted {status} and \
                 {expect:?}: {text}{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            );
            return false;
        }
    }
    true
}

/// Dropped connections the ring-3 service has reported: ended before the
/// accept, or accepted and closed before a banner.
fn ring3_drops_seen(serial: &Path) -> usize {
    let text = std::fs::read_to_string(serial).unwrap_or_default();
    text.matches("sshd: peer gone before accept").count()
        + text
            .matches("sshd: session dropped: connection closed before the client banner")
            .count()
}

/// Offer a freshly generated key the volume does not authorize. Only an
/// explicit `Permission denied` counts: a dropped or refused connection is not
/// an authentication verdict, so it is retried until the deadline and fails.
fn run_ring3_wrong_key(container: &str, port: &str) -> bool {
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
            eprintln!("smoke-ssh: FAIL — the ring-3 sshd ACCEPTED an unauthorized key");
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

/// The client VM's chain: its normal boot still resolves/fetches GitHub
/// (DNS_OK, SSH_KEX_OK), then the S5 leg prints SSHD_OK after auth and
/// SSHD_EXEC_OK after the exec output came back.
pub(crate) const SSH_CLIENT_MARKERS: [&str; 4] =
    ["DNS_OK", "SSH_KEX_OK", "SSHD_OK", "SSHD_EXEC_OK"];
/// The server VM's chain, asserted from its serial file: listen →
/// VM2's session → the **OpenSSH interop** session (`SSHD_INTEROP_OK`
/// is printed by the kernel after the second connection authenticated
/// and ran its exec — the interop client's own `INTEROP_OK` output is
/// asserted separately by [`run_openssh_interop`]).
pub(crate) const SSH_SERVER_MARKERS: [&str; 4] = [
    "SSHD_LISTEN_OK",
    "SSHD_KEXINIT_OK",
    "SSHD_SESSION_OK",
    "SSHD_INTEROP_OK",
];

/// D-57 increment 2 — the **ring-3** service's markers, asserted from the
/// third VM's serial file. `SSHD_RING3_LISTEN_OK` is printed by `user/sshd`
/// itself after `sock_open`+`sock_bind`+`sock_listen` returned 0 at CPL3;
/// `SSHD_RING3_ACCEPT_OK` after `sock_accept` completed a TCP handshake. Both
/// come from the spawned process, never from ring 0.
/// Increment 3 adds a whole OpenSSH session: `SSHD_RING3_KEXINIT_OK` after
/// negotiation, `SSHD_RING3_INTEROP_OK` after the authenticated `exec` closed.
pub(crate) const SSHD3_SERIAL_MARKERS: [&str; 4] = [
    "SSHD_RING3_LISTEN_OK",
    "SSHD_RING3_ACCEPT_OK",
    "SSHD_RING3_KEXINIT_OK",
    "SSHD_RING3_INTEROP_OK",
];

/// The ring-3 service's guest port (its `LISTEN_PORT`) published on a
/// **different** container port than the ring-0 sshd's `:2222` — the two
/// proofs run in separate VMs and can never be confused.
pub(crate) const SSHD3_HOST_PORT: u16 = 2223;
/// Container port that reaches the ring-3 VM's screenshot port.
pub(crate) const SSHD3_SHOT_PORT: u16 = 2227;

/// The ring-3 sshd's banner, sent before its KEXINIT. The probe reads exactly
/// these bytes back from the CPL3 service, so a bare TCP accept cannot pass as
/// an SSH listener.
pub(crate) const SSHD3_BANNER: &[u8] = b"SSH-2.0-reemplazo_0.1\r\n";

/// Output that proves an SSH-lane VM ran installer or push work. The lane's
/// volumes are ordinary key volumes, so none of these strings is legitimate in
/// either serial stream. `NETINST_OK` precedes `INST_OK` because the former
/// contains the latter; reporting the more specific marker keeps failures
/// actionable. Network/git-fetch markers (`E1000_OK`, `NET_OK`, `PING_OK`,
/// `DHCP_OK`, `DNS_OK`, `TCP_OK`, `TLS_OK`, `HTTP_OK`, `GIT_LSREMOTE_OK`,
/// `GIT_FETCH_OK`, and `AHCI_OK`) are intentionally absent: they are valid in
/// this lane and must never be rejected.
pub(crate) const SSH_FORBIDDEN_SERIAL_MARKERS: [&str; 10] = [
    "git: push:",
    "BLK_OK",
    "FAT_OK",
    "FS_WRITE_OK",
    "FS_TREE_OK",
    "GIT_CHECKOUT_OK",
    "GIT_STORE_OK",
    "GIT_PUSH_OK",
    "NETINST_OK",
    "INST_OK",
];

/// Return the first forbidden installer/push string in one captured serial
/// stream. Both the lane and its hostile-input tests call this exact predicate,
/// so the tests cannot pass against a different rule from the live assertion.
pub(crate) fn forbidden_ssh_serial_marker(serial: &str) -> Option<&'static str> {
    SSH_FORBIDDEN_SERIAL_MARKERS
        .iter()
        .copied()
        .find(|marker| serial.contains(marker))
}

/// Budget for the whole two-VM exchange (both boots + KEX + auth +
/// exec). The client's own boot chain (GitHub TLS/git/ssh) is the bulk.
pub(crate) const SSH_SMOKE_TIMEOUT: Duration = Duration::from_secs(90);
/// The OpenSSH interop phase's own budget: it starts only after VM2's
/// chain finished, and retries `ssh` while the server is still closing
/// session 1 / opening its second accept window.
pub(crate) const SSH_INTEROP_TIMEOUT: Duration = Duration::from_secs(60);
/// D-57 increment 2: budget for the ring-3 VM to boot, spawn the service and
/// print `SSHD_RING3_LISTEN_OK` (its boot branch precedes the internet chain,
/// so this is seconds; the budget covers a cold tools image).
pub(crate) const SSHD3_TIMEOUT: Duration = Duration::from_secs(60);
/// The per-run interop key file: host path `<iso>/interop_key`,
/// container path [`INTEROP_KEY_CONTAINER`] — one `ssh-keygen` keypair
/// shared by `/CLIENT.BIN`, `/AUTH.KEY` and this file.
pub(crate) const INTEROP_KEY_FILE: &str = "interop_key";
/// Where the tools container sees [`INTEROP_KEY_FILE`] (the bind mount
/// at `/iso`).
pub(crate) const INTEROP_KEY_CONTAINER: &str = "/iso/interop_key";
/// Connections opened and dropped at once against the ring-3 service.
const RING3_DROPS: usize = 20;
/// How many of them must show up in the service's own log.
const RING3_DROPS_SEEN_MIN: usize = 5;
/// Hard limit on one `ssh` run (seconds). `ConnectTimeout` stops at the key
/// exchange, so a server that goes silent later would hang the lane. The
/// longest command, `showcase`, takes about 24 s.
const SSH_RUN_TIMEOUT_SECS: &str = "60";
/// A key generated inside the container for the refusal proof; it never
/// touches the bind mount.
const WRONG_KEY_CONTAINER: &str = "/tmp/ring3_wrong_key";
/// The exec command the interop client runs — its echoed output is the
/// assertion token.
pub(crate) const INTEROP_COMMAND: &str = "echo INTEROP_OK";
/// The token the remote `echo` must produce back on the client's
/// stdout.
pub(crate) const INTEROP_TOKEN: &str = "INTEROP_OK";
/// Packet 46: the one-shot PPM port the server VM publishes beside :2222.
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

/// Packet 46 increment 5: the remote `reboot`. The exec must reach
/// `power::reboot` (both serial lines), and `-no-reboot` must end the server
/// QEMU process within [`SSH_REBOOT_TIMEOUT`]. It never installs: the command
/// path in `sshd/exec.rs` only calls `crate::power::reboot`.
pub(crate) fn run_reboot_probe(
    container: &str,
    server_log: &Path,
    ssh_port: &str,
    disk: &str,
) -> bool {
    match docker_ssh_command(container, ssh_port, "reboot").output() {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            for line in text.lines() {
                println!("smoke-ssh|reboot| {line}");
            }
            if text.contains("Permission denied") {
                eprintln!("smoke-ssh: FAIL — OpenSSH got a publickey verdict for reboot");
                return false;
            }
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

/// Build and run the QEMUs in one container; assert the client's markers on
/// stdout, the ring-0 server's on its serial file, and — D-57 increment 2 —
/// the **ring-3** service's on the third VM's serial file. Every exit path
/// kills the container (the orphan discipline).
pub(crate) fn run_two_vm_ssh(
    root: &Path,
    iso_dir: &Path,
    server_disk: &Path,
    client_disk: &Path,
    sshd3_disk: &Path,
) -> bool {
    if host_qemu() {
        // Two VMs need a shared `hostfwd` on :2222; the documented
        // backend for the smokes is the tools container (AGENTS.md).
        eprintln!(
            "xtask: smoke-ssh runs the two VMs inside {TOOLS_IMAGE}; \
             the host-QEMU backend is not supported for this mode"
        );
        return false;
    }
    if let Err(e) = write_chat_mock(iso_dir) {
        eprintln!("xtask: smoke-ssh: cannot write the chat mock: {e}");
        return false;
    }
    // Deliberately no push responses and no push-capture cleanup: :8090 and
    // :8091 stay closed in this lane, so any installer/push regression fails
    // loudly instead of occasionally serialising behind a responder.
    let container = vm_container(root, "smoke-ssh");
    rm_container(&container); // stale VM from a killed session
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }

    let server_log = iso_dir.join("sshd-server-serial.log");
    let _ = std::fs::remove_file(&server_log);
    let sshd3_log = iso_dir.join("sshd3-serial.log");
    let _ = std::fs::remove_file(&sshd3_log);

    let server_name = match server_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };
    let client_name = match client_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };
    let sshd3_name = match sshd3_disk.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };

    // VM1: serial to the bind-mounted iso dir, guest :2222 published on
    // the container's loopback (VM2's slirp gateway), plus packet 46's
    // one-shot screenshot port :2226 for the third phase.
    let mut server_args = qemu_std_args_fw(
        "/iso/os.iso",
        &format!("tcp:0.0.0.0:{},server,nowait", monitor_port_n(root, 1)),
        "file:/iso/sshd-server-serial.log",
        &[("0.0.0.0", 2222, 2222), ("0.0.0.0", SHOT_PORT, SHOT_PORT)],
    );
    server_args.push("-drive".into());
    server_args.push(format!("file=/iso/{server_name},if=ide,format=raw"));

    // VM2: serial on the container's stdout (the markers xtask reads).
    let mut client_args = qemu_std_args_ex(
        "/iso/os.iso",
        &format!("tcp:127.0.0.1:{},server,nowait", monitor_port(root)),
        "stdio",
        None,
    );
    client_args.push("-drive".into());
    client_args.push(format!("file=/iso/{client_name},if=ide,format=raw"));

    // VM3 (D-57 increment 2): the **ring-3** sshd boot — the `sshd3` ISO with
    // the service ELF and the same key volume. Its guest :2222 is published on
    // container :2223, so the ring-0 proof on :2222 is never touched and the
    // two listeners can never be mistaken for each other.
    let mut sshd3_args = qemu_std_args_fw(
        "/iso/sshd3.iso",
        &format!("tcp:0.0.0.0:{},server,nowait", monitor_port_n(root, 2)),
        "file:/iso/sshd3-serial.log",
        &[
            ("0.0.0.0", SSHD3_HOST_PORT, 2222),
            ("0.0.0.0", SSHD3_SHOT_PORT, SHOT_PORT),
        ],
    );
    sshd3_args.push("-drive".into());
    sshd3_args.push(format!("file=/iso/{sshd3_name},if=ide,format=raw"));

    let server_cmd = format!("qemu-system-x86_64 {}", join_shell_args(&server_args));
    let sshd3_cmd = format!("qemu-system-x86_64 {}", join_shell_args(&sshd3_args));
    let script = format!(
        "{} {} >/dev/null 2>&1 & {} >/dev/null 2>&1 & exec qemu-system-x86_64 \"$@\"",
        mock_loop_prefix(),
        server_cmd,
        sshd3_cmd
    );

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

    // D-57 increment 2: the ring-3 service. Deliberately judged **last** (see
    // the call below): its VM boots a branch that precedes the internet chain,
    // but a slow or broken ring-3 boot must never spend the ring-0 sshd's
    // bounded accept windows, so the proven :2222 phases keep their exact
    // timing and this probe runs after them. The connect mints
    // `SSHD_RING3_ACCEPT_OK`; the banner is read back.

    // OpenSSH interop phase — while the container (and VM1's sshd,
    // now opening its second accept window) is still alive. The real
    // `ssh` runs *inside* the container: guest :2222 is published on
    // that network namespace's loopback, which the host cannot reach,
    // so `docker exec` is the clean way in (no sidecar needed).
    let interop_ok = if client_ok {
        run_openssh_interop(&container, "2222")
    } else {
        eprintln!("smoke-ssh: interop skipped (the client VM's chain failed first)");
        false
    };
    // Packet 46 increment 5: the third/fourth connections of the same boot.
    // The screenshot exec arms :2226 (authenticated, peer-bound) and the PPM
    // is fetched off the raw port; then `reboot` must reach the 8042 reset
    // and exit the server VM (`-no-reboot`).
    let screenshot_ok = if interop_ok {
        run_screenshot_probe(&container, iso_dir, "2222", SHOT_PORT)
    } else {
        eprintln!("smoke-ssh: screenshot skipped (no authenticated interop session)");
        false
    };
    let reboot_ok = if screenshot_ok {
        run_reboot_probe(&container, &server_log, "2222", server_name)
    } else {
        eprintln!("smoke-ssh: reboot skipped (the screenshot phase failed first)");
        false
    };
    if interop_ok {
        // The kernel prints SSHD_INTEROP_OK only after the interop
        // session completed; get it into the bind-mounted serial file
        // before the container is killed.
        let _ = wait_for_file_markers(
            &server_log,
            &["SSHD_INTEROP_OK"],
            Instant::now() + Duration::from_secs(5),
        );
    }

    // D-57 increment 2: the ring-3 service is probed **last**, after every
    // ring-0 :2222 phase. A slow or broken ring-3 boot therefore cannot spend
    // the ring-0 sshd's bounded accept windows, so the proven chain keeps its
    // exact timing. The connect through the container loopback (:2223 → guest
    // :2222) mints `SSHD_RING3_ACCEPT_OK`; the banner is read back from CPL3.
    let ring3_ok = run_ring3_probe(&container, &sshd3_log)
        && run_ring3_sessions(&container, &sshd3_log)
        && run_ring3_commands(&container, &sshd3_log)
        && run_screenshot_probe(
            &container,
            iso_dir,
            &SSHD3_HOST_PORT.to_string(),
            SSHD3_SHOT_PORT,
        )
        && run_reboot_probe(
            &container,
            &sshd3_log,
            &SSHD3_HOST_PORT.to_string(),
            sshd3_name,
        );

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
    // D-57 increment 2: the ring-3 VM's serial, asserted on its own file. The
    // probe already waited for LISTEN_OK; ACCEPT_OK is printed by the service
    // right after the handshake, so give it the same brief tail window.
    let sshd3_ok = wait_for_file_markers(
        &sshd3_log,
        &SSHD3_SERIAL_MARKERS,
        Instant::now() + Duration::from_secs(5),
    );
    let client_serial = collected.join("\n");
    let server_serial = std::fs::read_to_string(&server_log).unwrap_or_default();
    let sshd3_serial = std::fs::read_to_string(&sshd3_log).unwrap_or_default();
    let client_forbidden = forbidden_ssh_serial_marker(&client_serial);
    let server_forbidden = forbidden_ssh_serial_marker(&server_serial);
    let sshd3_forbidden = forbidden_ssh_serial_marker(&sshd3_serial);
    let serials_ok =
        client_forbidden.is_none() && server_forbidden.is_none() && sshd3_forbidden.is_none();
    let positive_ok = client_ok
        && interop_ok
        && screenshot_ok
        && reboot_ok
        && server_ok
        && ring3_ok
        && sshd3_ok
        && serials_ok;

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
            "smoke-ssh: PASS — client {}; server {}; interop OpenSSH echoed {INTEROP_TOKEN}; \
             screenshot PPM over :{SHOT_PORT}; remote reboot reset the VM; ring-3 service {} \
             on :{SSHD3_HOST_PORT}",
            SSH_CLIENT_MARKERS.join(" + "),
            SSH_SERVER_MARKERS.join(" + "),
            SSHD3_SERIAL_MARKERS.join(" + ")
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
    if client_ok && !interop_ok {
        eprintln!(
            "smoke-ssh: FAIL — OpenSSH interop phase failed within {SSH_INTEROP_TIMEOUT:?} \
             (server verdicts are in the serial dump below)"
        );
    }
    if interop_ok && !screenshot_ok {
        eprintln!("smoke-ssh: FAIL — the screenshot exec/fetch phase failed");
    }
    if screenshot_ok && !reboot_ok {
        eprintln!("smoke-ssh: FAIL — the remote reboot did not reset the server VM");
    }
    if !server_ok {
        eprintln!(
            "smoke-ssh: FAIL — server did not print {} in order",
            SSH_SERVER_MARKERS.join(" + ")
        );
    }
    if !ring3_ok || !sshd3_ok {
        eprintln!(
            "smoke-ssh: FAIL — the ring-3 sshd did not print {} (serial dump below)",
            SSHD3_SERIAL_MARKERS.join(" + ")
        );
    }
    if let Some(marker) = client_forbidden {
        eprintln!(
            "smoke-ssh: FAIL — client serial contains forbidden installer/push output {marker:?}"
        );
    }
    if let Some(marker) = server_forbidden {
        eprintln!(
            "smoke-ssh: FAIL — server serial contains forbidden installer/push output {marker:?}"
        );
    }
    if let Some(marker) = sshd3_forbidden {
        eprintln!(
            "smoke-ssh: FAIL — ring-3 serial contains forbidden installer/push output {marker:?}"
        );
    }
    for line in &collected {
        eprintln!("smoke-ssh| {line}");
    }
    for line in server_serial.lines() {
        eprintln!("smoke-ssh|srv| {line}");
    }
    for line in sshd3_serial.lines() {
        eprintln!("smoke-ssh|ring3| {line}");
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
fn docker_ssh_command_with_key(container: &str, port: &str, command: &str, key: &str) -> Command {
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
        "reemplazo@127.0.0.1",
        command,
    ]);
    cmd
}

/// The OpenSSH interop phase of `smoke-ssh`: run a **real** OpenSSH
/// client (the tools container's `ssh`, Debian's own package) against
/// VM1's sshd as its *second* connection, and require the exec output
/// to come back.
///
/// Why `docker exec`: VM1's `-netdev user,...,hostfwd=tcp:0.0.0.0:2222`
/// publishes guest :2222 on the **container's** loopback (that is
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
/// The A3/A5 chat mock without the `exec` tail: the two-VM script needs
/// it in the background beside the server VM (same five connections
/// per port, same `/iso` response files — VM2 is the only VM that
/// posts; `:8098` keeps the A4 SSE proof alive on both VMs). Both VMs boot
/// ordinary, unmarked key volumes and push nothing. There is deliberately no
/// G6 push responder here: `:8090` and `:8091` stay closed so a reintroduced
/// push fails immediately instead of racing a serial mock.
pub(crate) fn mock_loop_prefix() -> String {
    "for i in 1 2 3 4 5; do \
     nc -l -s 127.0.0.1 -p 8099 < /iso/chat-mock-response.txt > /dev/null 2>&1 || true; \
     done & \
     for i in 1 2 3 4 5; do \
     nc -l -s 127.0.0.1 -p 8098 < /iso/chat-mock-sse-response.txt > /dev/null 2>&1 || true; \
     done &"
        .to_string()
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

    use crate::mocks;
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
        let sshd3 = dir.join("sshd3.img");
        write_ssh_smoke_volumes(
            &server,
            &client,
            &sshd3,
            &[0x11; 32],
            &[0x22; 32],
            b"ssh-ed25519 AAAA reemplazo-test\n",
        )
        .expect("the SSH lane's actual volume builder succeeds");

        for (label, path) in [("server", &server), ("client", &client), ("ring3", &sshd3)] {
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

    /// The script asserted here is the same function `run_two_vm_ssh` invokes.
    /// The install lane uses `mocks::mock_loop`; its push pair must remain.
    #[test]
    fn ssh_mock_script_excludes_push_ports_and_install_script_retains_them() {
        let ssh_script = mock_loop_prefix();
        for port in ["8090", "8091"] {
            assert!(
                !ssh_script.contains(port),
                "smoke-ssh mock script unexpectedly contains push port {port}: {ssh_script}"
            );
        }
        assert!(ssh_script.contains("-p 8099"));
        assert!(ssh_script.contains("-p 8098"));

        let install_script = mocks::mock_loop();
        for port in ["8090", "8091"] {
            assert!(
                install_script.contains(&format!("-p {port}")),
                "smoke-install lost its push responder on port {port}"
            );
        }
    }

    /// Hostile serial input goes through the lane's own predicate. Every
    /// forbidden string is independently rejected, including the four shapes
    /// that originally hid behind the two-push setup.
    #[test]
    fn ssh_serial_rejects_git_push_and_every_installer_marker() {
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
    /// fetch, boot, client, server, or OpenSSH-interop evidence.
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
            "GIT_LSREMOTE_OK",
            "GIT_FETCH_OK",
            "SSH_KEXINIT_OK",
            "SSH_KEX_OK",
            "SSHD_LISTEN_OK",
            "SSHD_KEXINIT_OK",
            "SSHD_SESSION_OK",
            "SSHD_INTEROP_OK",
            "SSHD_RING3_LISTEN_OK",
            "SSHD_RING3_ACCEPT_OK",
            "SSHD_RING3_KEXINIT_OK",
            "SSHD_RING3_INTEROP_OK",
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
    /// a reworded `channel.rs`/`power.rs` cannot silently turn the phase into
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

    /// D-57 increment 2: the ring-3 module must be injected into the
    /// **default** GRUB entry, before its `boot`, and never into the
    /// netinstall entry. A module appended after `boot` is silently ignored by
    /// GRUB (the packet-46 tabshell lesson), and one landing in the second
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
    fn ring3_sshd_refuses_bad_signatures_and_answers_the_clients_channel() {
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

    /// A listener whose peer vanished must be reported, never waited on.
    #[test]
    fn a_dead_listener_is_reported_and_reopened() {
        use crate::f15_pins::tests::{block_after, code, index_of};
        let socket = code("kernel/src/userland/socket.rs");
        let accept = block_after(&socket, "pub fn sys_accept(", "socket.rs");
        assert!(
            accept.contains("tcp::State::Listen | tcp::State::SynReceived => return EAGAIN,")
                && accept.contains("_ => return EINVAL,")
                && accept.matches("return EAGAIN").count() == 1,
            "only a socket that can still connect answers EAGAIN"
        );
        assert!(accept.contains("CONNECTED_TIMEOUT_SECS"));
        let close = block_after(&socket, "pub fn sys_close(", "socket.rs");
        let abort = index_of(close, ".abort();", "sys_close");
        assert!(
            close[..abort].contains("stack.poll();") && close[abort..].contains("stack.poll();"),
            "close flushes queued data, then puts the reset on the wire"
        );
        let send = block_after(&socket, "pub fn sys_send(", "socket.rs");
        let queued = index_of(send, "total_sent += n", "sys_send");
        assert!(
            send[queued..].contains("stack.poll();"),
            "the last chunk is offered to the wire before returning"
        );
        let bind = block_after(&socket, "pub fn sys_bind(", "socket.rs");
        assert!(
            index_of(bind, "set_timeout(", "sys_bind") < index_of(bind, "sock.listen(", "sys_bind"),
            "a half-open peer cannot hold the listener"
        );
        let sshd = code("user/sshd/src/main.rs");
        let main = block_after(&sshd, "fn main(", "user/sshd");
        assert!(
            block_after(main, "if conn == sys::EINVAL {", "main").contains("break None;")
                && block_after(main, "let Some(conn) = conn else {", "main")
                    .contains("sys::sock_close2(handle);"),
            "the service closes the dead listener and opens another"
        );
    }

    /// The ring-3 marker list is exactly the lines the CPL3 service mints;
    /// a ring-0 marker sneaking in would let the lane pass without a spawn.
    #[test]
    fn ring3_markers_are_the_service_own_lines() {
        assert_eq!(
            SSHD3_SERIAL_MARKERS,
            [
                "SSHD_RING3_LISTEN_OK",
                "SSHD_RING3_ACCEPT_OK",
                "SSHD_RING3_KEXINIT_OK",
                "SSHD_RING3_INTEROP_OK",
            ]
        );
        assert_eq!(SSHD3_BANNER, b"SSH-2.0-reemplazo_0.1\r\n");
        assert_eq!(SSHD3_BANNER.len(), 23);
        assert_eq!(SSHD3_HOST_PORT, 2223);
    }
}
