//! The userland-facing lanes: `smoke-user` (the ring-3 proofs on the `hello`
//! module), `hwtest` (the hardware bring-up path: sshd behind `hostfwd` plus
//! the netlog serial ring), `shelltest` (the interactive shell entry) and
//! `demo` (the user-mode QEMU repro).

use std::io::Write;
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::build::iso_inner;
use crate::disk::{write_disk_image, write_files_image};
use crate::lane_common::{
    MarkerAction, SMOKE_USER_TIMEOUT, boot_assert, monitor_port, spawn_line_reader, vm_container,
};
use crate::lane_ssh::{SSHD_GUEST_PORT, SSHD_HOST_PORT, run_openssh_interop, run_openssh_sh};
use crate::qemu::{qemu_std_args_ex, qemu_std_args_fw, rm_container};
use crate::{TOOLS_IMAGE, sh};

/// The `smoke-user` chain, in emission order: the unchanged plain boot chain
/// through `SHELL_OK`, then the ring-3 proofs (ELF load, compositor, console,
/// shell, FS/save, surface, window, net, one real HMP key, scheduling).
pub(crate) const SMOKE_USER_MARKERS: [&str; 52] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "NET_OK",
    "PING_OK",
    "DHCP_OK",
    "DNS_OK",
    "TCP_OK",
    "TLS_OK",
    "HTTP_OK",
    "SSH_KEXINIT_OK",
    "SSH_KEX_OK",
    "INT_OK",
    "SHELL_OK",
    "ELF_OK",
    "gfx: ring-3 compositor installed",
    "USER_RUN_OK",
    "SYSCALL_OK",
    // Hito 3: the user process proves the VGA service round-trip and
    // serves its own prompt before handing control back to PID0.
    "USER_CONSOLE_OK",
    "USER_SHELL_OK",
    // Hito 4: the user process proves the FS syscalls (including the
    // fail-closed path/fd cases) and a save with its byte-exact
    // read-back before handing control back to PID0.
    "USER_FS_OK",
    "USER_SAVE_OK",
    // UAL-4b: ordinary CPL3 pixel stores are sampled through the surface's
    // physical frames; stale handles/VAs and both memory budgets fail closed.
    "USER_SURFACE_OK",
    // UAL-5: a mapped CPL3 surface becomes a compositor window; present is
    // bounded and stale/malformed/unmapped/too-small inputs fail closed.
    "USER_WINDOW_OK",
    // G2 / UAL-10: the GPUI-shaped API paints the fixed scene, reads the
    // surface's physical frames back pixel-exactly, presents and destroys.
    "USER_GPUI_OK",
    // ABI 74–76: the global clipboard round-trip (set → byte-exact get →
    // too-small get refused untouched → oversized set refused, selection
    // intact → replace → clear), all from CPL3.
    "CLIPBOARD_OK",
    // Hito 5: the same CPL3 process resolves the mock's DNS address,
    // sends to the TCP mock over syscalls 16-19 and compares the reply
    // before calling exit(0).
    "USER_NET_OK",
    // S3: a second ring-3 process (the same `hello` module) writes a known
    // payload to an inherited pipe end; the parent reads it to EOF, compares
    // byte-exactly, observes the child's exit status and refuses the wrong
    // end / a foreign fd / a closed fd.
    "USER_PIPE_OK",
    // Issue #78: a child started with a map (94) has pipes as its 0 and 1, sees
    // its input end, and has no other pipe of its parent.
    "USER_STDIO_OK",
    // D6 + UAL-8: PIT-preempted threads, per-thread FS bases, join and futex.
    "USER_THREAD_OK",
    "USER_FUTEX_OK",
    // Issue #88: two threads of one program add into one counter; the total is exact.
    "USER_THREADS_TALLY_OK",
    // Issue #88: two threads write their own records into one file.
    "USER_THREADS_FILE_OK",
    // Issue #88: a disk load does not stop a sibling thread.
    "USER_THREADS_DISK_OK",
    // Issue #78: what that sibling unmaps or closes meanwhile is not used after it.
    "USER_THREADS_STALE_OK",
    // Issue #66: while a read waits for the disk, a sibling unmaps its buffer,
    // closes its descriptor, or writes the file anew.
    "USER_THREADS_WAIT_OK",
    // Issue #66: two threads map and release memory; no page is in two mappings.
    "USER_THREADS_MEM_OK",
    // Issue #66: two threads open, bind and close listeners in one table.
    "USER_THREADS_SOCK_OK",
    // Issue #66: one thread sends and another receives on one connection.
    "USER_THREADS_CONN_OK",
    // UAL-6: an empty-queue bounded wait, then a real HMP `a` key.
    "USER_EVENT_WAITING",
    "USER_EVENT_OK",
    "USER_RETURN_OK",
    "SCHED_RR_OK",
    "USER_YIELD_OK",
    "USER_FAULT_OK",
    // Issue #29: the fault proof child has no parent and no other Ready
    // process; the kernel now refuses honestly (named marker + halt)
    // instead of resuming PID0's zeroed idle frame with RSP=0.
    "USER_FAULT_NOPARENT",
];

