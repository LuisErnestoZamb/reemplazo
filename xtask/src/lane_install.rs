//! The installer lanes: `smoke-install` (two IDE disks plus the AHCI copy, the
//! host-side verification of the pushed pack and of the installed image, then
//! the standalone disk boot) and `smoke-netinstall-real` (the host preflight
//! of the real HTTPS payload endpoint).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::build::iso;
use crate::disk::{
    verify_installed_image, verify_pushed_pack, write_disk_image, write_target_image,
};
use crate::lane_common::{INSTALL_TIMEOUT, boot_assert, drive_vm, vm_container};
use crate::qemu::qemu_invocation_disk;

/// Budget for the I1b **disk-boot phase**: boot `target.img` alone (no
/// ISO), GRUB from disk, then the installed kernel's whole boot chain
/// up to `SHELL_OK` — the network phases (DNS/git fetch/TLS/SSH) are
/// the slow part and dominate, exactly as in the ISO smoke's 30 s. 45 s
/// is that budget plus the slower CD-less disk read and margin; the
/// failure mode stays loud (the marker dump) rather than a silent hang.
pub(crate) const DISK_BOOT_TIMEOUT: Duration = Duration::from_secs(45);
/// Markers asserted from the target-boot serial. Chosen to prove the
/// **whole chain is really running from the installed disk**, not just
/// that GRUB printed something:
///
/// - `BOOT_OK` — GRUB (from LBA0/core.img on the target) handed over a
///   valid multiboot2 MBI to the kernel loaded from p2's `/KERNEL.ELF`;
/// - `VGA_OK` — the text mirror works in that handoff;
/// - `MEM_OK` / `ALLOC_OK` — the frame allocator and kernel heap came
///   up from the same MBI (no ISO, no source disk);
/// - `RTC_OK` — port I/O after interrupts;
/// - `PCI_OK` — the machine scan;
/// - `E1000_OK` — the NIC the chain needs (this is the marker missing
///   if the disk-boot QEMU's device set ever drifts);
/// - `SHELL_OK` — the kernel reached its idle shell *after* the full
///   fail-closed boot chain (DHCP/DNS/TLS/git/SSH, TUI/editor/AI).
///   The markers not listed (`NET_OK`… `AI_EDIT_OK`) are still asserted
///   implicitly: `SHELL_OK` cannot print unless every
///   earlier phase passed (each one halts on failure), and the dump on
///   failure shows exactly where it stopped.
///
/// Not asserted: `USB_KBD_OK` (present, but the keyboard proof belongs
/// to `smoke`'s sendkey phase) and every disk marker (`BLK_OK`, `FAT_OK`,
/// `INST_OK`, …): the installed LBA0 is GRUB `boot.img`, so
/// `ata::probe` correctly finds no installer source magic and the
/// installer stays silent — the neutrality rule, observed here from the
/// other side.
pub(crate) const DISK_BOOT_MARKERS: [&str; 9] = [
    "BOOT_OK", "VGA_OK", "FB_OK", "MEM_OK", "ALLOC_OK", "RTC_OK", "PCI_OK", "E1000_OK", "SHELL_OK",
];
/// Installer milestones 1 + FS1 + FS2 + **I1** + **I2** (`BLK_OK`,
/// `FAT_OK`, `FS_WRITE_OK`, `INST_OK`, `NETINST_OK`) plus the AHCI
/// probe (`AHCI_OK`): build the ISO, then write **two** 64 MiB images
/// into `target/iso-root` (after `iso()` wiped it): `disk.img`, a valid
/// FAT16 *source* volume ([`write_disk_image`]), and `target.img`, a
/// blank disk carrying only the wipe-marker magic
/// ([`write_target_image`]). A **third** image, `disk-ahci.img`, is a
/// byte copy of the source volume and is attached through QEMU's AHCI
/// controller (`-device ich9-ahci,id=sata` + `-drive if=none` +
/// `-device ide-hd,bus=sata.1`) — the MacBook's ICH7 transport, which
/// the legacy PIO driver cannot reach; it is the additive `AHCI_OK`
/// proof (IDENTIFY + LBA0 read + magic) and does not change which disk
/// the FS/GPT/install proofs use.
///
/// Boot with the two IDE disks — source first (master, unit 0), target
/// second (slave, unit 1), the order `ata::probe`/`ata::probe_target`
/// enumerate — and require the kernel's `BLK_OK` (ATA probe accepted
/// LBA0), `AHCI_OK` (the AHCI controller found the same volume's copy
/// through IDENTIFY + LBA0), `FAT_OK` (mounted the
/// source volume, `/README.TXT` byte-exact), `FS_WRITE_OK` (wrote
/// `/RESULT.TXT`, re-mounted from scratch, read back with README
/// re-checked) and `INST_OK` (the full install flow on the *target*:
/// GPT written and re-read through `gptwire`, p2 formatted FAT16 with
/// the shared `fat::format_fat16`, payload copied from the source
/// volume, p2 re-mounted and read back byte-exact — see
/// `kernel/src/install.rs`), `GIT_STORE_OK` (G5's `.git` + local commit
/// proved from a fresh mount) and `GIT_PUSH_OK` (G6: the local commit's
/// graph encoded as a full-object pack, POSTed to the in-container
/// receive-pack mock, whose `unpack ok` / `ok refs/heads/main` report
/// the guest asserts), and `NETINST_OK` (I2: after the boot
/// network chain, the kernel fetches `payload.tar` (the built kernel
/// and README, served by the in-container responder on `10.0.2.2:8080`
/// from `payload-http.txt`, written by [`write_payload_mock`]) over
/// its own stack, walks the ustar headers, reinstalls onto the target
/// and reads every file back byte-exact).
///
/// After the VM passes, [`verify_pushed_pack`] proves the **upload**
/// on the host: the request bytes the mock captured are decoded with
/// `git-pack`, compared object-for-object against the `.git` on
/// `disk.img`, and finally handed to real `git index-pack
/// --strict`/`cat-file`/`ls-tree`. Then [`verify_installed_image`]
/// re-checks `target.img` **on the host** — docs/installer.md §7.3's
/// "assert after QEMU exits": GPT parsed independently of the running
/// kernel, layout checked, and the installed `/KERNEL.ELF` compared
/// byte-for-byte against the **built kernel binary** (ground truth on
/// the host — a corrupted download fails here even though the guest
/// verified its own copy).
///
/// Note both images are created **after** `iso()` (which wipes
/// `target/iso-root`) and live inside it, so the container's `/iso`
/// bind mount exposes them to QEMU at `/iso/<name>`.
pub(crate) fn smoke_install(root: &Path) -> bool {
    if !iso(root) {
        return false;
    }
    let disk = root.join("target/iso-root/disk.img");
    let target = root.join("target/iso-root/target.img");
    let ahci_disk = root.join("target/iso-root/disk-ahci.img");
    if let Err(e) = write_disk_image(&disk) {
        eprintln!("xtask: cannot create {}: {e}", disk.display());
        return false;
    }
    if let Err(e) = write_target_image(&target) {
        eprintln!("xtask: cannot create {}: {e}", target.display());
        return false;
    }
    // The same FAT16 source volume, byte for byte, attached through the
    // AHCI controller: the driver's IDENTIFY + LBA0 read must find the
    // magic the IDE disk carries (the additive `AHCI_OK` proof).
    if let Err(e) = std::fs::copy(&disk, &ahci_disk) {
        eprintln!(
            "xtask: cannot create {} from {}: {e}",
            ahci_disk.display(),
            disk.display()
        );
        return false;
    }
    let disks: [&Path; 2] = [&disk, &target];
    let ahci_disks: [&Path; 1] = [&ahci_disk];
    if !boot_assert(
        root,
        "smoke-install",
        &[
            "BLK_OK",
            "AHCI_OK",
            "FAT_OK",
            "FS_WRITE_OK",
            "FS_TREE_OK",
            "INST_OK",
            "GIT_CHECKOUT_OK",
            "GIT_STORE_OK",
            "GIT_PUSH_OK",
            "NETINST_OK",
        ],
        &[],
        &[],
        INSTALL_TIMEOUT,
        &disks,
        &ahci_disks,
        false,
    ) {
        return false;
    }
    // G6: the push's host-side proof — the pack the mock actually
    // received (captured by the in-container `nc`) is decoded and
    // compared against the `.git` on the source volume, then handed to
    // real host `git`. The guest already asserted the server's
    // `unpack ok` / `ok refs/heads/main` report (`GIT_PUSH_OK`).
    if !verify_pushed_pack(root, &disk) {
        return false;
    }
    if !verify_installed_image(&target, true) {
        return false;
    }
    // I1b: the decisive proof — boot the installed disk **alone**, with
    // no ISO attached, and require the installed kernel's boot chain.
    if !boot_assert_disk(
        root,
        "smoke-install-disk",
        &DISK_BOOT_MARKERS,
        DISK_BOOT_TIMEOUT,
        &target,
    ) {
        return false;
    }
    println!(
        "smoke-install: disk boot ok — target.img boots standalone through GRUB ({} + {} + … + {})",
        DISK_BOOT_MARKERS[0],
        DISK_BOOT_MARKERS[1],
        DISK_BOOT_MARKERS[DISK_BOOT_MARKERS.len() - 1]
    );

    // F0 (packet 51): flag-boot netinstall proof. Rebuild the ISO with the
    // netinstall menuentry as default (shape A, post-step), re-stage fresh
    // disks, and assert the flag path ran (NETINSTALL_MODE_OK) and the real
    // install completed (NETINST_OK). Existing assertions above are unchanged.
    if !crate::build::iso_netinstall(root) {
        return false;
    }
    if let Err(e) = write_disk_image(&disk) {
        eprintln!("xtask: cannot create {}: {e}", disk.display());
        return false;
    }
    if let Err(e) = write_target_image(&target) {
        eprintln!("xtask: cannot create {}: {e}", target.display());
        return false;
    }
    if let Err(e) = std::fs::copy(&disk, &ahci_disk) {
        eprintln!(
            "xtask: cannot create {} from {}: {e}",
            ahci_disk.display(),
            disk.display()
        );
        return false;
    }
    let disks: [&Path; 2] = [&disk, &target];
    let ahci_disks: [&Path; 1] = [&ahci_disk];
    if !boot_assert(
        root,
        "smoke-install-netinstall-flag",
        &["BLK_OK", "AHCI_OK", "NETINSTALL_MODE_OK", "NETINST_OK"],
        &[],
        &[],
        INSTALL_TIMEOUT,
        &disks,
        &ahci_disks,
        false,
    ) {
        return false;
    }
    // The flag-boot install must leave a host-verifiable image too.
    if !verify_installed_image(&target, true) {
        return false;
    }
    println!(
        "smoke-install: netinstall flag boot ok — NETINSTALL_MODE_OK + NETINST_OK (default entry unchanged)"
    );
    pci_ide_install(root)
}

