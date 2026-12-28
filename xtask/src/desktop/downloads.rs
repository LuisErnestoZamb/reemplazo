//! `smoke-drivers`: the system gets the drivers it lacks while its tabs run
//! (issue #44).
//!
//! The user ISO with the lanes' kernel and programs is installed, and the disk
//! starts alone on a machine with a sound card that nobody drives. The list
//! of devices goes as soon as the person signed in, and `driver_service` says "preparing", and then
//! offers one driver after another: one with a wrong signature, one of another
//! size, one whose download is cut, an experimental one, and an older one. The
//! good ones are stored without a key of the person. TESTAPP tries to answer in
//! the person's place, and is refused. Then the service does not know the credential any
//! more, the search ends, and its place among the processes is free again. The
//! next boot has no network and still has the driver, and the last one finds it
//! damaged on the disk. In no boot is a driver said to work: what the service
//! gives is no module, and the system does not start it (`smoke-trial` has real
//! ones).
//!
//! What the kernel lets DRIVERS alone see and do can only be tried with DRIVERS
//! in a tab, and the desktop for people does not list it. So this lane's image
//! has the same desktop built with the feature `lane-drivers`, which does.

use super::drive::{Bench, Desk};
use super::installed::{has_session, install, user_bench};
use super::video::{Console, Place, boot, tabs};
use super::*;
use crate::account_mock::{self, GOOD};
use crate::disk::FilesPart;
use crate::driver_service::{Fault, Offer, Service};
use crate::lane_common::monitor_port_n;
use crate::qemu::{Invocation, count_instructions, qemu_invocation_disk};

const LANE: &str = "smoke-drivers";
/// QEMU's sound card, as the kernel's list of devices has it.
const SOUND: &str = "8086:2668";
/// A question to the service, a download and its check.
const STEP: Duration = Duration::from_secs(90);

pub(crate) fn smoke_drivers(root: &Path) -> bool {
    count_instructions();
    if !build::iso_user(root)
        || !build::iso_with_lane_kernel(root)
        || !build::iso_user_with_drivers_tab(root)
    {
        return false;
    }
    let iso_dir = root.join("target/iso-root");
    let target = iso_dir.join("target.img");
    let lane = Lane {
        root,
        iso_dir: &iso_dir,
        disk: &target,
    };
    type Step<'a> = (&'a str, &'a dyn Fn() -> Result<(), String>);
    let steps: [Step<'_>; 4] = [
        ("installed", &|| {
            install(root, &iso_dir, &iso_dir.join("disk.img"), &target, true)
        }),
        ("drivers-online", &|| lane.online()),
        ("drivers-offline", &|| {
            lane.offline("drivers-offline", "Stored None hda 8", STORED)
        }),
        ("drivers-damaged", &|| {
            damage(&target)?;
            let refused = "Refused Damaged hda 8";
            lane.offline("drivers-damaged", refused, "refused: it is damaged")
        }),
    ];
    for (name, step) in steps {
        if let Err(e) = step() {
            eprintln!("{LANE}: FAIL — {name}: {e}");
            return false;
        }
        println!("{LANE}: {name}: passed");
    }
    println!("{LANE}: PASS — a driver comes, is checked, and is stored without a question");
    true
}

const STORED: &str = "hda 8 (experimental): stored, not loaded";

/// What the menu of the lane's own desktop lists. The one for people leaves
/// DRIVERS out.
const PROGRAMS: [&str; 2] = ["Drivers", "Testapp"];

/// As [`user_bench`], with the lane's programs.
fn bench<'a>(port: u16, iso_dir: &'a Path, monitor_dir: &'a str, label: &'a str) -> Bench<'a> {
    Bench {
        programs: &PROGRAMS,
        ..user_bench(port, iso_dir, monitor_dir, label)
    }
}

/// What the desktop says without a place for one more process.
const NO_PLACE: &str = "No se puede abrir Drivers: hay demasiados programas abiertos. Cierra uno.";