/// The `smoke-user` **std step**'s marker chain (issue #17), in emission
/// order: the network-free `demo` boot prefix (the same nine boot markers
/// `stdhello-test` asserts), the ELF/entry proof, then the markers
/// the patched-`std` consumer prints itself (`STD_RT_OK` comes from `std-rt`,
/// which it starts), then the kernel's exit marker. The consumer is `user/stdpal/examples/std-smoke.rs`, staged
/// through `user/stdpal/link-harness/run.py --emit` — the ONE link gate
/// (issue #11) — so a `e_entry=0` husk can never reach this chain.
pub(crate) const SMOKE_USER_STD_MARKERS: [&str; 41] = [
    "BOOT_OK",
    "VGA_OK",
    "FB_OK",
    "MEM_OK",
    "ALLOC_OK",
    "RTC_OK",
    "PCI_OK",
    "USB_KBD_OK",
    "E1000_OK",
    "ELF_OK",
    "USER_RUN_OK",
    "STD_LINKED_FORMAT_OK",
    "STD_LINKED_ALLOC_OK",
    "STD_LINKED_FS_OK",
    "STD_LINKED_THREAD_OK",
    "STD_LINKED_TIME_OK",
    "STD_ALLOC_ARENA_OK",
    "STD_ALLOC_PIECES_OK",
    "STD_STDERR_OK",
    "STD_HASHMAP_OK",
    "STD_STDIN_WAITING",
    "STD_STDIN_OK",
    "STD_ARGS_OK",
    "STD_SYNC_OK",
    "STD_BARRIER_OK",
    "STD_RT_OK",
    "STD_PROCESS_OK",
    "STD_PIPE_OK",
    "STD_PIPE_FULL_OK",
    "STD_OUTPUT_OK",
    "STD_EXISTING_PIPE_OK",
    "STD_FILE_STDIO_OK",
    "STD_FULL_FILE_OK",
    "STD_FULL_OPEN_OK",
    "STD_PATHS_OK",
    "STD_ENV_OK",
    "STD_CLONE_OK",
    "STD_STDIN_LONG_OK",
    "STD_ARGS_MANY_OK",
    "STD_LINKED_EXIT_OK",
    "USER_RETURN_OK",
];

/// The examples of `user/stdpal` in the std step's image, and the module file of
/// each. The kernel boots `init` and leaves `hello` to be started as `/CHILD.ELF`.
const SMOKE_USER_STD_MODULES: [(&str, &str); 2] =
    [("std-smoke", "init.elf"), ("std-rt", "hello.elf")];

/// The std step's `grub.cfg`: the staged one with the modules it lacks. `None`
/// without a place to put them.
fn std_grub_cfg(mut cfg: String) -> Option<String> {
    for line in [
        "module2 /boot/init.elf init",
        "module2 /boot/demo.flag demo",
    ] {
        if !cfg.contains(line) {
            cfg = cfg.replacen("    boot\n", &format!("    {line}\n    boot\n"), 1);
        }
        if !cfg.contains(line) {
            return None;
        }
    }
    Some(cfg)
}

/// What the std step types at `STD_STDIN_WAITING`, as QEMU's key names: `TYPED`
/// in `user/stdpal/examples/std-smoke.rs`, and Enter.
const SMOKE_USER_STD_KEYS: [&str; 3] = ["4", "2", "ret"];

pub(crate) fn smoke_user(root: &Path) -> bool {
    let markers: Vec<&str> = SMOKE_USER_MARKERS.to_vec();
    let Some(waiting_index) = markers
        .iter()
        .position(|marker| *marker == "USER_EVENT_WAITING")
    else {
        eprintln!("smoke-user: USER_EVENT_WAITING is missing from the marker list");
        return false;
    };
    let actions = [(waiting_index, MarkerAction::SendKey("a"))];
    if !iso_inner(root, false, true, false, false) {
        return false;
    }
    // Issue #88: a disk with the file store's partition, so the store mounts
    // and a file read can really wait for the disk.
    let disk = root.join("target/iso-root/disk-store.img");
    if let Err(e) = write_files_image(&disk, &[]) {
        eprintln!("smoke-user: cannot create the store disk: {e}");
        return false;
    }
    // Issue #17: after the ordinary ring-3 chain passes, the same lane
    // boots a patched-`std` consumer end to end (`smoke_user_std` below);
    // the two boots are one `smoke-user` run, so the gate hole cannot
    // stay open behind a green first boot.
    boot_assert(
        root,
        "smoke-user",
        &markers,
        &[],
        &actions,
        SMOKE_USER_TIMEOUT,
        &[disk.as_path()],
        &[],
        true,
    ) && smoke_user_std(root)
}

