use super::*;

// --- Persistent bring-up log (host half) --------------------------------
//
// The kernel writes fixed records into a raw gap near the end of the
// disk; these two commands provision the region once and read it back
// from Debian after the watchdog reboots. No kernel source or QEMU
// smoke changes: an unprovisioned region stays untouched by the OS.

fn log_host() -> (String, String, String, u32) {
    let host = std::env::var("REEMPLAZO_LOG_HOST").unwrap_or_else(|_| "luis@192.168.1.71".into());
    let key = std::env::var("REEMPLAZO_LOG_KEY").unwrap_or_else(|_| {
        format!(
            "{}/.ssh/mac_legacy_rescue",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    let dev = std::env::var("REEMPLAZO_LOG_DEV").unwrap_or_else(|_| "/dev/sda".into());
    let lba = std::env::var("REEMPLAZO_LOG_LBA")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(234_440_708);
    (host, key, dev, lba)
}

fn log_ssh(host: &str, key: &str, script: &str) -> bool {
    matches!(
        Command::new("ssh")
            .args([
                "-i",
                key,
                "-o",
                "ConnectTimeout=10",
                "-o",
                "BatchMode=yes",
                host,
                script,
            ])
            .status(),
        Ok(s) if s.success()
    )
}

/// Write the provisioning header into the unused gap before the backup
/// GPT. `conv=notrunc` keeps the GPT intact; the region is outside every
/// partition (the MacBook's sda3 ends at 234440703, backup GPT starts at
/// 234441615) and outside GRUB's block list.
pub(crate) fn provision_log(root: &Path) -> bool {
    let (host, key, dev, lba) = log_host();
    let mut header = [0u8; 512];
    header[..16].copy_from_slice(b"REEMPLAZO-LOG-v1");
    let local = root.join("target/log-header.bin");
    if std::fs::create_dir_all(local.parent().unwrap()).is_err()
        || std::fs::write(&local, header).is_err()
    {
        eprintln!("provisionlog: cannot write {local:?}");
        return false;
    }
    let remote = "/tmp/reemplazo-log-header.bin";
    if !matches!(
        Command::new("scp")
            .args(["-i", &key, &local.to_string_lossy(), &format!("{host}:{remote}")])
            .status(),
        Ok(s) if s.success()
    ) {
        eprintln!("provisionlog: scp failed");
        return false;
    }
    let script = format!(
        "sudo -n dd if={remote} of={dev} bs=512 seek={lba} count=1 conv=notrunc status=none && sudo -n dd if={dev} bs=512 skip={lba} count=1 status=none | head -c 16"
    );
    if !log_ssh(&host, &key, &script) {
        eprintln!("provisionlog: dd failed (is Debian up? is sudo passwordless?)");
        return false;
    }
    println!("provisionlog: magic written at LBA {lba} of {dev}");
    true
}

/// Fetch the log records and print them. Records are 512 bytes; the
/// first sector is the provisioning header, so records start at LBA+1.
pub(crate) fn read_log(root: &Path) -> bool {
    let (host, key, dev, lba) = log_host();
    let remote = "/tmp/reemplazo-log.bin";
    let script = format!(
        "sudo -n dd if={dev} bs=512 skip={lba} count=901 of={remote} status=none && sudo -n chmod 644 {remote}"
    );
    if !log_ssh(&host, &key, &script) {
        eprintln!("readlog: dd failed (is Debian up?)");
        return false;
    }
    let local = root.join("target/reemplazo-log.bin");
    if !matches!(
        Command::new("scp")
            .args(["-i", &key, &format!("{host}:{remote}"), &local.to_string_lossy()])
            .status(),
        Ok(s) if s.success()
    ) {
        eprintln!("readlog: scp failed");
        return false;
    }
    let bytes = match std::fs::read(&local) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("readlog: cannot read {local:?}: {e}");
            return false;
        }
    };
    if bytes.len() < 1024 || &bytes[..16] != b"REEMPLAZO-LOG-v1" {
        eprintln!("readlog: region at LBA {lba} is not provisioned");
        return false;
    }
    if &bytes[512..520] != b"RLOGv1\0\0" {
        eprintln!("readlog: no records from the current boot");
        return false;
    }
    let nonce = [bytes[522], bytes[523]];
    let mut count = 0usize;
    let records = (bytes.len() - 512) / 512;
    for index in 0..records {
        let at = 512 + index * 512;
        let chunk = &bytes[at..at + 512];
        if &chunk[..8] != b"RLOGv1\0\0" {
            break;
        }
        let seq = u16::from_le_bytes([chunk[8], chunk[9]]);
        // The kernel restarts both the sequence and the sector contents
        // on every boot; stale sectors keep a *different* boot nonce.
        if [chunk[10], chunk[11]] != nonce || usize::from(seq) != index {
            break;
        }
        let code = chunk[12];
        let label = &chunk[24..136];
        let end = label.iter().position(|&b| b == 0).unwrap_or(label.len());
        let text = String::from_utf8_lossy(&label[..end]);
        println!("log[{seq:>3}] code=0x{code:02X} {text}");
        count += 1;
    }
    println!("readlog: {count} records from LBA {} ({local:?})", lba + 1);
    true
}

/// QEMU proof of the persistent log path: boots the demo ISO with a
/// provisioned FAT16 disk, runs `user/logger` in ring 3, then decodes the
/// records from the disk image on the host. This is the regression net
/// before touching real hardware (where there is no serial port).
pub(crate) fn logtest(root: &Path) -> bool {
    // SAFETY: xtask is single-threaded here; no other thread reads this
    // variable while the demo ISO is being staged.
    unsafe { std::env::set_var("REEMPLAZO_DEMO_MODULE", "logger") };
    if !iso_inner(root, false, true, true, false) {
        return false;
    }
    let iso_root = root.join("target/iso-root");
    let disk = iso_root.join("disk.img");
    if let Err(e) = write_disk_image(&disk) {
        eprintln!("logtest: cannot create disk image: {e}");
        return false;
    }
    let sectors = DISK_IMAGE_BYTES / 512;
    let base = (sectors - 940) as usize;
    let header_at = base * 512;
    if let Err(e) = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).open(&disk)?;
        f.seek(SeekFrom::Start(header_at as u64))?;
        f.write_all(b"REEMPLAZO-LOG-v1")?;
        Ok(())
    })() {
        eprintln!("logtest: cannot provision header: {e}");
        return false;
    }
    println!("logtest: provisioned LBA {base}");

    let container = vm_container(root, "logtest");
    rm_container(&container);
    let monitor = format!("tcp:127.0.0.1:{},server,nowait", monitor_port_n(root, 7));
    let mut args = qemu_std_args_fw("/iso/os.iso", &monitor, "stdio", &[]);
    args.push("-drive".into());
    args.push("file=/iso/disk.img,if=ide,format=raw".into());
    let mut child = match Command::new("docker")
        .args([
            "run",
            "--rm",
            "-i",
            "--name",
            &container,
            "-v",
            &format!("{}:/iso", iso_root.display()),
            "reemplazo-tools",
            "qemu-system-x86_64",
        ])
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("logtest: docker: {e}");
            return false;
        }
    };
    let rx = spawn_line_reader(&mut child);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut provisioned = false;
    let mut user_ran = false;
    let mut fatal = false;
    while let Ok(line) = rx.recv_timeout(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ) {
        println!("logtest| {line}");
        if line.contains("log: provisioned") {
            provisioned = true;
        }
        if line.contains("USER_RUN_OK") || line.contains("ELF_OK") {
            user_ran = true;
        }
        if line.contains("FATAL") || line.contains("EXC:") || line.contains("PANIC") {
            fatal = true;
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    rm_container(&container);
    if !provisioned || !user_ran || fatal {
        eprintln!("logtest: boot proof incomplete");
        return false;
    }
    let bytes = match std::fs::read(&disk) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("logtest: cannot read disk back: {e}");
            return false;
        }
    };
    if bytes.len() < header_at + 1024 || &bytes[header_at..header_at + 16] != b"REEMPLAZO-LOG-v1" {
        eprintln!("logtest: header lost");
        return false;
    }
    let mut count = 0usize;
    for index in 0..32usize {
        let at = header_at + 512 + index * 512;
        let chunk = &bytes[at..at + 512];
        if &chunk[..8] != b"RLOGv1\0\0" {
            break;
        }
        let label = &chunk[24..136];
        let end = label.iter().position(|&b| b == 0).unwrap_or(label.len());
        println!(
            "logtest| record[{index}] code=0x{:02X} {}",
            chunk[12],
            String::from_utf8_lossy(&label[..end])
        );
        count += 1;
    }
    if count < 4 {
        eprintln!("logtest: expected >=4 records, got {count}");
        return false;
    }
    println!("logtest: PASS — {count} records survived in the disk image");
    true
}
