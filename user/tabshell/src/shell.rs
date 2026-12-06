//! The shell process: the console owner, the tab bar, the Home tab, the IPC
//! fan-out and every serial marker.
//!
//! Increment 1 of the packet: boot into the bar window, prove the kernel's
//! fault-resume branch with a self-test child (`§7 F7`), then stay alive.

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
    let Some(code) = reap_within(pid as u32, 15_000) else {
        let _ = sys::kill(pid as u32);
        marker(model::MARK_TAB_WEDGED);
        return false;
    };
    // The kernel's fault path publishes code 1 (`fault_hook`); a clean exit 0
    // here would mean the child never faulted.
    code == 1
}

pub fn run() -> ! {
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
    let tabs = model::Tabs::new();
    draw_bar(&mut bar, &tabs);
    if let Err(errno) = bar.present() {
        die("cannot present the bar", errno);
    }
    marker(model::MARK_LAUNCH);

    if !self_test() {
        die("fault self-test did not resume the shell", 1);
    }
    marker(model::MARK_FAULT_RESUME);

    // Increment 1 leaves an idle shell: it keeps the console and the bar
    // alive. The key loop, the Home tab and the app lifecycle land in the
    // next increments.
    loop {
        let _ = sys::key_read();
        let _ = sys::yield_now();
    }
}
