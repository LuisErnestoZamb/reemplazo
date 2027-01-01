//! Waits forced on one program, during which everything else goes on (issue
//! #65): the pointer moves, the menu opens, and a key moves its mark, which is
//! another process than the one that waits. Then the tab is closed in the
//! middle of some of them: the memory comes back, and what was being saved is
//! whole on the disk.

use super::drive::{Desk, Returned};
use super::*;

/// A disk that needs ten seconds for a program.
const SLOW_READS: &str = "0 8192 0";
/// And five for each sector it writes after the first.
const SLOW_WRITES: &str = "0 0 100";
/// A save under [`SLOW_WRITES`] takes about one second per sector it writes. The
/// copy-on-write commit (RZFILE3, I2) writes more sectors than the old store, so
/// the ordinary wait for a line is too short for it. The program must still wait
/// during this time ([`others_go_on`]); only the time it may take grows.
const SLOW_SAVE: Duration = Duration::from_secs(120);
/// More than any disk does. Taking the limit away instead would make QEMU stop
/// the machine until the disk is idle, and the lane would measure that.
const FAST: &str = "0 1000000000000 1000000000000";
/// Typed into TESTAPP's file by [`slow_disk`], in three parts, and all saved.
pub(super) const TYPED: &str = "open-slow-cut-";

/// With the pointer on the plus and the menu closed: the shell answers, and
/// `done` has not come since `mark`, so the program was still waiting.
pub(super) fn others_go_on(
    desk: &mut Desk<'_>,
    step: &str,
    mark: usize,
    done: &str,
) -> Result<(), String> {
    let plus = desk.shown.clone();
    desk.travel((0, 200))?;
    desk.change(&format!("{step}-pointer-away"), &plus)?;
    desk.travel((0, -200))?;
    desk.click_plus()?;
    desk.change(&format!("{step}-menu"), &plus)?;
    let opened = desk.shown.clone();
    let menu = desk.shown.menu.as_mut().ok_or("no menu")?;
    let (key, row) = if menu.selected == 0 {
        ("down", 1)
    } else {
        ("up", menu.selected - 1)
    };
    menu.selected = row;
    desk.key(key)?;
    desk.change(&format!("{step}-key-in-menu"), &opened)?;
    let moved = desk.shown.clone();
    desk.key("esc")?;
    desk.shown.menu = None;
    desk.change(&format!("{step}-menu-closed"), &moved)?;
    still_waits(desk, step, mark, done)
}

fn still_waits(desk: &mut Desk<'_>, step: &str, mark: usize, done: &str) -> Result<(), String> {
    if desk.has_line(mark, done) {
        return Err(format!(
            "{step}: the program no longer waited: this proves nothing"
        ));
    }
    Ok(())
}

/// TESTAPP sleeps ten seconds in one system call, and is ended there.
pub(super) fn sleeping_program(desk: &mut Desk<'_>) -> Result<Returned, String> {
    desk.open_digit(TESTAPP)?;
    desk.point_plus()?;
    desk.look("before-sleep")?;
    let mark = desk.mark();
    desk.key("pgup")?;
    desk.line(mark, "testapp: sleep start")?;
    others_go_on(desk, "sleep", mark, "testapp: sleep end")?;
    let returned = desk.close_tab_nearby(0)?;
    still_waits(desk, "sleep", mark, "testapp: sleep end")?;
    Ok(returned)
}

/// The KiB that TESTAPP got before the system refused it more with `ENOMEM`, from
/// what it says about the `+` key. `None` when anything else happened.
pub(super) fn taken_until_refused(said: &str) -> Option<u64> {
    said.trim_end()
        .strip_prefix("testapp: memory 1024 KiB whole, ")?
        .strip_suffix(" KiB in all errno=-12")?
        .parse()
        .ok()
}

/// TESTAPP maps 1 MiB, twice what any program could have before issue #90, and
/// then all that is free for programs, most of the machine's memory: no process
/// has a limit of its own. It has the memory when it is ended.
pub(super) fn all_its_memory(desk: &mut Desk<'_>) -> Result<Returned, String> {
    /// In KiB. The lane's machine has 256 MiB.
    const MOST: u64 = 128 * 1024;
    desk.open_digit(TESTAPP)?;
    let mark = desk.mark();
    desk.key("shift-equal")?;
    let said = desk.wait_line(mark, "testapp: ", Duration::from_secs(60))?;
    if taken_until_refused(&said).is_none_or(|total| total < MOST) {
        return Err(format!("the memory of a program: {said:?}"));
    }
    desk.close_tab(0)
}