/// Install on a disk only `kernel/src/ata_pci.rs` reaches, as the MacBook's
/// is: QEMU puts the third IDE disk on the secondary channel, next to the
/// CD. Expects the netinstall ISO in place.
fn pci_ide_install(root: &Path) -> bool {
    let iso_dir = root.join("target/iso-root");
    let target = iso_dir.join("target.img");
    let blanks = [iso_dir.join("blank0.img"), iso_dir.join("blank1.img")];
    let blank = vec![0u8; 1 << 20];
    for path in &blanks {
        if let Err(e) = std::fs::write(path, &blank) {
            eprintln!("xtask: cannot create {}: {e}", path.display());
            return false;
        }
    }
    if let Err(e) = write_target_image(&target) {
        eprintln!("xtask: cannot create {}: {e}", target.display());
        return false;
    }
    let boot = |label: &str, markers: &[&str], forbidden: &[&str]| {
        boot_assert(
            root,
            label,
            markers,
            forbidden,
            &[],
            INSTALL_TIMEOUT,
            &[&blanks[0], &blanks[1], &target],
            &[],
            false,
        )
    };
    if !boot(
        "smoke-install-pci-ide",
        &[
            "NETINSTALL_MODE_OK",
            "netinstall: target=pci-ide3",
            "NETINST_OK",
        ],
        &[],
    ) || !verify_installed_image(&target, true)
    {
        return false;
    }
    // The install replaced the wipe marker, so a second one must refuse all
    // three disks and write to none.
    let Ok(installed) = std::fs::read(&target) else {
        eprintln!("xtask: cannot read {}", target.display());
        return false;
    };
    if !boot(
        "smoke-install-pci-ide-unmarked",
        &["netinstall: target=none", "NETINSTALL_NO_TARGET"],
        &["NETINST_OK"],
    ) {
        return false;
    }
    let same = |path: &Path, want: &[u8]| std::fs::read(path).is_ok_and(|got| got == want);
    if !same(&target, &installed) || !blanks.iter().all(|path| same(path, &blank)) {
        eprintln!("xtask: smoke-install: an unmarked disk was written");
        return false;
    }
    println!("smoke-install: pci-ide ok — installed on the marked disk, refused the unmarked ones");
    true
}

