//! `cargo xtask lowmem`: the desktop on a computer with little memory (issue
//! #90). A program that wants more than there is gets `ENOMEM`, the desktop says
//! that there is no memory for another one, everything goes on, and the memory
//! comes back when that program is closed.
//!
//! On the VM of the lanes, from this checkout with `userland` beside it:
//! `cargo xtask lowmem 2>&1 | tee lowmem.log`. The last line is
//! `lowmem: PASS — …` or `lowmem: FAIL — <step>: …`.

use super::drive::{Bench, Desk, Returned};
use super::*;

const LANE: &str = "lowmem";
const ENOMEM: i64 = -12;

/// Of the usual 256 MiB, some 54 are taken once the desktop is there: the
/// kernel with its buffers, its heap of 16 MiB, the modules and the desktop's
/// window. Here some 40 are left, a dozen of programs: enough to start, and
/// little enough to be taken whole.
const MEMORY_MIB: u64 = 96;
const REFUSED: &str = "Cannot open Devices: there is no memory left. Close another program.";

pub(crate) fn lowmem(root: &Path) -> bool {
    crate::qemu::count_instructions();
    let result = if build::iso_desktop(root) {
        run(root)
    } else {
        Err("image: cannot build the desktop ISO".into())
    };
    match result {
        Ok(()) => {
            println!(
                "{LANE}: PASS — with {MEMORY_MIB} MiB the desktop starts, a program that takes all the memory gets ENOMEM, the desktop refuses one more and says why, tabs open and close, and all the memory comes back"
            );
            true
        }
        Err(e) => {
            eprintln!("{LANE}: FAIL — {e}");
            false
        }
    }
}

fn run(root: &Path) -> Result<(), String> {
    let iso_dir = root.join("target/iso-root");
    let container = vm_container(root, LANE);
    let mut invocation = qemu_invocation(root, &iso_dir.join("os.iso"), &container, &[], &[])
        .ok_or("boot: cannot prepare QEMU")?;
    many::less_memory(&mut invocation.1, &format!("{MEMORY_MIB}M"))
        .map_err(|e| format!("boot: {e}"))?;
    let port = monitor_port(root);
    let drive = |observer: &mut Observer, monitor_dir: &str| {
        if !observer.wait_boot(Instant::now() + BOOT_TIMEOUT) {
            return Err("boot: the markers are incomplete".into());
        }
        let bench = Bench {
            port,
            iso_dir: &iso_dir,
            monitor_dir,
            label: LANE,
            programs: &LANE_PROGRAMS,
            tolerance: 0,
        };
        let mut desk = Desk::start(bench, observer).map_err(|e| format!("boot: {e}"))?;
        steps(&mut desk)
    };
    video::boot(root, &iso_dir, LANE, true, invocation, drive).map(drop)
}

fn steps(desk: &mut Desk<'_>) -> Result<(), String> {
    let in_step = |step: &'static str| move |e: String| format!("{step}: {e}");

    let for_programs = little_memory(desk).map_err(in_step("little-memory"))?;
    desk.home().map_err(in_step("desktop"))?;
    let alone = alone(desk).map_err(in_step("before"))?;
    let taken = take_all(desk, for_programs).map_err(in_step("enomem"))?;
    println!("{LANE}: TESTAPP got {taken} of {for_programs} KiB, and then ENOMEM");
    goes_on(desk).map_err(in_step("goes-on"))?;
    comes_back(desk, alone).map_err(in_step("comes-back"))?;
    nothing_else_failed(desk).map_err(in_step("log"))?;
    desk.observer
        .check_latency(LANE)
        .map_err(in_step("latency"))
}

/// The machine is as small as this lane says. The answer is what the kernel
/// leaves for programs, in KiB.
fn little_memory(desk: &mut Desk<'_>) -> Result<u64, String> {
    let line = desk.line(0, "mbi: ")?;
    let lines = &desk.observer.lines;
    let ram = lines.iter().find_map(|line| available_ram(line));
    if ram.is_none_or(|mib| mib > MEMORY_MIB) {
        return Err(format!("the machine has {ram:?} MiB; {line:?}"));
    }
    let line = desk.line(0, "memory: ")?;
    let lines = &desk.observer.lines;
    let limit = lines.iter().find_map(|line| kib_for_programs(line));
    limit.ok_or(format!("the kernel did not say its limit; {line:?}"))
}

/// From `mbi: 7 mmap regions, 95 MiB available RAM`.
fn available_ram(line: &str) -> Option<u64> {
    let rest = line.trim_end().strip_prefix("mbi: ")?;
    let (_, mib) = rest.split_once(" mmap regions, ")?;
    mib.strip_suffix(" MiB available RAM")?.parse().ok()
}

/// From `memory: 45000 KiB for programs, 3000 KiB kept for the kernel`.
fn kib_for_programs(line: &str) -> Option<u64> {
    let rest = line.trim_end().strip_prefix("memory: ")?;
    let (kib, kept) = rest.split_once(" KiB for programs, ")?;
    kept.strip_suffix(" KiB kept for the kernel")?;
    kib.parse().ok()
}

