//! `smoke-trial`: a driver on the disk that stops the machine is set aside after
//! two boots, and the one before it runs again (the trial of a new
//! build).
//!
//! The user ISO with the lanes' kernel is installed on a machine with `edu`, a
//! device made for trying drivers. This computer stores the packages on the
//! installed disk with the system's own code, in place of a download, which
//! `smoke-drivers` tries. After each boot it reads what the disk says of every
//! build. "The power goes off" is the end of QEMU.
//!
//! What must not pass for a failed driver is a machine that stopped for another
//! reason. So the lane looks where the processor is, more than once: inside the
//! module, with its interrupts off.
//!
//! In the end the builds come from the service instead, and each one starts as
//! soon as it is stored, without a restart ([`Lane::hot`], issue #100).

use std::sync::Arc;

use driver_wire::package::{Context, Purpose};
use driver_wire::request::PciId;
use driver_wire::store::{self, File, State, Table, Trial};
use driver_wire::{ARCH, DRIVER_ABI, record};
use filestore::Disk as _;

use super::drive::Desk;
use super::installed::{install, user_bench};
use super::system;
use super::video::{Console, Place, boot};
use super::*;
use crate::account_mock::{GOOD, OLD_CREDENTIAL};
use crate::disk::FilesPart;
use crate::driver_module::{self, DEVICE};
use crate::driver_service::{Contents, Fault, Offer, Service, pack, trusted};
use crate::lane_common::monitor_port_n;
use crate::qemu::{count_instructions, qemu_invocation_disk};

const LANE: &str = "smoke-trial";
/// A question to the service, a download, its check and the start.
const DOWNLOAD: Duration = Duration::from_secs(90);
/// The kernel's first minute, by a clock that may be slower than this one.
const MINUTE: Duration = Duration::from_secs(240);
const EDU: PciId = PciId {
    vendor: DEVICE.0,
    device: DEVICE.1,
    subsystem_vendor: 0x1af4,
    subsystem: 0x1100,
    class: 0,
    subclass: 0xFF,
    prog_if: 0,
    revision: 0x10,
};
const WORKS: &str = "driver edu: the device works: registers, interrupt, DMA and timer";
/// Where the kernel puts modules (`kernel/src/driver_host/window.rs`).
const MODULES: std::ops::Range<u64> = 4 << 30..5 << 30;
const INTERRUPTS_ON: u64 = 1 << 9;

/// A build as the disk has it: number, state, trial and failures in a row.
type Build = (u64, State, Trial, u8);

pub(crate) fn smoke_trial(root: &Path) -> bool {
    count_instructions();
    if !build::iso_user(root) || !build::iso_with_lane_kernel(root) {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let disk = iso_dir.join("target.img");
    let lane = Lane {
        root,
        iso_dir: &iso_dir,
        disk: &disk,
    };
    let result = lane.tell();
    // The next lane builds its own ISO, but nobody should find this kernel.
    if !build::iso_with_ordinary_kernel(root) {
        return false;
    }
    match result {
        Ok(()) => {
            println!(
                "{LANE}: PASS — a driver that stops the machine is set aside after two boots, and the one before it runs; a downloaded one starts without a restart"
            );
            true
        }
        Err(e) => {
            eprintln!("{LANE}: FAIL — {e}");
            false
        }
    }
}

struct Lane<'a> {
    root: &'a Path,
    iso_dir: &'a Path,
    disk: &'a Path,
}

