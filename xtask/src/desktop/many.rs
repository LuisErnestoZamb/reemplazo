//! As many programs as the memory can hold (issue #68): forty open at once and
//! the tabs go on, then more until the memory is over, which the desktop says
//! and nobody else notices. All of it comes back at the end, also after
//! programs were opened and closed hundreds of times.

use std::sync::OnceLock;

use super::drive::Desk;
use super::*;

pub(crate) const LABEL: &str = "desktop-many";
/// The issue asks for this many.
const WANTED: usize = 40;
/// With DEVICES and TESTAPP, all the places that the desktop leaves.
const COPIES: usize = 60;
/// Of each of two programs, opened and closed.
const ROUNDS: usize = 100;
const ENOMEM: i64 = -12;

/// The usual machine of the lanes has 256 MiB, where every program of this image
/// fits: the desktop keeps 148 rows, so a window takes some 780 frames. With
/// this much some fifty fit, and the memory is over before the places are.
pub(super) const MEMORY: &str = "216M";

/// Make a QEMU command line one of a machine with this much `memory`.
pub(super) fn less_memory(args: &mut [String], memory: &str) -> Result<(), String> {
    let at = args.iter().position(|arg| arg == "-m");
    let size = at.and_then(|at| args.get_mut(at + 1));
    *size.ok_or("QEMU's command line has no -m")? = memory.into();
    Ok(())
}

/// The menu, in its order.
pub(crate) fn names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let copies = (1..=COPIES).map(|n| &*format!("T{n:02}").leak());
        let mut names: Vec<&'static str> = vec!["Devices"];
        names.extend(copies);
        names.push("Testapp");
        names
    })
}

pub(super) fn interactions(desk: &mut Desk<'_>) -> Result<(), String> {
    desk.line(0, "apps: 62 programs in the boot module")?;
    desk.home()?;
    // The first page, and the next one.
    desk.open_menu("menu-first-page")?;
    desk.next_page()?;
    desk.look("menu-second-page")?;
    desk.key("esc")?;
    desk.shown.menu = None;

    // What one program leaves, as every other step of the lane measures it. The
    // desktop keeps the surface of its menu, so this comes after the menu.
    desk.open_digit(1)?;
    desk.close_tab(0)?;
    desk.open_digit(1)?;
    let alone = desk.close_tab(0)?;
    println!("{LABEL}: with no program open: {alone:?}");

    let full = no_memory();
    let mut refused = None;
    let start = Instant::now();
    for index in 1..names().len() {
        if !desk.open_of_many(index, ENOMEM, full(index))? {
            refused = Some(index);
            break;
        }
        if index == WANTED {
            println!(
                "{LABEL}: {WANTED} open after {} s",
                start.elapsed().as_secs()
            );
            desk.look("forty-open")?;
            switch(desk)?;
        }
    }
    let refused = refused.ok_or("the memory was never over")?;
    let open = desk.shown.tabs.len();
    println!("{LABEL}: {open} programs open, and no memory for one more");
    if open < WANTED {
        return Err(format!("only {open} programs fit"));
    }
    desk.look("no-memory")?;

    // Nobody else noticed, and one tab less is room for the one refused.
    switch(desk)?;
    let mark = desk.mark();
    desk.go_to_tab(5)?;
    desk.leave_tab_nearby(5)?;
    desk.line(mark, "desktop: closed T06")?;
    if !desk.open_of_many(refused, ENOMEM, full(refused))? {
        return Err("no memory after a program was closed".into());
    }
    desk.look("room-again")?;

    let start = Instant::now();
    while !desk.shown.tabs.is_empty() {
        let name = desk.shown.tabs[0].to_uppercase();
        let mark = desk.mark();
        if desk.shown.active != Some(0) {
            desk.go_to_tab(0)?;
        }
        desk.leave_tab_nearby(0)?;
        desk.line(mark, &format!("desktop: closed {name}"))?;
    }
    println!("{LABEL}: closed {open} in {} s", start.elapsed().as_secs());
    desk.look("all-closed")?;
    desk.free_again(alone)?;

    let mark = desk.mark();
    let start = Instant::now();
    desk.open_and_close(0, ROUNDS)?;
    desk.open_and_close(1, ROUNDS)?;
    desk.all_returned(mark, 2 * ROUNDS)?;
    desk.free_again(alone)?;
    println!(
        "{LABEL}: opened and closed {} times in {} s, always {} frames free",
        2 * ROUNDS,
        start.elapsed().as_secs(),
        alone.free
    );
    desk.look("after-hundreds")?;
    desk.observer.check_latency(LABEL)
}

/// With many open: to the last tab, the first and one in the middle, each with
/// its own program, which takes the keys and keeps them.
fn switch(desk: &mut Desk<'_>) -> Result<(), String> {
    let last = desk.shown.tabs.len() - 1;
    for (index, step) in [(0, "first"), (last, "last"), (last / 2, "middle")] {
        desk.go_to_tab(index)?;
        desk.look(&format!("switch-{step}"))?;
    }
    desk.key("tab")?;
    desk.next_tab();
    desk.look("switch-by-key")?;
    desk.go_to_tab(last / 2)?;
    video::keys(&mut desk.hmp, "x")?;
    desk.go_to_tab(0)?;
    desk.testapp("others-are-as-they-were", NOTES_LINE, Some(""))?;
    desk.go_to_tab(last / 2)?;
    desk.testapp(
        "the-middle-has-its-key",
        &format!("x{NOTES_LINE}"),
        Some(""),
    )
}

/// The notice for each program that there is no memory for.
fn no_memory() -> impl Fn(usize) -> &'static str {
    |index| {
        let name = names()[index];
        format!("Cannot open {name}: there is no memory left. Close another program.").leak()
    }
}
