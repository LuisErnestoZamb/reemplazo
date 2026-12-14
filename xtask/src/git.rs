use super::*;

/// Hito 6 runtime regression. The dedicated ISO uses the existing direct
/// ring-3 boot lane, so the actual parent/child test needs only the offline
/// slirp mocks. `smoke-user` retains the full boot chain and USER_NET_OK.
pub(crate) fn smoke_git(root: &Path) -> bool {
    const MARKERS: [&str; 23] = [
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
        "SYSCALL_OK",
        "USER_CONSOLE_OK",
        "USER_SHELL_OK",
        "USER_FS_OK",
        "USER_EDITOR_OK",
        "USER_GIT_OK",
        "USER_GIT_NET_OK",
        "USER_RETURN_OK",
        "SCHED_RR_OK",
        "USER_YIELD_OK",
        "USER_FAULT_OK",
        // Same no-parent fault proof as smoke-user (issue #29): the kernel
        // refuses PID0's zeroed idle frame with a named marker + halt.
        "USER_FAULT_NOPARENT",
    ];
    if !build::iso_git(root) {
        return false;
    }
    let iso = root.join("target/iso-root/os.iso");
    let Some((prog, mut args, container, mock)) =
        qemu_invocation(root, &iso, &vm_container(root, "smoke-git"), &[], &[])
    else {
        return false;
    };
    if container.is_some() {
        // Static one-shot nc can reach input EOF and close before the guest
        // reads. Independent -k responders hold the simultaneous parent/child
        // and later replacement connections for 30 s after EOF; timeout bounds
        // them independently of the VM. Separate ports avoid listener races.
        let mut patched = 0usize;
        for arg in &mut args {
            for (port, file, count) in [
                (8090u16, "push-advertisement.txt", 6usize),
                (8098u16, "chat-mock-sse-response.txt", 5usize),
                (8099u16, "chat-mock-response.txt", 12usize),
            ] {
                let old = format!(
                    "for i in {}; do nc -l -s 127.0.0.1 -p {port} < /iso/{file} > /dev/null 2>&1 || true; done & ",
                    (1..=count)
                        .map(|i| i.to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                let new = format!(
                    "{{ timeout 40 nc -k -q 30 -l -s 127.0.0.1 -p {port} < /iso/{file} > /dev/null 2>&1 || true; }} & "
                );
                if arg.contains(&old) {
                    *arg = arg.replace(&old, &new);
                    patched += 1;
                }
            }
        }
        if patched != 3 {
            eprintln!("smoke-git: could not pin the three bounded hold-open mocks");
            if let Some(name) = &container {
                rm_container(name);
            }
            if let Some(mut child) = mock {
                let _ = child.kill();
                let _ = child.wait();
            }
            return false;
        }
    }
    if std::env::var_os("REEMPLAZO_GIT_QEMU_INT").is_some() {
        args.push("-d".into());
        args.push("int".into());
        args.push("-D".into());
        args.push("/iso/smoke-git-qemu-int.log".into());
    }
    // Three local mock exchanges plus real process switches, all bounded by
    // the guest's own operation deadlines and this outer VM deadline.
    drive_vm(
        root,
        "smoke-git",
        &MARKERS,
        Duration::from_secs(45),
        false,
        (prog, args, container, mock),
    )
}