/// Two threads of TESTAPP wait in the kernel, one for the clock and one for the
/// network, while the first one computes, reads keys and paints (issue #66).
/// Then 50 programs whose four threads all wait are ended, and the last time
/// TESTAPP itself, with its two. `notes` is the first line of its file.
pub(super) fn waiting_threads(desk: &mut Desk<'_>, notes: &str) -> Result<Returned, String> {
    const COMPUTED: &str = "testapp: computed beside 2 threads";
    const SLEPT: &str = "testapp: thread slept errno=0";
    const CONNECT: &str = "testapp: thread connect errno=-";
    const ENDED: &str = "testapp: ended 50 with waiting threads errno=0";
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("before-threads", notes, Some(""))?;
    let mark = desk.mark();
    desk.key("shift-4")?;
    desk.line(mark, COMPUTED)?;
    video::keys(&mut desk.hmp, "awake")?;
    let typed = format!("awake{notes}");
    desk.testapp("beside-threads", &typed, Some(COMPUTED))?;
    for wait in [SLEPT, CONNECT] {
        still_waits(desk, "threads", mark, wait)?;
    }
    desk.line(mark, SLEPT)?;
    desk.line(mark, CONNECT)?;
    desk.key("shift-4")?;
    desk.line(mark, "testapp: joined 11 12")?;

    let mark = desk.mark();
    desk.key("shift-5")?;
    desk.wait_line(mark, "testapp: ended ", Duration::from_secs(60))?;
    desk.line(mark, ENDED)?;
    desk.testapp("after-waiters", &typed, Some(ENDED))?;
    desk.all_returned(mark, 50)?;

    let mark = desk.mark();
    desk.key("shift-4")?;
    desk.line(mark, COMPUTED)?;
    let returned = desk.close_tab(0)?;
    still_waits(desk, "end-with-threads", mark, SLEPT)?;
    Ok(returned)
}

/// TESTAPP, in the active tab, opens a connection to 10.0.2.2:80: the card, the
/// kernel's stack and the program all have to get their turn. How long that took,
/// and what it said. Without a server (`serves`) the answer is a refusal.
fn connect(desk: &mut Desk<'_>, serves: bool) -> Result<(Duration, String), String> {
    let mark = desk.mark();
    let start = Instant::now();
    desk.key("right")?;
    let said = desk.line(mark, "testapp: tcp 10.0.2.2:80 ")?;
    let took = start.elapsed();
    let said = said.trim_end().to_string();
    if (said == "testapp: tcp 10.0.2.2:80 connected") != serves {
        return Err(format!("a server that listens: {serves}, but {said:?}"));
    }
    Ok((took, said))
}