/// Places for processes in the kernel, PID0's included.
const PLACES: usize = 64;

struct Lane<'a> {
    root: &'a Path,
    iso_dir: &'a Path,
    disk: &'a Path,
}

impl Lane<'_> {
    fn machine(&self) -> Result<(Invocation, String), String> {
        let container = vm_container(self.root, LANE);
        let mut invocation = qemu_invocation_disk(self.root, self.iso_dir, &container, self.disk)
            .ok_or("cannot prepare QEMU")?;
        invocation.1.extend(["-device".into(), "intel-hda".into()]);
        Ok((invocation, container))
    }

    fn online(&self) -> Result<(), String> {
        let Lane { root, iso_dir, .. } = *self;
        let (invocation, container) = self.machine()?;
        let port = monitor_port_n(root, 2);
        let cells_at = vga_text_address(root)?;
        let label = "drivers-online";
        let drive = |observer: &mut Observer, monitor_dir: &str| {
            let place = Place {
                root,
                container: &container,
                port,
                iso_dir,
                monitor_dir,
                cells_at,
            };
            let mut console = Console::open(place, observer)?;
            let service = Service::start(console.sign_in_on_disk(GOOD, 200)?)?;
            console.list_taken(2)?;
            drop(console);
            let desk = tabs(bench(port, iso_dir, monitor_dir, label), observer)?;
            let sound = sound(&desk.observer.lines)?;
            let mut story = Story {
                desk,
                service,
                sound,
            };
            story.tell()?;
            story.desk.observer.check_latency(label)
        };
        boot(root, iso_dir, label, true, invocation, drive)?;
        has_session(&FilesPart::open(self.disk)?, account_mock::credential())
    }

    /// A boot without a network card says `line` about the driver on the disk.
    fn offline(&self, label: &str, line: &str, state: &str) -> Result<(), String> {
        let Lane { root, iso_dir, .. } = *self;
        let (invocation, _) = self.machine()?;
        let port = monitor_port_n(root, 2);
        let drive = |observer: &mut Observer, monitor_dir: &str| {
            let mut desk = tabs(bench(port, iso_dir, monitor_dir, label), observer)?;
            let sound = sound(&desk.observer.lines)?;
            let line = format!("drivers: {sound} {line}");
            desk.observer.wait_line(&line, Instant::now() + STEP)?;
            if state == STORED {
                let not_started = "drivers: hda 8 is not started: ";
                desk.wait_line(0, not_started, STEP)?;
            }
            desk.driver_state("state", &sound, state, None)?;
            // Nothing waits for the service.
            let over = "drivers: nothing more to look for";
            desk.observer.wait_line(over, Instant::now() + STEP)
        };
        boot(root, iso_dir, label, false, invocation, drive).map(drop)
    }
}

/// Where the sound card is.
fn sound(lines: &[String]) -> Result<String, String> {
    let line = lines
        .iter()
        .filter_map(|line| line.strip_prefix("pci: "))
        .find(|line| line.contains(SOUND))
        .ok_or("the machine has no sound card")?;
    Ok(line.split(' ').next().unwrap_or_default().into())
}

struct Story<'a> {
    desk: Desk<'a>,
    service: Service,
    sound: String,
}