impl Lane<'_> {
    fn tell(&self) -> Result<(), String> {
        let Lane {
            root,
            iso_dir,
            disk,
        } = *self;
        let good = driver_module::build(root, false)?;
        let hangs = driver_module::build_with(root, Some("hangs"))?;
        let fails = driver_module::build(root, true)?;
        install(root, iso_dir, &iso_dir.join("disk.img"), disk, true)?;
        // With a session and no network card, the tabs start by themselves.
        let session = record::write(1_800_000_000, OLD_CREDENTIAL, None);
        FilesPart::open(disk)?.save_session(&session)?;

        const PROVEN: Build = (1, State::Stored, Trial::Proven, 0);
        self.store(1, &good)?;
        self.boot("trial-first", |lane, desk| {
            lane.runs(desk, 1, "on trial")?;
            // It was on the disk before it ran.
            lane.disk_says(&[(1, State::Stored, Trial::Running, 0)])?;
            desk.wait_line(0, "drivers: edu 1 is proven", MINUTE)?;
            desk.look("after-a-minute")
        })?;
        self.disk_says(&[PROVEN])?;

        // The bad one stops the machine, twice.
        self.store(2, &hangs)?;
        self.hangs("trial-bad", 2, &[])?;
        let previous = (1, State::Previous, Trial::Proven, 0);
        self.disk_says(&[previous, (2, State::Stored, Trial::Running, 0)])?;
        self.hangs("trial-bad-again", 2, &["drivers: edu 2 failed, 1 in a row"])?;
        self.disk_says(&[previous, (2, State::Stored, Trial::Running, 1)])?;

        // Now the one before it runs, and the bad one does not.
        let aside = (2, State::SetAside, Trial::Untried, 2);
        self.boot("trial-previous", |lane, desk| {
            let last = "drivers: edu 2 failed, 2 in a row: set aside";
            desk.wait_line(0, last, KEY_STEP_TIMEOUT)?;
            lane.runs(desk, 1, "proven")?;
            lane.never(desk, "drivers: edu 2 starts")?;
            desk.observer.check_latency("trial-previous")
        })?;
        self.disk_says(&[PROVEN, aside])?;

        // That boot, and the next one, end in their first minute with nothing on
        // trial. The one after them starts no driver of the disk.
        self.boot("trial-early", |lane, desk| {
            let last = "drivers: the last boot ended in its first minute, 1 in a row";
            desk.wait_line(0, last, KEY_STEP_TIMEOUT)?;
            lane.runs(desk, 1, "proven")
        })?;
        self.boot("trial-built-in", |lane, desk| {
            let only = "drivers: only built-in ones start, the others are on trial again";
            desk.wait_line(0, only, KEY_STEP_TIMEOUT)?;
            let over = "drivers: nothing more to look for";
            desk.wait_line(0, over, KEY_STEP_TIMEOUT)?;
            lane.never(desk, "drivers: edu 1 starts")
        })?;
        self.disk_says(&[(1, State::Stored, Trial::Untried, 0), aside])?;

        // A clean end proves it too, long before a minute.
        self.boot("trial-clean-end", |lane, desk| {
            lane.runs(desk, 1, "on trial")?;
            system::say_yes(desk)?;
            lane.never(desk, "drivers: edu 1 is proven")?;
            desk.wait_line(0, "drivers: a clean end, proven: true", KEY_STEP_TIMEOUT)
                .map(drop)
        })?;
        self.disk_says(&[PROVEN, aside])?;

        // One that says that it failed stops nothing, and counts the same.
        self.store(3, &fails)?;
        for (label, said, left) in [
            (
                "trial-fails",
                "drivers: edu 3 failed, 1 in a row",
                [previous, aside, (3, State::Stored, Trial::Untried, 1)],
            ),
            (
                "trial-fails-again",
                "drivers: edu 3 failed, 2 in a row: set aside",
                [PROVEN, aside, (3, State::SetAside, Trial::Untried, 2)],
            ),
        ] {
            self.boot(label, |_, desk| {
                let failed = "drivers: edu 3 did not start: -5";
                desk.wait_line(0, failed, KEY_STEP_TIMEOUT)?;
                desk.wait_line(0, said, KEY_STEP_TIMEOUT)?;
                desk.look("goes-on")
            })?;
            self.disk_says(&left)?;
        }
        self.refuses(2, &hangs)?;
        self.hot(good.into(), hangs.into())
    }

    /// The service gives three builds to a system that has none. Each starts when
    /// it is stored, in the boot that downloaded it, and the second one takes the
    /// place of the first. The third hangs, and the next boots know that.
    fn hot(&self, good: Arc<[u8]>, hangs: Arc<[u8]>) -> Result<(), String> {
        let (part, _) = self.table()?;
        if !Table::format(&part) {
            return Err("cannot empty the drivers' partition".into());
        }
        // Too short for a session, which is as none: the person signs in.
        FilesPart::open(self.disk)?.save_session(b"none")?;
        let way_back = (2, State::Previous, Trial::Proven, 0);

        let (root, iso_dir) = (self.root, self.iso_dir);
        let cells_at = vga_text_address(root)?;
        let container = vm_container(root, LANE);
        self.machine("trial-hot", true, |observer, monitor_dir, port| {
            let place = Place {
                root,
                container: &container,
                port,
                iso_dir,
                monitor_dir,
                cells_at,
            };
            let mut console = Console::open(place, observer)?;
            let service = Service::start(console.sign_in_for_drivers(GOOD, 400)?)?;
            console.list_taken(2)?;
            drop(console);
            let bench = user_bench(port, iso_dir, monitor_dir, "trial-hot");
            let mut desk = Desk::start(bench, observer)?;
            desk.home()?;
            let offer = |build, module: &Arc<[u8]>| {
                service.offer(Offer {
                    name: "edu",
                    vendor: DEVICE.0,
                    device: DEVICE.1,
                    build,
                    channel: "experimental",
                    fault: Fault::None,
                    module: Some(module.clone()),
                })
            };

            offer(1, &good)?;
            self.starts_hot(&mut desk, 0, 1)?;
            self.disk_says(&[(1, State::Stored, Trial::Running, 0)])?;
            desk.wait_line(0, "drivers: edu 1 is proven", MINUTE)?;
            // It was offered all that time, and downloaded once.
            let fetched = service.fetched(1)?;
            if fetched != [0] {
                return Err(format!("build 1 was asked for from {fetched:?}"));
            }

            let mark = desk.mark();
            offer(2, &good)?;
            self.starts_hot(&mut desk, mark, 2)?;
            for ended in ["driver edu: stopped", "drivers: the one before edu 2 ended"] {
                if !desk.has_line(mark, ended) {
                    return Err(format!("nothing said {ended:?}"));
                }
            }
            self.disk_says(&[
                (1, State::Previous, Trial::Proven, 0),
                (2, State::Stored, Trial::Running, 0),
            ])?;
            desk.look("beside-the-hot-driver")?;
            desk.observer.check_latency("trial-hot")?;
            let begun = "SETUP_CONSOLE_OK";
            let boots = desk.observer.lines.iter().filter(|l| l.contains(begun));
            if boots.count() != 1 {
                return Err("the machine started again".into());
            }
            println!("{LANE}: DRIVER_HOT_START_OK");

            desk.wait_line(0, "drivers: edu 2 is proven", MINUTE)?;
            let mark = desk.mark();
            offer(3, &hangs)?;
            desk.wait_line(mark, "drivers: edu 3 is new", DOWNLOAD)?;
            desk.wait_line(mark, "drivers: edu 3 starts, on trial", KEY_STEP_TIMEOUT)?;
            stopped_in_the_module(desk.observer, &mut desk.hmp)
        })?;
        self.disk_says(&[way_back, (3, State::Stored, Trial::Running, 0)])?;
        self.hangs("trial-hot-bad", 3, &["drivers: edu 3 failed, 1 in a row"])?;
        self.disk_says(&[way_back, (3, State::Stored, Trial::Running, 1)])?;
        // Without a network, so nothing is downloaded again.
        self.boot("trial-hot-previous", |lane, desk| {
            let last = "drivers: edu 3 failed, 2 in a row: set aside";
            desk.wait_line(0, last, KEY_STEP_TIMEOUT)?;
            lane.runs(desk, 2, "proven")?;
            lane.never(desk, "drivers: edu 3 starts")
        })?;
        self.disk_says(&[
            (2, State::Stored, Trial::Proven, 0),
            (3, State::SetAside, Trial::Untried, 2),
        ])
    }

    /// The build was downloaded and stored after `mark`, and it does its work.
    fn starts_hot(&self, desk: &mut Desk<'_>, mark: usize, build: u64) -> Result<(), String> {
        for said in [
            format!("drivers: edu {build} is new, and needs no restart"),
            format!("drivers: edu {build} starts, on trial"),
            format!("drivers: edu {build} started"),
            WORKS.into(),
        ] {
            desk.wait_line(mark, &said, DOWNLOAD)?;
        }
        Ok(())
    }

    fn table(&self) -> Result<(FilesPart, Table), String> {
        let (part, sectors) = FilesPart::drivers(self.disk)?;
        let table = Table::mount(&part, sectors).ok_or("the drivers' table does not read")?;
        Ok((part, table))
    }

    fn package(&self, build: u64, module: &[u8]) -> Vec<u8> {
        pack(&Contents {
            name: "edu",
            build,
            driver_abi: DRIVER_ABI,
            device: DEVICE,
            channel: "experimental",
            module,
            signature_is_good: true,
        })
    }

    /// Put a package on the disk as the system does after a download.
    fn store(&self, build: u64, module: &[u8]) -> Result<(), String> {
        let (part, mut table) = self.table()?;
        let mut package = self.package(build, module);
        let len = package.len();
        let failed = |what: &str| format!("cannot store build {build}: {what}");
        let start = table
            .make_room(&part, len)
            .map_err(|e| failed(&format!("{e:?}")))?;
        package.resize(len.next_multiple_of(filestore::SECTOR), 0);
        if !part.write(start, &package) {
            return Err(failed("the file"));
        }
        let file = File { start, len };
        let checked = check(&part, &table, file).map_err(|e| failed(&format!("{e:?}")))?;
        table
            .add(&part, &checked, EDU, file)
            .and_then(|()| table.store_checked(&part))
            .map_err(|e| failed(&format!("{e:?}")))
    }

    /// The system does not take a build again that it has set aside.
    fn refuses(&self, build: u64, module: &[u8]) -> Result<(), String> {
        let (part, mut table) = self.table()?;
        let mut package = self.package(build, module);
        let len = package.len();
        let start = table
            .make_room(&part, len)
            .map_err(|e| format!("no room: {e:?}"))?;
        package.resize(len.next_multiple_of(filestore::SECTOR), 0);
        let written = part.write(start, &package);
        let refused = check(&part, &table, File { start, len }).err();
        let wanted = mmpolicy::drivers::Reason::SetAside;
        (written && refused == Some(wanted))
            .then_some(())
            .ok_or(format!("build {build} again: {refused:?}"))
    }

    /// The disk has exactly these builds.
    fn disk_says(&self, wanted: &[Build]) -> Result<(), String> {
        let (_, table) = self.table()?;
        let mut found: Vec<Build> = table
            .entries()
            .iter()
            .map(|e| (e.build, e.state, e.trial, e.failures))
            .collect();
        found.sort_by_key(|build| build.0);
        if found != wanted {
            return Err(format!("the disk has {found:?}, and not {wanted:?}"));
        }
        println!("{LANE}: the disk has {found:?}");
        Ok(())
    }

    fn machine(
        &self,
        label: &str,
        network: bool,
        drive: impl FnOnce(&mut Observer, &str, u16) -> Result<(), String>,
    ) -> Result<(), String> {
        let Lane {
            root,
            iso_dir,
            disk,
        } = *self;
        let container = vm_container(root, LANE);
        let mut invocation =
            qemu_invocation_disk(root, iso_dir, &container, disk).ok_or("cannot prepare QEMU")?;
        invocation.1.extend(["-device".into(), "edu".into()]);
        let port = monitor_port_n(root, 2);
        let drive = |observer: &mut Observer, dir: &str| drive(observer, dir, port);
        boot(root, iso_dir, label, network, invocation, drive)
            .map_err(|e| format!("{label}: {e}"))?;
        println!("{LANE}: {label}: passed");
        Ok(())
    }

    /// A boot that reaches the desktop. The power goes off after `steps`.
    fn boot(
        &self,
        label: &str,
        steps: impl FnOnce(&Self, &mut Desk<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.machine(label, false, |observer, monitor_dir, port| {
            let bench = user_bench(port, self.iso_dir, monitor_dir, label);
            let mut desk = Desk::start(bench, observer)?;
            desk.home()?;
            steps(self, &mut desk)
        })
    }

    /// The kernel starts the driver and it does its work, beside the desktop.
    fn runs(&self, desk: &mut Desk<'_>, build: u64, how: &str) -> Result<(), String> {
        let starts = format!("drivers: edu {build} starts, {how}");
        desk.wait_line(0, &starts, KEY_STEP_TIMEOUT)?;
        let started = format!("drivers: edu {build} started");
        desk.wait_line(0, &started, KEY_STEP_TIMEOUT)?;
        desk.wait_line(0, WORKS, KEY_STEP_TIMEOUT)?;
        desk.look("beside-the-driver")
    }

    fn never(&self, desk: &mut Desk<'_>, line: &str) -> Result<(), String> {
        match desk.has_line(0, line) {
            true => Err(format!("it said {line:?}")),
            false => Ok(()),
        }
    }

    /// A boot in which `build` starts, and nothing comes after that.
    fn hangs(&self, label: &str, build: u64, before: &[&str]) -> Result<(), String> {
        self.machine(label, false, |observer, _, port| {
            for line in before {
                observer.wait_line(line, Instant::now() + BOOT_TIMEOUT)?;
            }
            let starts = format!("drivers: edu {build} starts, on trial");
            observer.wait_line(&starts, Instant::now() + BOOT_TIMEOUT)?;
            let mut hmp = Hmp::connect_to(port, Instant::now() + KEY_STEP_TIMEOUT)
                .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
            stopped_in_the_module(observer, &mut hmp)
        })
    }
}