/// Issue #17's step: boot a **patched-`std` ring-3 binary** end to end
/// and observe `format!`, allocation, an FS write/read round-trip,
/// `std::thread::spawn`/`join` with issue #2's per-thread key values,
/// stderr, `HashMap`, a typed line on stdin, arguments, the locks and channels
/// between threads, and the exit path — the proof `smoke-user`'s own `hello` module (no `std`)
/// can never give.
///
/// The consumer (`user/stdpal/examples/std-smoke.rs`) is built by
/// `user/stdpal/link-harness/run.py --emit`, which runs the ONE link
/// gate (non-zero `e_entry`, 64 KiB floor, the `std-linked.ld` overlay is
/// the only accepted script) and the ISA scan before the ELF is written
/// as the `init` module, which the kernel boots before `hello`. The `hello`
/// slot gets `examples/std-rt.rs`, a program with an ordinary `fn main` that
/// the consumer starts as `/CHILD.ELF`. The ISO is then restaged with the
/// network-free `demo` flag — the same flag `iso_stdhello` uses — and
/// reassembled by `grub-mkrescue` in the tools container, because a
/// module added after `grub-mkrescue` is not in the image (the build.rs
/// contract, restated here for the post-boot restage).
///
/// `STD_SMOKE_FAIL` is a forbidden line: the consumer's own fail-closed
/// report turns the boot red instead of letting `USER_RETURN_OK` (which
/// the kernel prints for *every* exit code) mask it.
fn smoke_user_std(root: &Path) -> bool {
    let uroot = match crate::lane_common::userland_root(root) {
        Ok(path) => path,
        Err(e) => {
            eprintln!("smoke-user-std: {e}");
            return false;
        }
    };
    let stdpal = uroot.join("user/stdpal");
    let iso_root = root.join("target/iso-root");
    let run_py = stdpal.join("link-harness/run.py");
    let run_str = run_py.display().to_string();
    for (example, module) in SMOKE_USER_STD_MODULES {
        let emit = iso_root.join("boot").join(module);
        let emit_str = emit.display().to_string();
        if !sh(
            root,
            "python3",
            &[&run_str, "--emit", &emit_str, "--example", example],
        ) {
            eprintln!("smoke-user-std: the link gate did not accept {example}");
            return false;
        }
    }
    // Network-free `demo` flag: the consumer proves `std`, not the net
    // stack (the same staging `iso_inner`'s demo branch performs, done
    // here because the lane may only restage after the first boot).
    if let Err(e) = std::fs::write(iso_root.join("boot/demo.flag"), b"demo") {
        eprintln!("smoke-user-std: cannot write demo.flag: {e}");
        return false;
    }
    let cfg_path = iso_root.join("boot/grub/grub.cfg");
    let cfg = match std::fs::read_to_string(&cfg_path) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("smoke-user-std: cannot read {}: {e}", cfg_path.display());
            return false;
        }
    };
    if !cfg.contains("module2 /boot/hello.elf hello") {
        eprintln!("smoke-user-std: the staged grub.cfg carries no hello module");
        return false;
    }
    let Some(cfg) = std_grub_cfg(cfg) else {
        eprintln!("smoke-user-std: base grub.cfg has no boot insertion point");
        return false;
    };
    if let Err(e) = std::fs::write(&cfg_path, cfg) {
        eprintln!("smoke-user-std: cannot write {}: {e}", cfg_path.display());
        return false;
    }
    // Reassemble the image from the restaged tree (grub-mkrescue always
    // runs in the tools container — the build.rs backend contract).
    //
    // The previous `os.iso` must go first: mkrescue writes its output
    // *inside* the tree it packs (`-o /work/os.iso /work`), so a
    // pre-existing image is enumerated mid-write — libisofs's "Size of
    // file /work/os.iso has changed" MISHAP, xorriso SORRY 32. The
    // original build never hits this because `iso_inner_ex` starts from
    // a removed `target/iso-root`.
    if let Err(e) = std::fs::remove_file(iso_root.join("os.iso")) {
        eprintln!("smoke-user-std: cannot remove the previous os.iso: {e}");
        return false;
    }
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }
    let work = format!("{}:/work", iso_root.display());
    if !sh(
        root,
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &work,
            TOOLS_IMAGE,
            "grub-mkrescue",
            "-o",
            "/work/os.iso",
            "/work",
        ],
    ) {
        eprintln!("smoke-user-std: grub-mkrescue failed");
        return false;
    }
    let Some(waiting_index) = SMOKE_USER_STD_MARKERS
        .iter()
        .position(|marker| *marker == "STD_STDIN_WAITING")
    else {
        eprintln!("smoke-user-std: STD_STDIN_WAITING is missing from the marker list");
        return false;
    };
    let actions = SMOKE_USER_STD_KEYS.map(|key| (waiting_index, MarkerAction::SendKey(key)));
    boot_assert(
        root,
        "smoke-user-std",
        &SMOKE_USER_STD_MARKERS,
        &["STD_SMOKE_FAIL"],
        &actions,
        SMOKE_USER_TIMEOUT,
        &[],
        &[],
        false,
    )
}

