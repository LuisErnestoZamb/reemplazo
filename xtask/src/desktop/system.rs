//! The menu of the square at the top right and the settings, on the real
//! kernel: the computer goes off, the settings are a tab like the others, the
//! kernel's log is on the screen, and the SSH server stops and starts (issues
//! #72 and #73).

use super::drive::Desk;
use super::screen::{CHROME_HEIGHT, CONTENT_MARGIN};
use super::*;
use user_desktop::lang::Lang;

pub(super) const LABEL: &str = "desktop-power-off";
/// The rows of the square's menu, and of the question that takes its place.
const POWER_OFF: usize = 0;
const SETTINGS: usize = 2;
const QUESTION: usize = 0;
const YES: usize = 1;
const NO: usize = 2;
const OFF: &str = "power: off requested";
/// Lines of the kernel's log that have to be in sight.
const LOG_LINES: usize = 3;

/// QEMU without `-no-reboot`: it ends when the machine goes off, and a machine
/// that restarts instead boots again.
pub(super) fn may_restart(args: &mut Vec<String>) -> Result<(), String> {
    let before = args.len();
    args.retain(|arg| arg != "-no-reboot");
    match before - args.len() {
        1 => Ok(()),
        _ => Err("QEMU's command line has no -no-reboot".into()),
    }
}

fn click_square(desk: &mut Desk<'_>) -> Result<(), String> {
    desk.click_at(desk.shown.target(desk.width(), Hit::System))
}

/// Where a row of either menu is.
fn row(desk: &Desk<'_>, index: usize) -> (i32, i32) {
    let origin = Menu::system(desk.width(), 3).rows()[index].origin;
    (origin.x.0 + 130, origin.y.0 + 16)
}

fn click_row(desk: &mut Desk<'_>, index: usize) -> Result<(), String> {
    desk.click_at(row(desk, index))
}

/// Choose the settings in the menu. Their tab is the active one, and there is
/// only one, wherever the person was before.
pub(super) fn open_settings(desk: &mut Desk<'_>, step: &str) -> Result<(), String> {
    click_square(desk)?;
    click_row(desk, SETTINGS)?;
    desk.settings_opened();
    desk.park()?;
    desk.look(step)
}

/// The settings open once, switch and close like the tab of any program, and
/// show the kernel's log meanwhile.
fn settings_are_a_tab(desk: &mut Desk<'_>) -> Result<(), String> {
    open_settings(desk, "settings")?;
    let place = Settings::new(desk.width());
    desk.click_at(place.section(2))?;
    desk.click_at(place.switch())?;
    desk.park()?;
    desk.kernel_log("kernel-log", LOG_LINES)?;
    // They have no process.
    desk.nothing_started()?;

    desk.open_menu("menu-beside-settings")?;
    desk.open_row(TESTAPP)?;
    desk.testapp("testapp-beside-settings", NOTES_LINE, Some(""))?;
    open_settings(desk, "settings-again")?;
    desk.kernel_log("kernel-log-again", LOG_LINES)?;
    desk.key("tab")?;
    desk.next_tab();
    desk.testapp("tab-leaves-settings", NOTES_LINE, Some(""))?;
    desk.click_tab(0)?;
    desk.park()?;
    desk.kernel_log("click-on-settings", LOG_LINES)?;

    desk.key("esc")?;
    desk.settings_closed()?;
    desk.testapp("esc-closes-settings", NOTES_LINE, Some(""))?;
    open_settings(desk, "settings-third")?;
    desk.click_at(desk.shown.target(desk.width(), Hit::Close(1)))?;
    desk.settings_closed()?;
    desk.park()?;
    desk.testapp("x-closes-settings", NOTES_LINE, Some(""))?;
    desk.close_tab(0)?;
    desk.park()?;
    desk.look("settings-closed")
}