/// Every program computes and never stops: four hidden ones, and TESTAPP, which
/// is in the active tab and does it in a second thread (issue #67). The pointer,
/// the menu and the keys answer as when nobody does, a connection to `server`
/// opens, and the hidden programs advance too.
pub(super) fn everybody_computes(
    desk: &mut Desk<'_>,
    notes: &str,
    server: Option<&str>,
) -> Result<Returned, String> {
    /// How much more than the worst round at rest a round may take: the pointer,
    /// three keys and what they repaint. Of 28 runs of this lane in December
    /// 2026, at 2423 to 2567 ms at rest, the worst of the five rounds took from
    /// 81 ms less to 100 ms more in 27, and 324 ms more in one. So all but one
    /// round have to be within those 100 and half as much again ...
    const MORE: Duration = Duration::from_millis(150);
    /// ... and that one, when the host was late, within this.
    const MORE_ONCE: Duration = Duration::from_millis(400);
    const HIDDEN: usize = 4;
    desk.open_digit(TESTAPP)?;
    desk.point_plus()?;
    desk.look("before-computing")?;
    let round = |desk: &mut Desk<'_>, step: &str, mark: usize| {
        let start = Instant::now();
        others_go_on(desk, step, mark, "testapp: stopped")?;
        Ok::<_, String>(start.elapsed())
    };
    // Each listener takes one connection.
    let listen = || server.map_or(Ok(()), |container| installed::listen(container, "80"));
    listen()?;
    let mark = desk.mark();
    let rest = (0..3).try_fold(Duration::ZERO, |worst, _| {
        round(desk, "nobody-computes", mark).map(|took| worst.max(took))
    })?;
    let (network_at_rest, _) = connect(desk, server.is_some())?;
    listen()?;
    desk.key("shift-7")?;
    desk.line(mark, "testapp: 4 programs and a thread compute")?;
    std::thread::sleep(Duration::from_secs(2));
    let mut busy = [Duration::ZERO; 5];
    for took in &mut busy {
        *took = round(desk, "all-compute", mark)?;
    }
    busy.sort_unstable();
    let [.., second, worst] = busy;
    println!(
        "desktoptest: the pointer, the menu and its keys: at rest {} ms, with all computing {} ms, of {:?}",
        rest.as_millis(),
        worst.as_millis(),
        busy.map(|took| took.as_millis())
    );
    if second > rest + MORE || worst > rest + MORE_ONCE {
        return Err("the desktop is slower while programs compute".into());
    }
    // No bound yet but the wait for the line: no run has measured this before.
    let (network, status) = connect(desk, server.is_some())?;
    still_waits(desk, "network", mark, "testapp: stopped")?;
    println!(
        "desktoptest: a connection: at rest {} ms, with all computing {} ms",
        network_at_rest.as_millis(),
        network.as_millis()
    );
    video::keys(&mut desk.hmp, "typed")?;
    let typed = format!("typed{notes}");
    desk.testapp("typed-all-computing", &typed, Some(&status))?;
    // Each of them says so whenever it has done as much work again.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        desk.observer.drain();
        let mut advanced = std::collections::BTreeMap::new();
        for line in &desk.observer.lines[mark..] {
            if let Some(who) = line.strip_prefix("testapp: computes ") {
                *advanced.entry(who.trim_end().to_string()).or_insert(0) += 1;
            }
        }
        if advanced.len() == HIDDEN + 1 && advanced.values().all(|times| *times >= 3) {
            println!("desktoptest: work done by each: {advanced:?}");
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("somebody does not advance: {advanced:?}"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    desk.key("shift-7")?;
    desk.line(mark, "testapp: stopped 5")?;
    desk.close_tab(0)
}

fn throttle(desk: &mut Desk<'_>, bytes: &str) -> Result<(), String> {
    let command = format!("block_set_io_throttle ide0-hd0 {bytes} 0 0 0");
    let answer = desk.hmp.command(&command).map_err(|e| e.to_string())?;
    if answer.contains("rror") || answer.contains("not found") {
        return Err(format!("{command}: {answer}"));
    }
    Ok(())
}

fn same_memory(step: &str, returned: Returned, before: Returned) -> Result<(), String> {
    if returned.free != before.free {
        return Err(format!(
            "{step}: {} frames are free, not {}",
            returned.free, before.free
        ));
    }
    Ok(())
}

/// The disk of an installed system gets slow. DRIVERS is in the first tab and
/// active, TESTAPP in the second with `notes`. They end the same way, with
/// [`TYPED`] before `notes`. The answer is what the memory should be whenever
/// DRIVERS is alone.
pub(super) fn slow_disk(desk: &mut Desk<'_>, notes: &str) -> Result<Returned, String> {
    let alone = desk.close_tab(1)?;

    desk.point_plus()?;
    throttle(desk, SLOW_READS)?;
    let mark = desk.mark();
    desk.click_plus()?;
    desk.shapes("slow-open-menu")?;
    desk.click_row_nearby(TESTAPP)?;
    desk.back_to_plus()?;
    others_go_on(desk, "slow-open", mark, "desktop: opened TESTAPP")?;
    // Closed while it loads. It has no memory of its own to report yet.
    desk.cancel_tab_nearby(1)?;
    for line in ["desktop: opened TESTAPP", "desktop: TESTAPP did not"] {
        still_waits(desk, "slow-open", mark, line)?;
    }
    throttle(desk, FAST)?;
    desk.drivers("slow-open-cancelled")?;

    let open = |desk: &mut Desk<'_>, step: &str, notes: &str| {
        desk.open_menu(&format!("{step}-menu"))?;
        desk.open_row(TESTAPP)?;
        desk.testapp(step, notes, Some(""))
    };
    open(desk, "opens-after-cancel", notes)?;
    same_memory("after-cancel", desk.close_tab(1)?, alone)?;

    // TESTAPP ends a program that is loading, and itself before that one has
    // noticed: it is an orphan when it ends.
    open(desk, "before-abandoned", notes)?;
    desk.point_plus()?;
    throttle(desk, SLOW_READS)?;
    let mark = desk.mark();
    desk.key("backspace")?;
    desk.line(mark, "testapp: abandoned errno=0")?;
    desk.line(mark, "desktop: TESTAPP crashed")?;
    desk.crashed(CRASHED);
    desk.back_to_plus()?;
    // Only "0 kept" for TESTAPP here, not the count of free frames: the orphan
    // may still be in a disk read, and its memory comes back at the first reap
    // after that.
    desk.returned(mark)?;
    throttle(desk, FAST)?;
    // The next program loads after the orphan is done with the disk. By the
    // time it closes, every frame must be back: a real leak fails here.
    open(desk, "opens-after-abandoned", notes)?;
    same_memory("after-abandoned", desk.close_tab(1)?, alone)?;

    // Saving.
    open(desk, "before-slow-save", notes)?;
    // What is typed after opening the file again goes before the rest.
    let (third, rest) = TYPED.split_at(5);
    let (first, second) = rest.split_at(5);
    video::keys(&mut desk.hmp, first)?;
    desk.point_plus()?;
    desk.testapp("typed-for-slow-save", &format!("{first}{notes}"), Some(""))?;
    throttle(desk, SLOW_WRITES)?;
    let mark = desk.mark();
    desk.key("ret")?;
    others_go_on(desk, "slow-save", mark, "testapp: saved")?;
    desk.wait_line(mark, SAVED, SLOW_SAVE)?;

    // Its tab is closed in the middle of the next one.
    video::keys(&mut desk.hmp, second)?;
    let two = format!("{first}{second}{notes}");
    desk.testapp("typed-for-cut-save", &two, None)?;
    let mark = desk.mark();
    desk.key("ret")?;
    still_waits(desk, "cut-save", mark, "testapp: saved")?;
    // The tab is gone at once; its program ends when the save under the slow
    // disk is over, so the close line comes late (SLOW_SAVE).
    desk.leave_tab_nearby(1)?;
    desk.wait_line(mark, "desktop: closed TESTAPP", SLOW_SAVE)?;
    let returned = desk.returned(mark)?;
    still_waits(desk, "cut-save", mark, "testapp: saved")?;
    same_memory("cut-save", returned, alone)?;
    throttle(desk, FAST)?;
    desk.drivers("after-cut-save")?;
    open(desk, "read-after-cut-save", &two)?;
    same_memory("read-after-cut-save", desk.close_tab(1)?, alone)?;

    // Its tab is closed with a file open that is not on the disk yet: whoever
    // closes it does not wait for that, and it gets there.
    open(desk, "before-left-open", &two)?;
    video::keys(&mut desk.hmp, third)?;
    let all = format!("{TYPED}{notes}");
    desk.point_plus()?;
    desk.testapp("typed-for-left-open", &all, Some(""))?;
    let mark = desk.mark();
    desk.key("home")?;
    desk.line(mark, "testapp: left open /APP/TESTAPP/NOTES.TXT")?;
    throttle(desk, SLOW_WRITES)?;
    let mark = desk.mark();
    desk.leave_tab_nearby(1)?;
    desk.back_to_plus()?;
    others_go_on(desk, "left-open", mark, "desktop: closed TESTAPP")?;
    desk.wait_line(mark, "desktop: closed TESTAPP", SLOW_SAVE)?;
    same_memory("left-open", desk.returned(mark)?, alone)?;
    throttle(desk, FAST)?;
    desk.drivers("after-left-open")?;
    open(desk, "read-after-left-open", &all)?;
    Ok(alone)
}