/// The processor stays inside a module with its interrupts off, and the system
/// says nothing more.
fn stopped_in_the_module(observer: &mut Observer, hmp: &mut Hmp) -> Result<(), String> {
    std::thread::sleep(Duration::from_secs(1));
    observer.drain();
    let mark = observer.lines.len();
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(500));
        let registers = hmp
            .command("info registers")
            .map_err(|e| format!("info registers: {e}"))?;
        let rip = register(&registers, "RIP=").ok_or("no RIP")?;
        let flags = register(&registers, "RFL=").ok_or("no RFL")?;
        if !MODULES.contains(&rip) || flags & INTERRUPTS_ON != 0 {
            return Err(format!(
                "it is not the driver that hangs: RIP={rip:x} RFL={flags:x}"
            ));
        }
    }
    observer.drain();
    if observer.lines.len() != mark {
        return Err(format!(
            "the machine goes on: {:?}",
            &observer.lines[mark..]
        ));
    }
    Ok(())
}

fn check(
    part: &FilesPart,
    table: &Table,
    file: File,
) -> Result<store::Checked, mmpolicy::drivers::Reason> {
    let context = Context {
        keys: &[trusted()],
        revoked_keys: &[],
        revoked_builds: &[],
        set_aside: &table.set_aside(),
        installed: &table.installed(),
        arch: ARCH,
        driver_abi: DRIVER_ABI,
        device: EDU,
        purpose: Purpose::Install,
    };
    store::check(part, file, &context)
}

/// A register in QEMU's answer to `info registers`.
fn register(text: &str, name: &str) -> Option<u64> {
    let (_, rest) = text.split_once(name)?;
    let digits = rest.split(|c: char| !c.is_ascii_hexdigit()).next()?;
    u64::from_str_radix(digits, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qemus_registers_are_read() {
        let text = "R14=0 R15=0\r\nRIP=0000000100201234 RFL=00000046 [---Z-P-] CPL=0";
        let rip = register(text, "RIP=").unwrap();
        assert_eq!(rip, 0x1_0020_1234);
        assert!(MODULES.contains(&rip));
        assert_eq!(register(text, "RFL="), Some(0x46));
        assert_eq!(register("nothing", "RIP="), None);
    }
}