impl Story<'_> {
    /// Wait until the kernel says `line` about the sound card after `mark`.
    fn kernel(&mut self, mark: usize, line: &str) -> Result<(), String> {
        let line = format!("drivers: {} {line}", self.sound);
        let deadline = Instant::now() + STEP;
        self.desk
            .observer
            .wait_after(mark, &line, deadline)
            .map(drop)
    }

    /// The kernel told the person each of `wanted` after `mark`, in this order.
    fn steps(&mut self, mark: usize, wanted: &[&str]) -> Result<(), String> {
        let mut from = mark;
        for step in wanted {
            let line = format!("step: {step}");
            let deadline = Instant::now() + STEP;
            self.desk.observer.wait_after(from, &line, deadline)?;
            let lines = &self.desk.observer.lines;
            let at = lines[from..].iter().position(|l| l.starts_with(&line));
            from += at.ok_or(format!("{line:?} is not a line of its own"))? + 1;
        }
        Ok(())
    }

    fn screen(&mut self, step: &str, state: &str, bar: Option<&str>) -> Result<(), String> {
        let sound = self.sound.clone();
        self.desk.driver_state(step, &sound, state, bar)
    }

    /// The service has a driver from now on. Returns the mark before that.
    fn offer(&mut self, build: u64, channel: &'static str, fault: Fault) -> Result<usize, String> {
        let mark = self.desk.mark();
        self.service.offer(Offer {
            vendor: 0x8086,
            device: 0x2668,
            build,
            channel,
            fault,
        })?;
        Ok(mark)
    }

    /// Two more lists were answered.
    fn two_lists(&mut self) -> Result<(), String> {
        let before = self.service.lists()?;
        let deadline = Instant::now() + STEP;
        while self.service.lists()? < before + 2 {
            if Instant::now() >= deadline {
                return Err("the system stopped asking".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    fn fetched(&self, build: u64, want: &[usize]) -> Result<(), String> {
        let fetched = self.service.fetched(build)?;
        (fetched == want)
            .then_some(())
            .ok_or(format!("build {build} was asked for from {fetched:?}"))
    }

    fn tell(&mut self) -> Result<(), String> {
        self.kernel(0, "Preparing None")?;
        self.screen("preparing", "being prepared", None)?;

        let mark = self.offer(5, "stable", Fault::Signature)?;
        self.kernel(mark, "Refused Signature hda 5")?;
        self.steps(
            mark,
            &[
                "[en curso] Descargando el driver de Audio (version 5)...",
                "[en curso] Comprobando la firma...",
                "[error] Rechazado: Audio, la firma no es valida",
                "[en curso] Esperando al servicio, nuevo intento en ",
            ],
        )?;
        self.screen("signature", "refused: its signature is wrong", None)?;
        // It is offered again and again, and downloaded once.
        self.two_lists()?;
        self.fetched(5, &[0])?;

        let mark = self.offer(6, "stable", Fault::Size)?;
        self.kernel(mark, "Refused Size hda 6")?;
        self.screen("size", "refused: its size is wrong", None)?;

        let mark = self.offer(7, "stable", Fault::Cut)?;
        self.kernel(mark, "Stored None hda 7")?;
        // After the cut it only asked for the rest.
        let fetched = self.service.fetched(7)?;
        if !matches!(fetched[..], [0, from] if from > 0) {
            return Err(format!("after a cut it asked from {fetched:?}"));
        }
        self.screen("stored-first", "hda 7: stored, not loaded", None)?;
        self.two_lists()?;
        if self.service.fetched(7)?.len() != fetched.len() {
            return Err("it downloaded again what it has".into());
        }

        let mark = self.offer(8, "experimental", Fault::None)?;
        self.kernel(mark, "Stored None hda 8")?;
        self.steps(
            mark,
            &[
                "[en curso] Descargando el driver de Audio (version 8)...",
                "[en curso] Comprobando la firma...",
                "[listo] Guardado: Audio (version 8)",
            ],
        )?;
        self.screen("stored", STORED, None)?;
        self.attack()?;

        let mark = self.offer(4, "stable", Fault::None)?;
        self.desk.observer.wait_after(
            mark,
            "drivers: hda 4 refused: Old",
            Instant::now() + STEP,
        )?;
        self.fetched(4, &[])?;
        self.screen("older", STORED, None)?;

        let mark = self.desk.mark();
        self.service.sign_out()?;
        let deadline = Instant::now() + STEP;
        loop {
            self.desk.observer.drain();
            let lines = &self.desk.observer.lines[mark..];
            if lines
                .iter()
                .any(|l| l.starts_with("drivers: ") && l.contains(" SignIn "))
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err("nothing says that the session is over".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // And it does not ask again.
        let lists = self.service.lists()?;
        std::thread::sleep(Duration::from_secs(8));
        if self.service.lists()? != lists {
            return Err("it went on asking after a 401".into());
        }
        self.screen("signed-out", STORED, None)?;
        self.full_table()
    }

    /// TESTAPP does what it can to answer in the person's place, first from its
    /// tab and then from behind DRIVERS.
    fn attack(&mut self) -> Result<(), String> {
        self.desk.open_menu("menu-attack")?;
        self.desk.open_row(TESTAPP)?;
        let mark = self.desk.mark();
        self.desk.observer.type_byte(b'!')?;
        // Three take messages: the desktop, the search and TESTAPP itself. The
        // open DRIVERS does not, nor does one that TESTAPP starts. A window is
        // refused only above DRIVERS.
        let refused = "testapp: attack work=-13 answer=-13 child=-13 live=3";
        self.desk.line(mark, &format!("{refused} window=0"))?;
        // The search still has its place: PID0, the desktop, it, and two tabs.
        self.places(PLACES - 5)?;
        let mark = self.desk.mark();
        self.desk.click_tab(DRIVERS)?;
        self.desk.line(mark, &format!("{refused} window=-13"))?;
        std::thread::sleep(Duration::from_secs(3));
        self.screen("after-attack", STORED, None)?;
        if self.desk.has_line(mark, "drivers: ") {
            return Err("the attack changed a driver".into());
        }
        self.desk.close_tab(TESTAPP).map(drop)
    }

    /// TESTAPP, in the active tab, starts `count` programs more and ends them.
    fn places(&mut self, count: usize) -> Result<(), String> {
        self.fill(count)?;
        self.empty(count)
    }

    fn fill(&mut self, count: usize) -> Result<(), String> {
        let mark = self.desk.mark();
        self.desk.observer.type_byte(b'#')?;
        let line = self.desk.line(mark, "testapp: started ")?;
        println!("{LANE}: {line}");
        (line.trim_end() == format!("testapp: started {count} errno=-11"))
            .then_some(())
            .ok_or(format!("not {count} places are free: {line}"))
    }

    fn empty(&mut self, count: usize) -> Result<(), String> {
        let mark = self.desk.mark();
        self.desk.observer.type_byte(b'#')?;
        let ended = format!("testapp: ended {count}");
        self.desk.line(mark, &ended).map(drop)
    }

    /// Nothing is searched any more: that process gave its place back. Without
    /// a free one the desktop says so, and it can open programs again later.
    fn full_table(&mut self) -> Result<(), String> {
        self.desk.line(0, "drivers: nothing more to look for")?;
        self.desk.open_menu("menu-full")?;
        self.desk.open_row(TESTAPP)?;
        self.desk.close_tab(DRIVERS)?;
        self.fill(PLACES - 3)?;
        self.desk.open_refused(DRIVERS, NO_PLACE)?;
        self.desk.look("no-place")?;
        self.empty(PLACES - 3)?;
        self.desk.open_menu("menu-place-again")?;
        self.desk.open_row(DRIVERS)?;
        self.screen("place-again", STORED, None)
    }
}

/// Change one byte of the module of the driver on the disk.
fn damage(disk: &Path) -> Result<(), String> {
    let mut image = std::fs::read(disk).map_err(|e| e.to_string())?;
    let build = b"\"build\":8,";
    let at: Vec<usize> = (0..image.len() - build.len())
        .filter(|&at| image[at..].starts_with(build))
        .collect();
    let [at] = at[..] else {
        return Err(format!("the driver is {} times on the disk", at.len()));
    };
    image[at + 4096] ^= 1;
    std::fs::write(disk, image).map_err(|e| e.to_string())
}
