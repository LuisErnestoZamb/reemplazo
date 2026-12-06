//! The shell process: the console owner, the tab bar, the Home tab, the IPC
//! fan-out and every serial marker.
//!
//! Increments landed here so far: the bar window and the `§7 F7` fault
//! self-test (1), the Home launcher with its keyboard selection (2).

use user_gpui::{Canvas, Rgba};
use user_tabshell as model;
use userlib as sys;

use crate::window::{Pane, point, rect};

/// Write one marker line with a single `write` syscall (a line can never be
/// split by a kernel emission between two calls).
pub(crate) fn marker(text: &str) {
    let mut line = model::Line::new();
    line.text(text);
    sys::write_str(line.finish());
}

pub(crate) fn emit(line: &mut model::Line) {
    sys::write_str(line.finish());
}

pub(crate) fn die(what: &str, errno: i64) -> ! {
    let mut line = model::Line::new();
    line.text("FATAL: tabshell: ")
        .text(what)
        .text(" (errno ")
        .dec(errno)
        .text(")");
    sys::write_str(line.finish());
    sys::exit(1)
}

/// One bar chip: fill plus a one-scale label.
fn draw_chip(canvas: &mut Canvas<'_>, index: usize, label: &str, active: bool) {
    let (x, y, width, height) = model::chip_client_rect(index);
    let bg = if active {
        model::ACTIVE_TAB_BG
    } else {
        model::INACTIVE_TAB_BG
    };
    canvas.fill_rect(rect(x, y, width, height), Rgba::from_rgb(bg));
    let glyph = 8 * model::CHIP_SCALE as i32;
    canvas.draw_text(
        point(x + model::LABEL_INSET, y + (height - glyph) / 2),
        label,
        Rgba::from_rgb(model::TEXT_FG),
        Rgba::from_rgb(bg),
        model::CHIP_SCALE,
    );
}

/// Paint the whole bar from the tab state.
pub(crate) fn draw_bar(bar: &mut Pane, tabs: &model::Tabs) {
    let focus = tabs.focus();
    bar.paint(|canvas| {
        canvas.clear(Rgba::from_rgb(model::BAR_BG));
        draw_chip(
            canvas,
            model::HOME_CHIP_INDEX,
            "Inicio",
            focus == model::Focus::Home,
        );
        for index in 0..model::MAX_APP_TABS {
            if let Some(tab) = tabs.tab(index) {
                draw_chip(
                    canvas,
                    model::tab_chip_index(index),
                    tab.role.chip_label(),
                    focus == model::Focus::Tab(index),
                );
            }
        }
    });
}

/// Paint the Home tab: the title and the compiled-in launcher rows, with the
/// selection drawn as the row's background.
pub(crate) fn draw_home(home: &mut Pane, launcher: &model::Launcher) {
    let selected = launcher.selection();
    home.paint(|canvas| {
        canvas.clear(Rgba::from_rgb(model::HOME_BG));
        canvas.draw_text(
            point(12, 12),
            "Inicio",
            Rgba::from_rgb(model::TEXT_FG),
            Rgba::from_rgb(model::HOME_BG),
            2,
        );
        for (index, role) in model::Role::ALL.iter().enumerate() {
            let (x, y, width, height) = model::list_row_rect(index);
            let bg = if index == selected {
                model::SELECTION_BG
            } else {
                model::HOME_BG
            };
            canvas.fill_rect(rect(x, y, width, height), Rgba::from_rgb(bg));
            let glyph = 8 * model::LIST_SCALE as i32;
            canvas.draw_text(
                point(x + model::LIST_TEXT_INSET, y + (height - glyph) / 2),
                role.chip_label(),
                Rgba::from_rgb(model::TEXT_FG),
                Rgba::from_rgb(bg),
                model::LIST_SCALE,
            );
        }
    });
}

/// A bounded wait for `pid` to be reaped, returning its exit code. `EBUSY`
/// means alive; the clock is only a safety net (a poll cap covers a broken
/// clock, exactly like the desktop's fallback).
pub(crate) fn reap_within(pid: u32, budget_ms: i64) -> Option<i64> {
    let start = sys::time();
    let deadline = start.saturating_add(budget_ms);
    let mut polls = 0u32;
    loop {
        let code = sys::waitpid(pid, 0);
        if code != sys::EBUSY {
            return Some(code);
        }
        polls = polls.saturating_add(1);
        let timed_out = polls > 400_000 || (start >= 0 && sys::time() > deadline);
        if timed_out {
            return None;
        }
        let _ = sys::yield_now();
    }
}