/// Three tabs change places with the keys and with the pointer, and the titles
/// on the strip with them (issue #36). From the home screen and back to it.
fn tabs_are_moved(desk: &mut Desk<'_>) -> Result<(), String> {
    desk.open_menu("menu-first-tab")?;
    desk.open_row(DRIVERS)?;
    desk.open_menu("menu-second-tab")?;
    desk.open_row(TESTAPP)?;
    open_settings(desk, "opening-order")?;

    // Devices, Testapp, Settings: the last one to the first place, and there
    // the key does nothing more.
    desk.move_tab("ctrl-l", 1)?;
    desk.look("settings-moved-left")?;
    desk.move_tab("ctrl-l", 0)?;
    desk.look("settings-first")?;
    desk.move_tab("ctrl-l", 0)?;
    desk.look("settings-still-first")?;
    desk.move_tab("ctrl-r", 1)?;
    desk.look("settings-moved-right")?;

    // Devices, Settings, Testapp: the keys do not reach the program.
    desk.click_tab(2)?;
    desk.park()?;
    desk.move_tab("ctrl-r", 2)?;
    desk.testapp("testapp-still-last", NOTES_LINE, Some(""))?;
    desk.move_tab("ctrl-l", 1)?;
    desk.testapp("testapp-moved-left", NOTES_LINE, Some(""))?;

    // Devices, Testapp, Settings: the Tab key follows the order in sight.
    desk.drag_tab("dragged-to-the-end", 0, 2)?;
    desk.park()?;
    desk.drivers("dragged-tab-is-active")?;
    desk.key("tab")?;
    desk.next_tab();
    desk.testapp("tab-follows-the-order", NOTES_LINE, Some(""))?;
    desk.drag_tab("dragged-to-the-start", 2, 0)?;
    desk.drag_tab_away("dropped-off-the-strip", 1)?;

    // Devices, Testapp, Settings: closed and opened again, it goes last.
    desk.close_tab(1)?;
    desk.open_menu("menu-reopen")?;
    desk.open_row(TESTAPP)?;
    desk.testapp("reopened-last", NOTES_LINE, Some(""))?;

    desk.close_tab(2)?;
    desk.key("esc")?;
    desk.settings_closed()?;
    desk.close_tab(0)?;
    desk.park()?;
    desk.look("moved-tabs-closed")
}

/// Each language in the settings, on the strip, in the menu of the programs and
/// on the home screen. At first it is English, because nobody chose one.
fn languages(desk: &mut Desk<'_>) -> Result<(), String> {
    let place = Settings::new(desk.width());
    open_settings(desk, "settings-language")?;
    desk.click_at(place.section(3))?;
    desk.park()?;
    desk.speaks("language-default", Lang::English)?;
    for (row, code, lang) in [
        (1, "es", Lang::Spanish),
        (2, "fr", Lang::French),
        (0, "en", Lang::English),
    ] {
        desk.click_at(place.language(row))?;
        desk.park()?;
        desk.speaks(&format!("language-{code}"), lang)?;
        // One open program, and the hint about the Tab key.
        desk.open_menu(&format!("menu-{code}"))?;
        desk.open_row(TESTAPP)?;
        // The settings' title changes places in this language too.
        desk.move_tab("ctrl-l", 0)?;
        desk.look(&format!("tab-moved-{code}"))?;
        desk.move_tab("ctrl-r", 1)?;
        desk.look(&format!("tab-back-{code}"))?;
        desk.open_menu(&format!("menu-open-{code}"))?;
        desk.key("esc")?;
        desk.shown.menu = None;
        desk.close_tab(1)?;
        desk.key("esc")?;
        desk.settings_closed()?;
        desk.park()?;
        desk.look(&format!("home-{code}"))?;
        // They open on the section where they were.
        open_settings(desk, &format!("settings-{code}"))?;
        desk.speaks(&format!("language-kept-{code}"), lang)?;
    }
    desk.key("esc")?;
    desk.settings_closed()?;
    desk.look("languages-done")
}

pub(super) fn power_off(desk: &mut Desk<'_>) -> Result<(), String> {
    desk.home()?;
    settings_are_a_tab(desk)?;
    tabs_are_moved(desk)?;
    languages(desk)?;

    // The first click asks, the second one is on the question.
    click_square(desk)?;
    click_row(desk, POWER_OFF)?;
    click_row(desk, QUESTION)?;
    click_row(desk, NO)?;
    desk.park()?;
    desk.look("not-off")?;
    if desk.has_line(0, OFF) {
        return Err("the computer goes off without a yes".into());
    }

    let how = say_yes(desk)?;
    println!("{LABEL}: the machine is off, and QEMU ended: {how}");
    Ok(())
}