/// D-56 / packet 48: fetch-and-run canary (opt-in lane).
/// Boots with a staged /UREPO.URL; the mock serves a payload.tar.
/// Case 1: wrong ABI version -> UREPO_REFUSED.
/// Case 2: right ABI version -> UREPO_OK.
pub(crate) fn smoke_urepo(root: &Path) -> bool {
    if !crate::build::iso(root) {
        return false;
    }
    if !crate::build::build_user(root) {
        eprintln!("xtask: smoke-urepo: cannot build user-hello");
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let disk = iso_dir.join("disk.img");
    let target = iso_dir.join("target.img");

    let disks: [&Path; 2] = [&disk, &target];
    let ahci_disks: [&Path; 0] = [];

    // Case 1: wrong ABI version -> loud refusal.
    if let Err(e) = crate::disk::write_disk_image(&disk) {
        eprintln!("xtask: cannot create {}: {e}", disk.display());
        return false;
    }
    if let Err(e) = crate::disk::write_target_image(&target) {
        eprintln!("xtask: cannot create {}: {e}", target.display());
        return false;
    }
    // Stage the runtime URL (never committed).
    if let Err(e) = crate::disk::write_urepo_url(&disk, "http://10.0.2.2:8080/payload.tar") {
        eprintln!("xtask: cannot stage UREPO.URL: {e}");
        return false;
    }
    let iso_dir_canon = match iso_dir.canonicalize() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("xtask: cannot resolve target/iso-root: {e}");
            return false;
        }
    };
    let Some(invocation) = crate::qemu::qemu_invocation(
        root,
        &iso_dir_canon,
        &vm_container(root, "smoke-urepo-badver"),
        &disks,
        &ahci_disks,
    ) else {
        return false;
    };
    // qemu_invocation writes the normal payload-http.txt mock; overwrite it
    // with the UREPO payload for this lane (same URL the kernel fetches).
    if let Err(e) = crate::mocks::write_urepo_payload_mock(root, &iso_dir, 2) {
        eprintln!("xtask: cannot write urepo mock: {e}");
        return false;
    }
    if !drive_vm(
        root,
        "smoke-urepo-badver",
        &["UREPO_REFUSED"],
        INSTALL_TIMEOUT,
        false,
        invocation,
    ) {
        return false;
    }
    println!("smoke-urepo: wrong-version refusal OK");

    // Case 2: right ABI version -> canary loads.
    // Recreate disks (previous boot may have modified target).
    if let Err(e) = crate::disk::write_disk_image(&disk) {
        eprintln!("xtask: cannot create {}: {e}", disk.display());
        return false;
    }
    if let Err(e) = crate::disk::write_target_image(&target) {
        eprintln!("xtask: cannot create {}: {e}", target.display());
        return false;
    }
    if let Err(e) = crate::disk::write_urepo_url(&disk, "http://10.0.2.2:8080/payload.tar") {
        eprintln!("xtask: cannot stage UREPO.URL: {e}");
        return false;
    }
    let Some(invocation) = crate::qemu::qemu_invocation(
        root,
        &iso_dir_canon,
        &vm_container(root, "smoke-urepo-ok"),
        &disks,
        &ahci_disks,
    ) else {
        return false;
    };
    if let Err(e) = crate::mocks::write_urepo_payload_mock(root, &iso_dir, 1) {
        eprintln!("xtask: cannot write urepo mock: {e}");
        return false;
    }
    if !drive_vm(
        root,
        "smoke-urepo-ok",
        &["UREPO_OK"],
        INSTALL_TIMEOUT,
        false,
        invocation,
    ) {
        return false;
    }
    println!("smoke-urepo: fetch-and-run canary OK (manifest validated, ELF loaded from buffer)");
    true
}
/// I1b **disk-boot phase**: boot the installed `disk` alone (no ISO) and
/// require the installed kernel's markers in order. Same serial drain
/// and failure dump as [`boot_assert`]; no keyboard phase (the disk
/// boot proves the boot chain, not the input path — `smoke` owns that).
pub(crate) fn boot_assert_disk(
    root: &Path,
    label: &str,
    markers: &[&str],
    timeout: Duration,
    disk: &Path,
) -> bool {
    let iso_dir = match root.join("target/iso-root").canonicalize() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("xtask: cannot resolve target/iso-root: {e}");
            return false;
        }
    };
    let Some(invocation) = qemu_invocation_disk(root, &iso_dir, &vm_container(root, label), disk)
    else {
        return false;
    };
    drive_vm(root, label, markers, timeout, false, invocation)
}
/// `cargo xtask smoke-netinstall-real` — host-side **preflight** for the
/// real HTTPS payload source used by `install::netprove_https`
/// (docs/installer.md §8.8). It is deliberately NOT a QEMU smoke: the
/// kernel entry point is opt-in (the shell/hardware integrator wires
/// it), so this command only proves the endpoint's *current* shape with
/// the exact headers the kernel will send — status 200, raw media type,
/// no redirect — and prints what is still required for the end-to-end
/// hardware proof. No mocks, no credentials, no disk is touched and no
/// existing smoke marker is affected.
pub(crate) fn smoke_netinstall_real(_root: &Path) -> bool {
    // Duplicated on purpose: host crates cannot depend on the kernel.
    const URL: &str =
        "https://api.github.com/repos/LuisErnestoZamb/reemplazo/contents/payload.tar?ref=main";
    println!("smoke-netinstall-real: endpoint {URL}");
    println!(
        "smoke-netinstall-real: GET with User-Agent + Accept: application/vnd.github.raw, no credentials"
    );
    let output = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "20",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code} %{content_type} %{num_redirects}",
            "-H",
            "Accept: application/vnd.github.raw",
            "-H",
            "User-Agent: reemplazo-netinstall/0.1",
            "-H",
            "X-GitHub-Api-Version: 2022-11-28",
            URL,
        ])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(e) => {
            eprintln!("smoke-netinstall-real: cannot run curl: {e}");
            return false;
        }
    };
    if !output.status.success() {
        eprintln!(
            "smoke-netinstall-real: curl failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return false;
    }
    let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    println!("smoke-netinstall-real: status/content-type/redirects = {line}");
    let fields: Vec<&str> = line.split_whitespace().collect();
    let ok = fields.first() == Some(&"200")
        && fields.last() == Some(&"0")
        && fields.iter().any(|f| f.contains("raw"));
    if ok {
        println!(
            "smoke-netinstall-real: PASS (host preflight only) — kernel TLS/JSON/tar path \
             still needs the payload published at that path and a real-hardware run"
        );
    } else if fields.first() == Some(&"404") {
        eprintln!(
            "smoke-netinstall-real: 404 — publish payload.tar at that repo path before \
             the real installer can fetch it; the mock netprove remains the CI gate"
        );
    } else {
        eprintln!(
            "smoke-netinstall-real: FAIL — expected HTTP 200 with the raw media type and zero redirects"
        );
    }
    ok
}