/// `cargo xtask hwtest` — prove the **hardware bring-up path** in
/// QEMU: the ISO carries the `sshd` multiboot2 module, so the kernel
/// skips the smoke chain, takes a static address (plus the slirp one,
/// so `hostfwd` reaches it), serves sshd on guest :22 and serves
/// **netlog** on guest :2224 (the serial ring over TCP); xtask then
/// runs the container's **real OpenSSH client** through
/// `hostfwd=tcp:0.0.0.0:2223-:22` and requires the exec output,
/// and connects to `hostfwd=tcp:0.0.0.0:2224-:2224` to require the
/// known boot lines out of the netlog stream (`hwtest: netlog PASS
/// — <n> bytes`). Both are required for this harness to PASS. The
/// server's serial (with every drop/auth reason — the exact
/// diagnosis the real MacBook needs) is printed live as `hwtest| …`.
pub(crate) fn hwtest(root: &Path) -> bool {
    if !iso_inner(root, true, false, false, false) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let container = vm_container(root, "hwtest");
    rm_container(&container); // stale VM from a killed session
    if !sh(root, "docker", &["build", "-t", TOOLS_IMAGE, "tools"]) {
        return false;
    }
    let args = qemu_std_args_fw(
        "/iso/os.iso",
        &format!("tcp:127.0.0.1:{},server,nowait", monitor_port(root)),
        "stdio",
        // Two forwards on the same slirp netdev: the sshd repro
        // harness (:2223 → guest :22) and netlog (:2224 → guest
        // :2224, the serial ring over TCP).
        &[
            ("0.0.0.0", SSHD_HOST_PORT, SSHD_GUEST_PORT),
            ("0.0.0.0", 2224, 2224),
        ],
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
        String::from("exec qemu-system-x86_64 \"$@\""),
        "qemu-system-x86_64".into(),
    ];
    docker_args.extend(args.iter().cloned());
    let mut child = match Command::new("docker")
        .args(&docker_args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("xtask hwtest: cannot start docker: {e}");
            rm_container(&container);
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let mut collected: Vec<String> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut listening = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("hwtest| {line}");
        collected.push(line.clone());
        if line.contains("SSHD_LISTEN_OK") {
            listening = true;
            break;
        }
        if line.contains("FATAL") {
            break;
        }
    }
    let mut ok = false;
    let mut netlog_ok = false;
    if listening {
        // 0. netlog first (milestone netlog): the serial ring served
        //    over TCP on guest :2224. The kernel is inside the sshd
        //    accept window below — polling the stack, which is exactly
        //    what pumps the ring — so the history (boot lines) plus a
        //    live tail are available right now.
        match netlog_probe(&container) {
            Ok(bytes) => {
                netlog_ok = true;
                println!("hwtest: netlog PASS — {bytes} bytes over 2 sessions");
            }
            Err(e) => eprintln!("hwtest: netlog FAIL — {e}"),
        }
        // Rapid-fire fast clients with no settle time, then one reading
        // session: the listener must recover from *every* fast client's
        // state transition, not only from a spaced pair.
        if netlog_ok {
            match netlog_rapid_probe(&container) {
                Ok(bytes) => println!(
                    "hwtest: netlog rapid PASS — {bytes} bytes after 3 back-to-back fast clients"
                ),
                Err(e) => {
                    eprintln!("hwtest: netlog rapid FAIL — {e}");
                    netlog_ok = false;
                }
            }
        }
        // 1. An abrupt mid-KEX connection (open the TCP stream, say
        //    nothing, hang up): the server's step deadline fires and
        //    stores the failure reason — the input the banner replay
        //    below must surface. Keeps the failure path exercised on
        //    every run.
        let _ = Command::new("docker")
            .args([
                "exec",
                &container,
                "bash",
                "-c",
                "exec 3<>/dev/tcp/127.0.0.1/2223 && sleep 0.3 && exec 3>&-",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // 2. Let the server's step deadline (STEP_DEADLINE_MS = 10 s)
        //    fire before the next connection.
        std::thread::sleep(Duration::from_secs(12));
        // 3. Drain the server's serial CONTINUOUSLY while the interop
        //    runs: each failed attempt's reason (step deadline = 10 s)
        //    must land in this log even when it fires seconds later.
        eprintln!("hwtest-diag: collector starting");
        let collector = std::thread::spawn(move || {
            let mut during = Vec::new();
            let mut quiet = 0u32;
            loop {
                match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(line) => {
                        quiet = 0;
                        println!("hwtest| {line}");
                        during.push(line);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        quiet += 1;
                        // The interop's last phase can be quiet; stop
                        // only after 30 s of silence (well past it).
                        if quiet >= 15 {
                            eprintln!("hwtest-diag: collector quiet-exit");
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        eprintln!("hwtest-diag: collector DISCONNECTED (all senders gone)");
                        break;
                    }
                }
            }
            during
        });
        // The live-hardware concurrency pattern: a netlog reader connects
        // and HOLDS while both OpenSSH phases run — its stream must carry
        // the sessions' live lines (the exact observation that failed on
        // the MacBook: a live sshd session's prints never reached :2224).
        let concurrent = if netlog_ok {
            match netlog_concurrent_start(&container) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("hwtest: netlog concurrent FAIL (start) — {e}");
                    netlog_ok = false;
                    false
                }
            }
        } else {
            false
        };
        ok = run_openssh_interop(&container, "2223");
        // Remote console: only meaningful once the interop proved the
        // auth/exec path; two extra exec sessions on the same server.
        if ok {
            ok = run_openssh_sh(&container, "2223");
        }
        if concurrent {
            match netlog_concurrent_assert(&container) {
                Ok(bytes) => println!(
                    "hwtest: netlog concurrent PASS — {bytes} bytes incl. the live session lines"
                ),
                Err(e) => {
                    eprintln!("hwtest: netlog concurrent FAIL — {e}");
                    netlog_ok = false;
                }
            }
        }
        if let Ok(extra) = collector.join() {
            eprintln!("hwtest-diag: collector delivered {} lines", extra.len());
            collected.extend(extra);
        } else {
            eprintln!("hwtest-diag: collector panicked");
        }
    } else {
        eprintln!("hwtest: the kernel never printed SSHD_LISTEN_OK");
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if ok && netlog_ok {
        println!(
            "hwtest: PASS — real OpenSSH authenticated over hostfwd; netlog served the serial ring"
        );
    } else if ok {
        eprintln!("hwtest: FAIL — OpenSSH interop passed but netlog did not (see above)");
    } else {
        eprintln!("hwtest: FAIL — see the hwtest| server lines above");
        for line in &collected {
            if line.contains("sshd") || line.contains("FATAL") || line.contains("hw:") {
                eprintln!("hwtest| {line}");
            }
        }
    }
    ok && netlog_ok
}
/// One netlog session: connect to the guest's serial-over-TCP port
/// from **inside** the container (`hostfwd=tcp:0.0.0.0:2224-:2224`
/// binds the container's own interfaces, so `/dev/tcp/127.0.0.1:2224`
/// reaches it) and read for `secs` bounded seconds — the stream never
/// ends on its own (the server keeps streaming the live tail until
/// the client hangs up, which is what `timeout … cat` does), so the
/// timeout kill is the *expected* end of an open-ended stream and the
/// verdict is the content, not the exit status.
///
/// Returns the byte count when the stream carries a known boot line
/// (`hw: bring-up mode` or `BOOT_OK`); a detailed error — bytes
/// received plus the first lines — otherwise. `session` names the
/// attempt in the error (the second connection is the regression the
/// live hardware hit: after one client comes and goes the service
/// must still deliver bytes to the next one).
pub(crate) fn netlog_session(container: &str, session: &str, secs: u32) -> Result<usize, String> {
    // bash provides /dev/tcp (the same idiom the sshd phases use),
    // coreutils provides `timeout`. Exit 11 = connect refused.
    let script = format!("exec 3<>/dev/tcp/127.0.0.1/2224 || exit 11; timeout {secs} cat <&3");
    let out = match Command::new("docker")
        .args(["exec", container, "bash", "-c", &script])
        .output()
    {
        Ok(out) => out,
        Err(e) => return Err(format!("{session}: cannot run docker exec: {e}")),
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.stdout.is_empty() {
        return Err(format!(
            "{session}: 0 bytes received (status: {}; stderr: {})",
            out.status,
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    if !text.contains("hw: bring-up mode") && !text.contains("BOOT_OK") {
        let head: String = text.lines().take(8).map(|l| format!("  {l}\n")).collect();
        return Err(format!(
            "{session}: {} bytes received but no known boot line; first lines:\n{head}",
            out.stdout.len()
        ));
    }
    Ok(out.stdout.len())
}

/// The netlog phase: **two fast connect-and-hang-up rounds** followed
/// by **two reading sessions** against the guest's serial-over-TCP
/// port.
///
/// The fast rounds are what `nc -z` does on the live MacBook: the
/// handshake's final ACK and the FIN arrive back-to-back, and with
/// the accept loop napping between IRQ0 ticks the server can process
/// both in a *single* stack poll — it then never observes
/// `Established` and, with the old `pump`, never re-listens (the
/// session-reset was gated on `netlog_streaming`). Every later
/// connection was refused → "0 bytes". The reading sessions prove the
/// normal history-then-tail stream works *after* those fast clients
/// came and went (session 2 is the reconnect the single-session
/// harness never covered).
///
/// Returns the total byte count across both reading sessions; a
/// detailed error naming the failing phase otherwise.
pub(crate) fn netlog_probe(container: &str) -> Result<usize, String> {
    // Fast connect + immediate close, no read: two rounds (if the
    // first wedges the listener, the second round's refused connect
    // is the error that reports it). Exit 11 = connect refused.
    for round in 1..=2 {
        let script = "exec 3<>/dev/tcp/127.0.0.1/2224 || exit 11; exec 3>&-";
        let out = Command::new("docker")
            .args(["exec", container, "bash", "-c", script])
            .output()
            .map_err(|e| format!("fast close {round}: cannot run docker exec: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "fast close {round}: connect failed (status: {}; stderr: {}) — the listener died after a previous client came and went",
                out.status,
                stderr.trim()
            ));
        }
        // Let the server's next poll (≤ one IRQ0 tick away) process
        // our FIN and re-listen before dialing again: without the
        // fix this sleep cannot help (nothing ever re-listens), with
        // it 500 ms is a 50× margin over the ~10 ms poll cadence.
        std::thread::sleep(Duration::from_millis(500));
    }
    let first = netlog_session(container, "session 1", 4)?;
    // Give the server one poll round to process our FIN and re-listen
    // before dialing again (a same-instant reconnect would race the
    // state machine rather than test it).
    std::thread::sleep(Duration::from_secs(1));
    let second = netlog_session(container, "session 2", 8)?;
    Ok(first + second)
}

/// Rapid-fire fast clients (the live-hardware pattern: the MacBook run
/// had *many* quick connects with no settle time between them) followed
/// by one reading session. The three connects land back-to-back with
/// **no** sleep between them — harsher than the 500 ms-spaced rounds in
/// [`netlog_probe`] — and the reader that follows must still receive the
/// history: a listener wedged by any of the fast clients' state
/// transitions fails here, and the error names the round that broke it.
pub(crate) fn netlog_rapid_probe(container: &str) -> Result<usize, String> {
    for round in 1..=3 {
        let script = "exec 3<>/dev/tcp/127.0.0.1/2224 || exit 11; exec 3>&-";
        let out = Command::new("docker")
            .args(["exec", container, "bash", "-c", script])
            .output()
            .map_err(|e| format!("rapid close {round}: cannot run docker exec: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "rapid close {round}: connect failed (status: {}; stderr: {}) — the listener did not recover from the previous fast client",
                out.status,
                stderr.trim()
            ));
        }
    }
    // One settle tick (a single poll round) before the reading session:
    // the last fast client's FIN must be processed and the listener
    // re-armed, exactly the recovery the reading session then proves.
    std::thread::sleep(Duration::from_millis(300));
    netlog_session(container, "rapid session", 8)
}

/// Where the held concurrent reader buffers its stream (inside the
/// tools container — the same filesystem the later `docker exec cat`
/// reads back).
const NETLOG_CONCURRENT_FILE: &str = "/tmp/netlog-concurrent.txt";

/// Start the **held** netlog reader of the concurrency probe: a
/// detached `cat` connected to guest :2224 that stays connected across
/// the whole OpenSSH phase (the exact client the live run used —
/// `nc` with stdin held open). Returns after the connection had a
/// settle tick to establish; [`netlog_concurrent_assert`] reads the
/// stream back once the ssh phases are done.
pub(crate) fn netlog_concurrent_start(container: &str) -> Result<(), String> {
    let script = format!(
        "rm -f {f}; exec 3<>/dev/tcp/127.0.0.1/2224 || exit 11; timeout 120 cat <&3 > {f}",
        f = NETLOG_CONCURRENT_FILE
    );
    let out = Command::new("docker")
        .args(["exec", "-d", container, "bash", "-c", &script])
        .output()
        .map_err(|e| format!("concurrent start: cannot run docker exec: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "concurrent start: docker exec refused (status: {}; stderr: {})",
            out.status,
            stderr.trim()
        ));
    }
    // One settle tick so the reader's TCP handshake is established
    // before the first ssh phase dials: everything the sessions print
    // after this point must reach the held client as the live tail.
    std::thread::sleep(Duration::from_millis(800));
    Ok(())
}

/// Assert the held reader's stream: it must carry the ssh sessions'
/// **live** lines. No `sshd: session complete` exists in the history at
/// the moment the reader connects (the netlog probes never run ssh), so
/// every occurrence in this stream is a line printed *while the reader
/// held* — the live tail the MacBook run never produced (a concurrent
/// sshd session's prints never reached :2224).
pub(crate) fn netlog_concurrent_assert(container: &str) -> Result<usize, String> {
    // Let the last prints drain through the ~10 ms poll cadence and the
    // segment emission before reading the file back.
    std::thread::sleep(Duration::from_secs(2));
    let out = Command::new("docker")
        .args(["exec", container, "cat", NETLOG_CONCURRENT_FILE])
        .output()
        .map_err(|e| format!("concurrent assert: cannot run docker exec: {e}"))?;
    if out.stdout.is_empty() {
        return Err(
            "concurrent assert: 0 bytes — the held client received nothing while the ssh sessions ran (the live defect)".to_string(),
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let completes = text.matches("sshd: session complete").count();
    if completes < 2 {
        return Err(format!(
            "concurrent assert: only {completes} live `session complete` lines reached the held client (want the interop's and both sh sessions') — the tail stalled; got {} bytes",
            out.stdout.len()
        ));
    }
    if !text.contains("SSHD_INTEROP_OK") {
        return Err(format!(
            "concurrent assert: the interop's final marker never reached the held client; got {} bytes",
            out.stdout.len()
        ));
    }
    // First-hand evidence for the report: the live lines the held client
    // actually received (everything printed after its connect).
    for line in text
        .lines()
        .filter(|l| l.contains("session complete") || l.contains("SSHD_"))
        .take(6)
    {
        eprintln!("hwtest: netlog concurrent| {line}");
    }
    Ok(out.stdout.len())
}
/// QEMU repro of the hardware `reemplazo-shell` GRUB entry: boots the
/// shell-mode ISO (a `shell` module flag — no sshd, no user ELF, no
/// network chain), waits for the prompt, types `echo SHELLTEST_OK`
/// through the HMP monitor and requires the echo builtin's **exact
/// output line** — the same rule as `KEYBOARD_OK`, so the keystroke
/// echo alone cannot satisfy it. Proves boot → shell-mode entry →
/// prompt → line discipline → builtin dispatch end to end.
pub(crate) fn shelltest(root: &Path) -> bool {
    if !iso_inner(root, false, false, false, true) {
        return false;
    }
    let iso_root = root.join("target/iso-root");
    let container = vm_container(root, "shelltest");
    rm_container(&container);
    // Docker backend: publish the monitor to the host loopback exactly
    // like `qemu_invocation` — QEMU binds the container's 0.0.0.0 and
    // `-p` forwards it, so `type_line` can reach it from the host.
    let port = monitor_port(root);
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "-i".to_string(),
        "--name".to_string(),
        container.clone(),
        "-v".to_string(),
        format!("{}:/iso", iso_root.display()),
        "-p".to_string(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.to_string(),
        "qemu-system-x86_64".to_string(),
    ];
    args.extend(qemu_std_args_ex("/iso/os.iso", &monitor, "stdio", None));
    let mut child = match Command::new("docker")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("shelltest: docker: {e}");
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut entered = false;
    let mut typed = false;
    let mut ok = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("shelltest| {line}");
        if !entered && line.contains("hw: interactive shell") {
            entered = true;
            // Let the prompt settle, then type through the monitor.
            std::thread::sleep(Duration::from_millis(1500));
            typed = type_line(
                root,
                "echo SHELLTEST_OK",
                Instant::now() + Duration::from_secs(10),
            );
        }
        if typed && line.trim_end() == "SHELLTEST_OK" {
            ok = true;
            break;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if !entered {
        eprintln!("shelltest: the interactive-shell marker never appeared");
    } else if !typed {
        eprintln!("shelltest: could not type into the QEMU monitor");
    }
    ok
}
/// Userland smoke: boots the dedicated ISO with the `hello` userland
/// module and asserts the hito-1 markers (ELF_OK, USER_RUN_OK,
/// SYSCALL_OK, USER_RETURN_OK) plus hito 2 (SCHED_RR_OK, USER_YIELD_OK,
/// USER_FAULT_OK) after the unchanged boot chain.
/// QEMU repro of the MacBook `reemplazo-user` GRUB entry (hello+demo,
/// no sshd): prints the full serial so a triple fault / hang is visible.
pub(crate) fn demo_qemu(root: &Path) -> bool {
    if !iso_inner(root, false, true, true, false) {
        return false;
    }
    let iso_root = root.join("target/iso-root");
    // The same FAT16 image the FS milestones use: its installer magic
    // exercises the boot proofs that run before the demo branch.
    let disk = iso_root.join("disk.img");
    if let Err(e) = write_disk_image(&disk) {
        eprintln!("demo: cannot create the disk image: {e}");
        return false;
    }
    let container = vm_container(root, "demo");
    rm_container(&container);
    let port = monitor_port(root);
    let monitor = format!("tcp:0.0.0.0:{port},server,nowait");
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "-i".to_string(),
        "--name".to_string(),
        container.clone(),
        "-v".to_string(),
        format!("{}:/iso", iso_root.display()),
        // Publish the monitor so the typing phase can reach it (the
        // same pattern as `qemu_invocation` / `shelltest`).
        "-p".to_string(),
        format!("127.0.0.1:{port}:{port}"),
        TOOLS_IMAGE.to_string(),
        "qemu-system-x86_64".to_string(),
    ];
    args.extend(qemu_std_args_ex("/iso/os.iso", &monitor, "stdio", None));
    args.push("-drive".to_string());
    args.push("file=/iso/disk.img,if=ide,format=raw".to_string());
    let mut child = match Command::new("docker")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("demo: docker: {e}");
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut ok = false;
    let mut typed = false;
    let mut answered = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("demo| {line}");
        if line.contains("demo mode") || line.contains("USER_RUN_OK") {
            ok = true;
        }
        // Once the user process serves its prompt, one command: its exact
        // output line proves the keyboard, `Read` and `Write` from ring 3.
        // The echo of the typed line has the command before the text.
        if ok && !typed && line.contains("USER_SHELL_OK") {
            std::thread::sleep(Duration::from_millis(1500));
            typed = type_line_paced(
                root,
                "echo DEMO_SHELL_OK",
                RING3_KEY_PAUSE,
                Instant::now() + Duration::from_secs(10),
            );
        }
        if typed && is_demo_answer(&line) {
            answered = true;
            break;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if !answered {
        eprintln!("demo: the user shell never answered (typed={typed})");
    }
    ok && answered
}

/// Whether a serial line is the demo's answer. The kernel echoes the typed
/// line after the prompt and ends it at Enter, so the answer is alone on its
/// line; a line with more in it is the echo, also when a key of it was lost.
fn is_demo_answer(line: &str) -> bool {
    line.trim_end() == "DEMO_SHELL_OK"
}

/// The pause after each key for a ring-3 program that reads the console and
/// sleeps between reads. The user shell reads one key event every 20 ms, QEMU
/// sends one every 10 ms, and its USB keyboard keeps 16: a line sent at once
/// loses keys, Enter among them.
const RING3_KEY_PAUSE: Duration = Duration::from_millis(250);

/// Map one ASCII char to QEMU's `QKeyCode` name (`sendkey <key>`):
/// letters and digits as-is, `spc` space, `minus`/`dot`/`slash`, `:`
/// as `shift-semicolon`, and `shift-<key>` for uppercase and `_`. Unknown characters fail the
/// caller instead of silently typing the wrong line.
pub(crate) fn key_names(line: &str) -> Option<Vec<String>> {
    let mut keys = Vec::new();
    for ch in line.chars() {
        keys.push(match ch {
            'a'..='z' | '0'..='9' => ch.to_string(),
            'A'..='Z' => format!("shift-{}", ch.to_ascii_lowercase()),
            ' ' => "spc".into(),
            '-' => "minus".into(),
            '_' => "shift-minus".into(),
            '.' => "dot".into(),
            '/' => "slash".into(),
            ':' => "shift-semicolon".into(),
            _ => return None,
        });
    }
    keys.push("ret".into()); // Enter executes the line
    Some(keys)
}

/// Type an arbitrary line into the guest through the HMP monitor
/// (bounded connect — the monitor may not be listening yet). Unlike
/// [`type_echo_command`] this is not hardcoded to one command.
pub(crate) fn type_line(root: &Path, line: &str, deadline: Instant) -> bool {
    type_line_paced(root, line, Duration::ZERO, deadline)
}

/// [`type_line`] with a pause after each key. `deadline` is for the connection
/// alone.
fn type_line_paced(root: &Path, line: &str, pause: Duration, deadline: Instant) -> bool {
    let Some(keys) = key_names(line) else {
        eprintln!("shelltest: no QKeyCode for a character in {line:?}");
        return false;
    };
    let addr = ("127.0.0.1", monitor_port(root));
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(s) => break s,
            Err(_e) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("shelltest: monitor unreachable: {e}");
                return false;
            }
        }
    };
    for key in keys {
        if let Err(e) = writeln!(stream, "sendkey {key}") {
            eprintln!("shelltest: monitor write failed: {e}");
            return false;
        }
        std::thread::sleep(pause);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_answer_is_alone_on_its_line() {
        assert!(is_demo_answer("DEMO_SHELL_OK"));
        assert!(is_demo_answer("DEMO_SHELL_OK\r"));
        assert!(!is_demo_answer("ushell> echo DEMO_SHELL_OK"));
        // The echo of a line that lost its space.
        assert!(!is_demo_answer("ushell> echoDEMO_SHELL_OK"));
        assert!(!is_demo_answer("DEMO_SHELL_OK is typed"));
    }
    use crate::lane_smoke::BASE_MARKERS;

    /// The ring-3 half of [`SMOKE_USER_MARKERS`], after the boot chain.
    const RING3_TAIL: [&str; 32] = [
        "ELF_OK",
        "gfx: ring-3 compositor installed",
        "USER_RUN_OK",
        "SYSCALL_OK",
        "USER_CONSOLE_OK",
        "USER_SHELL_OK",
        "USER_FS_OK",
        "USER_SAVE_OK",
        "USER_SURFACE_OK",
        "USER_WINDOW_OK",
        "USER_GPUI_OK",
        "CLIPBOARD_OK",
        "USER_NET_OK",
        "USER_PIPE_OK",
        "USER_STDIO_OK",
        "USER_THREAD_OK",
        "USER_FUTEX_OK",
        "USER_THREADS_TALLY_OK",
        "USER_THREADS_FILE_OK",
        // Issue #88: a disk load does not stop a sibling thread.
        "USER_THREADS_DISK_OK",
        // Issue #78: what that sibling unmaps or closes meanwhile is not used after it.
        "USER_THREADS_STALE_OK",
        // Issue #66: two threads of one program in one table.
        "USER_THREADS_WAIT_OK",
        "USER_THREADS_MEM_OK",
        "USER_THREADS_SOCK_OK",
        "USER_THREADS_CONN_OK",
        "USER_EVENT_WAITING",
        "USER_EVENT_OK",
        "USER_RETURN_OK",
        "SCHED_RR_OK",
        "USER_YIELD_OK",
        "USER_FAULT_OK",
        "USER_FAULT_NOPARENT",
    ];

    /// The user lane must carry the **unchanged** plain boot chain (the 19
    /// boot markers through `INT_OK`, then `SHELL_OK`) followed by exactly
    /// [`RING3_TAIL`] in emission order. Mutating any single entry of either
    /// half turns this red — the lane's proof value is the chain itself, so a
    /// silent edit to it is a regression, not a rename.
    #[test]
    fn smoke_user_chain_is_the_boot_chain_plus_the_ring3_proofs() {
        let mut boot: Vec<&str> = BASE_MARKERS[..19].to_vec();
        boot.push("SHELL_OK");
        assert_eq!(BASE_MARKERS[18], "INT_OK");
        assert_eq!(&SMOKE_USER_MARKERS[..boot.len()], boot.as_slice());
        assert_eq!(&SMOKE_USER_MARKERS[boot.len()..], RING3_TAIL.as_slice());
    }

    /// The real HMP action fires on `USER_EVENT_WAITING` and can only ever sit
    /// inside the boot phase (the last markers have no keystroke). Pins the
    /// index the lane's action tuple depends on.
    #[test]
    fn smoke_user_event_action_sits_on_the_waiting_marker() {
        let index = SMOKE_USER_MARKERS
            .iter()
            .position(|marker| *marker == "USER_EVENT_WAITING")
            .expect("USER_EVENT_WAITING is part of the chain");
        assert!(index + 1 < SMOKE_USER_MARKERS.len());
        assert_eq!(SMOKE_USER_MARKERS[index + 1], "USER_EVENT_OK");
    }

    /// Issue #17's std-step chain, pinned entry by entry: the
    /// network-free `demo` boot prefix (the `stdhello-test` markers), the
    /// ELF/entry proof, the patched-`std` consumer's markers **in
    /// emission order** (`std-smoke.rs` prints exactly these), and the
    /// kernel's exit marker. A silent edit to either side — the chain
    /// here or the consumer's `println!`s — turns this red.
    #[test]
    fn smoke_user_std_chain_is_pinned_in_emission_order() {
        let expected: [&str; 41] = [
            "BOOT_OK",
            "VGA_OK",
            "FB_OK",
            "MEM_OK",
            "ALLOC_OK",
            "RTC_OK",
            "PCI_OK",
            "USB_KBD_OK",
            "E1000_OK",
            "ELF_OK",
            "USER_RUN_OK",
            "STD_LINKED_FORMAT_OK",
            "STD_LINKED_ALLOC_OK",
            "STD_LINKED_FS_OK",
            "STD_LINKED_THREAD_OK",
            "STD_LINKED_TIME_OK",
            "STD_ALLOC_ARENA_OK",
            "STD_ALLOC_PIECES_OK",
            "STD_STDERR_OK",
            "STD_HASHMAP_OK",
            "STD_STDIN_WAITING",
            "STD_STDIN_OK",
            "STD_ARGS_OK",
            "STD_SYNC_OK",
            "STD_BARRIER_OK",
            "STD_RT_OK",
            "STD_PROCESS_OK",
            "STD_PIPE_OK",
            "STD_PIPE_FULL_OK",
            "STD_OUTPUT_OK",
            "STD_EXISTING_PIPE_OK",
            "STD_FILE_STDIO_OK",
            "STD_FULL_FILE_OK",
            "STD_FULL_OPEN_OK",
            "STD_PATHS_OK",
            "STD_ENV_OK",
            "STD_CLONE_OK",
            "STD_STDIN_LONG_OK",
            "STD_ARGS_MANY_OK",
            "STD_LINKED_EXIT_OK",
            "USER_RETURN_OK",
        ];
        assert_eq!(SMOKE_USER_STD_MARKERS, expected);
        // The consumer markers must sit strictly between the ring-3 entry
        // proof and the exit marker, or the chain could pass without the
        // consumer ever running.
        let run = SMOKE_USER_STD_MARKERS
            .iter()
            .position(|marker| *marker == "USER_RUN_OK")
            .expect("USER_RUN_OK");
        let exit = SMOKE_USER_STD_MARKERS
            .iter()
            .position(|marker| *marker == "USER_RETURN_OK")
            .expect("USER_RETURN_OK");
        assert!(run < exit);
        assert!(
            SMOKE_USER_STD_MARKERS[run + 1..exit]
                .iter()
                .all(|marker| marker.starts_with("STD_"))
        );
        assert_eq!(exit - run, 30);
    }

    #[test]
    fn the_std_step_adds_its_modules_once() {
        let base = "menuentry {\n    module2 /boot/hello.elf hello\n    boot\n}\n";
        let cfg = std_grub_cfg(base.to_string()).expect("a place for the modules");
        assert_eq!(cfg.matches("module2 /boot/init.elf init\n").count(), 1);
        assert_eq!(cfg.matches("module2 /boot/demo.flag demo\n").count(), 1);
        assert!(cfg.ends_with("demo\n    boot\n}\n"));
        assert_eq!(std_grub_cfg(cfg.clone()), Some(cfg));
        assert_eq!(std_grub_cfg("menuentry {\n}\n".to_string()), None);
    }

    /// The step must be **wired**, not merely implemented: `smoke_user`
    /// has to call `smoke_user_std(root)` after its own `boot_assert`, or
    /// issue #17's hole reopens behind a green first boot. Structural
    /// (comment-stripped) so a doc-comment mention cannot satisfy it.
    #[test]
    fn smoke_user_runs_the_std_step_after_its_own_chain() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let source = std::fs::read_to_string(manifest.join("src/lane_user.rs"))
            .expect("cannot read xtask/src/lane_user.rs");
        let anchor = "pub(crate) fn smoke_user(root: &Path) -> bool {";
        let start = source
            .find(anchor)
            .expect("smoke_user must exist with this exact signature");
        let step = source[start..]
            .find("fn smoke_user_std")
            .map(|offset| start + offset)
            .expect("smoke_user_std must follow smoke_user in the file");
        let body: String = source[start..step]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        let assert_at = body
            .find("boot_assert(")
            .expect("smoke_user must run its own boot_assert");
        let step_at = body
            .find("smoke_user_std(root)")
            .expect("smoke_user must call smoke_user_std(root)");
        assert!(
            step_at > assert_at,
            "smoke_user_std(root) must run after smoke_user's boot_assert"
        );
        assert!(
            body.contains("&& smoke_user_std(root)"),
            "the std step must be gated on the ordinary chain passing"
        );
    }
}