/// Turn the machine off. Returns what the kernel said about how.
pub(super) fn say_yes(desk: &mut Desk<'_>) -> Result<String, String> {
    let mark = desk.mark();
    click_square(desk)?;
    click_row(desk, POWER_OFF)?;
    let yes = row(desk, YES);
    desk.press_last(yes)?;
    desk.line(mark, OFF)?;
    let how = desk.line(mark, "power: off via ")?;
    ended(desk.observer)?;
    let lines = &desk.observer.lines[mark..];
    let restarted = |line: &&String| line.contains("reset") || line.contains("BOOT_OK");
    if let Some(line) = lines.iter().find(restarted) {
        return Err(format!("the machine restarted: {line}"));
    }
    let last = lines.iter().rfind(|line| line.starts_with("power: "));
    if last.map(|line| line.trim_end()) != Some(&how) {
        return Err(format!("the first try, {how:?}, was not enough: {last:?}"));
    }
    Ok(how)
}

/// QEMU closed its output.
fn ended(observer: &mut Observer) -> Result<(), String> {
    let deadline = Instant::now() + KEY_STEP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match observer.rx.recv_timeout(remaining) {
            Ok(line) => observer.record(line),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err("QEMU still runs: the machine did not go off".into());
            }
        }
    }
}

/// Stop and start the SSH server with its switch, more than once. `stopped` and
/// `running` look at it from outside.
pub(super) fn switch_ssh(
    desk: &mut Desk<'_>,
    stopped: impl Fn() -> Result<(), String>,
    running: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    open_settings(desk, "settings")?;
    let switch = Settings::new(desk.width()).switch();
    for _ in 0..3 {
        let mark = desk.mark();
        desk.click_at(switch)?;
        desk.line(mark, "sshd3: the person stops the service pid=")?;
        stopped()?;
        let mark = desk.mark();
        desk.click_at(switch)?;
        desk.line(mark, "sshd3: spawned pid=")?;
        desk.line(mark, "SSHD_LISTEN_OK")?;
        running()?;
    }
    desk.key("esc")?;
    desk.settings_closed()?;
    desk.park()?;
    desk.look("ssh-switched")
}

/// Where the parts of the settings are, which fill their tab.
pub(super) struct Settings {
    /// Right end of the section next to the menu at the left.
    right: i32,
}

impl Settings {
    /// On a desktop of this width.
    pub(super) fn new(width: i32) -> Self {
        let room = width - CONTENT_MARGIN - 20;
        Settings {
            right: room.min(CONTENT_MARGIN + 200 + 680),
        }
    }

    fn section(&self, row: i32) -> (i32, i32) {
        (CONTENT_MARGIN + 100, CHROME_HEIGHT + 8 + row * 36 + 18)
    }

    fn switch(&self) -> (i32, i32) {
        (self.right - 20, CHROME_HEIGHT + 31)
    }

    /// A point on the row of a language, clear of its name.
    fn language(&self, row: i32) -> (i32, i32) {
        (CONTENT_MARGIN + 400, CHROME_HEIGHT + 20 + row * 36 + 18)
    }

    /// Where the first line of the log is.
    pub(super) fn log(&self) -> (i32, i32) {
        (CONTENT_MARGIN + 208, CHROME_HEIGHT + 62)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_are_where_the_desktop_puts_them() {
        // Read off a picture of the desktop, 1280x800.
        let place = Settings::new(1280);
        assert_eq!(place.section(2), (104, 168));
        assert_eq!(place.language(2), (404, 180));
        assert_eq!(place.switch(), (864, 101));
        assert_eq!(place.log(), (212, 132));
        // The narrowest one has less room.
        assert_eq!(Settings::new(864).switch(), (820, 101));
    }

    #[test]
    fn a_restart_does_not_pass_for_off() {
        let mut args = vec!["-m".to_string(), "-no-reboot".into()];
        may_restart(&mut args).unwrap();
        assert_eq!(args, ["-m"]);
        assert!(may_restart(&mut args).is_err());
    }
}