/// Increment 1 (`§7 F7`): spawn the self-test child, which presents one
/// window and faults at once. If the kernel's fault-resume branch works the
/// shell is reaped back in with exit code 1; without it the machine reboots
/// and the lane never sees `TABSHELL_FAULT_RESUME_OK`.
fn self_test() -> bool {
    let pid = sys::spawn(model::SPAWN_IMAGE, b"selftest\0");
    if pid <= 0 {
        let mut line = model::open_failed(if pid == 0 { sys::EINVAL } else { pid });
        emit(&mut line);
        return false;
    }
    let code = reap_within(pid as u32, 15_000);
    // The self-test child's `S` is not used by any protocol flow and must not
    // linger in the shell's inbox for the next parser session.
    let _ = sys::ipc_close();
    let Some(code) = code else {
        let _ = sys::kill(pid as u32);
        marker(model::MARK_TAB_WEDGED);
        return false;
    };
    // The kernel's fault path publishes code 1 (`fault_hook`); a clean exit 0
    // here would mean the child never faulted.
    code == 1
}

/// The shell's retained state: both permanent panes and the tab model.
pub(crate) struct Shell {
    bar: Pane,
    home: Pane,
    tabs: model::Tabs,
    launcher: model::Launcher,
}

impl Shell {
    /// Open both panes, paint them and put the first Home scene on the panel.
    fn boot() -> Self {
        let mut bar = match Pane::open(
            model::BAR_X,
            model::BAR_Y,
            model::CLIENT_W,
            model::BAR_CLIENT_H,
            "shell",
        ) {
            Ok(pane) => pane,
            Err(errno) => die("cannot create the bar", errno),
        };
        let (width, height) = crate::window::content_size();
        let mut home = match Pane::open(model::CONTENT_X, model::CONTENT_Y, width, height, "inicio")
        {
            Ok(pane) => pane,
            Err(errno) => die("cannot create the Home tab", errno),
        };
        let tabs = model::Tabs::new();
        let launcher = model::Launcher::new();
        draw_bar(&mut bar, &tabs);
        draw_home(&mut home, &launcher);
        // The bar window exists first so the Home present renders both.
        if let Err(errno) = bar.present() {
            die("cannot present the bar", errno);
        }
        if let Err(errno) = home.present() {
            die("cannot present the Home tab", errno);
        }
        Self {
            bar,
            home,
            tabs,
            launcher,
        }
    }

    fn paint_bar(&mut self) {
        draw_bar(&mut self.bar, &self.tabs);
    }

    fn paint_home(&mut self) {
        draw_home(&mut self.home, &self.launcher);
    }

    fn present_bar(&mut self) -> Result<(), i64> {
        self.bar.present()
    }

    fn show_home(&mut self) -> Result<(), i64> {
        self.paint_home();
        self.home.present()?;
        self.paint_bar();
        self.bar.present()
    }

    fn on_key(&mut self, key: i64) -> Result<(), i64> {
        match model::shell_key(self.tabs.focus(), key) {
            model::KeyAction::MoveSelection(delta) => {
                self.launcher.move_by(delta);
                self.show_home()
            }
            model::KeyAction::CycleTab(delta) => {
                self.tabs.cycle(delta);
                self.present_bar()
            }
            // The spawn lands in the next increment; Delete/Esc/printable are
            // Home-inert by the key map and Forward is unreachable here.
            _ => Ok(()),
        }
    }
}

pub fn run() -> ! {
    let mut shell = Shell::boot();
    marker(model::MARK_LAUNCH);

    if !self_test() {
        die("fault self-test did not resume the shell", 1);
    }
    marker(model::MARK_FAULT_RESUME);
    // The self-test child's window is dead; presenting Home prunes it from the
    // scene (the compositor's dead-owner collection) and restores the panel.
    if let Err(errno) = shell.show_home() {
        die("cannot restore the Home tab", errno);
    }

    loop {
        let key = sys::key_read();
        if key != model::KEY_NONE
            && let Err(errno) = shell.on_key(key)
        {
            die("key handling failed", errno);
        }
        let _ = sys::yield_now();
    }
}