/// What is free with no program open. The desktop keeps the surface of its menu,
/// and the first program may leave tables that the next use, so both come first.
fn alone(desk: &mut Desk<'_>) -> Result<Returned, String> {
    desk.open_menu("menu")?;
    desk.key("esc")?;
    desk.shown.menu = None;
    desk.open_digit(TESTAPP)?;
    desk.close_tab(0)?;
    desk.open_digit(TESTAPP)?;
    let alone = desk.close_tab(0)?;
    println!("{LANE}: with no program open: {alone:?}");
    Ok(alone)
}

/// TESTAPP takes all the memory that programs may have, and keeps it. The
/// answer is how much, in KiB.
fn take_all(desk: &mut Desk<'_>, for_programs: u64) -> Result<u64, String> {
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("before-enomem", NOTES_LINE, Some(""))?;
    let mark = desk.mark();
    desk.key("shift-equal")?;
    let said = desk.wait_line(mark, "testapp: ", Duration::from_secs(60))?;
    // Less than half would be a limit of its own, which no process has.
    match stalls::taken_until_refused(&said) {
        Some(taken) if (for_programs / 2..for_programs).contains(&taken) => Ok(taken),
        _ => Err(format!("of {for_programs} KiB: {said:?}")),
    }
}

/// While TESTAPP has it all: there is none for DEVICES, the desktop says so, a
/// tab that needs no process opens and closes, and TESTAPP still takes keys.
fn goes_on(desk: &mut Desk<'_>) -> Result<(), String> {
    if desk.open_of_many(DRIVERS, ENOMEM, REFUSED)? {
        return Err("a program opened with no memory left".into());
    }
    desk.look("no-memory")?;
    system::open_settings(desk, "settings-without-memory")?;
    desk.key("esc")?;
    desk.settings_closed()?;
    desk.testapp("settings-closed", NOTES_LINE, Some(""))?;
    video::keys(&mut desk.hmp, "x")?;
    desk.testapp("still-takes-keys", &format!("x{NOTES_LINE}"), Some(""))
}

/// TESTAPP is closed: as many frames are free as before it, not one less, and
/// the program that was refused opens and closes.
fn comes_back(desk: &mut Desk<'_>, alone: Returned) -> Result<(), String> {
    let same = |returned: Returned| match returned.free == alone.free {
        true => Ok(()),
        false => Err(format!("{returned:?} is not like {alone:?}")),
    };
    same(desk.close_tab(0)?)?;
    desk.look("home-after-enomem")?;
    desk.open_menu("menu-after-enomem")?;
    desk.open_row(DRIVERS)?;
    desk.drivers("devices-after-enomem")?;
    same(desk.close_tab(0)?)?;
    desk.look("home-at-the-end")
}

fn nothing_else_failed(desk: &mut Desk<'_>) -> Result<(), String> {
    desk.observer.drain();
    for (wanted, times) in [
        ("USER_FAULT", 0),
        ("did not answer", 0),
        ("did not end", 0),
        ("did not give back", 0),
        ("dropped", 0),
        // DEVICES, once.
        ("cannot open", 1),
    ] {
        let lines = desk.observer.lines.iter();
        let count = lines.filter(|line| line.contains(wanted)).count();
        if count != times {
            return Err(format!("{wanted:?} is {count} times there, not {times}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_lines_about_the_memory_are_read_whole() {
        let ram = "mbi: 7 mmap regions, 95 MiB available RAM\r";
        assert_eq!(available_ram(ram), Some(95));
        assert_eq!(available_ram("mbi: no memory map provided"), None);
        let limit = "memory: 43860 KiB for programs, 2924 KiB kept for the kernel\r";
        assert_eq!(kib_for_programs(limit), Some(43860));
        assert_eq!(
            kib_for_programs("memory: 10664 frames free (42656 KiB)"),
            None
        );
    }

    #[test]
    fn only_enomem_after_whole_memory_is_the_refusal() {
        let read = stalls::taken_until_refused;
        let said = "testapp: memory 1024 KiB whole, 36000 KiB in all errno=-12";
        assert_eq!(read(said), Some(36000));
        for other in [
            "testapp: memory 1024 KiB differs, 36000 KiB in all errno=-12",
            "testapp: memory 1024 KiB whole, 36000 KiB in all errno=-14",
            "testapp: memory 1024 KiB whole, 36000 KiB in all errno=0",
            "testapp: no memory errno=-12",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }

    #[test]
    fn the_machine_gets_the_little_memory() {
        let mut args = ["-m", "256M", "-cdrom"].map(String::from);
        many::less_memory(&mut args, "96M").unwrap();
        assert_eq!(args, ["-m", "96M", "-cdrom"]);
        assert!(many::less_memory(&mut args[2..], "96M").is_err());
    }
}