/// TESTAPP, in the second tab, waits for a server that accepts and says
/// nothing, and then for one that does not even accept. It is ended both times.
/// `listen` starts the first. TESTAPP is open again at the end, with `notes`.
pub(super) fn silent_servers(
    desk: &mut Desk<'_>,
    alone: Returned,
    notes: &str,
    listen: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    listen()?;
    desk.point_plus()?;
    let mark = desk.mark();
    desk.key("end")?;
    desk.line(mark, "testapp: tls start")?;
    others_go_on(desk, "silent-server", mark, "testapp: tls errno")?;
    let returned = desk.close_tab_nearby(1)?;
    still_waits(desk, "silent-server", mark, "testapp: tls errno")?;
    same_memory("silent-server", returned, alone)?;

    desk.open_menu("menu-after-silent-server")?;
    desk.open_row(TESTAPP)?;
    desk.point_plus()?;
    let link = |desk: &mut Desk<'_>, state: &str| {
        let command = format!("set_link net0 {state}");
        desk.hmp
            .command(&command)
            .map(drop)
            .map_err(|e| format!("{command}: {e}"))
    };
    link(desk, "off")?;
    let mark = desk.mark();
    desk.key("right")?;
    let returned = desk.close_tab_nearby(1)?;
    still_waits(desk, "no-server", mark, "testapp: tcp")?;
    same_memory("no-server", returned, alone)?;
    link(desk, "on")?;

    desk.open_menu("menu-after-no-server")?;
    desk.open_row(TESTAPP)?;
    desk.testapp("testapp-after-no-server", notes, Some(""))
}
