//! The shell process: the console owner, the tab bar, the Home tab, the IPC
//! fan-out and every serial marker.
//!
//! Increments landed here: the bar window and the `§7 F7` fault self-test
//! (1), the Home launcher with its keyboard selection (2), the app lifecycle
//! — open = `Spawn`, close = `Kill`, key forwarding over IPC — with the
//! ordered `hide → hidden-ack → show → shown-ack` transitions (3).

use user_gpui::{Canvas, Rgba};
use user_tabshell as model;
use userlib as sys;

use crate::window::{Pane, point, rect};

/// What currently occupies the content rectangle. Exactly one content window
/// exists at any moment (D-44); `None` means the bar alone is on screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Content {
    Home,
    App(u32),
}

/// What an `await_ack` call is waiting for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Shown,
    Hidden,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ack {
    Shown,
    Hidden,
    /// The child reported a refused start (never a crash).
    Failed(i64),
    /// The child was reaped while waiting (already consumed).
    Dead(i64),
    Timeout,
}

enum HideOutcome {
    Hidden,
    Died(u32, i64),
    Wedged(u32),
}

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

/// The shell's retained state: both permanent panes, the tab model and the
/// one content window that currently exists.
pub(crate) struct Shell {
    bar: Pane,
    home: Pane,
    tabs: model::Tabs,
    launcher: model::Launcher,
    parser: model::ChildParser,
    shown: Option<Content>,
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
            parser: model::ChildParser::new(),
            shown: Some(Content::Home),
        }
    }

    fn paint_bar(&mut self) {
        draw_bar(&mut self.bar, &self.tabs);
    }

    fn present_bar(&mut self) -> Result<(), i64> {
        self.bar.present()
    }

    /// Paint the Home pane, present it (creating its window) and then refresh
    /// the bar. Two presents, both full-scene: the accepted F1 cost.
    fn show_home(&mut self) -> Result<(), i64> {
        draw_home(&mut self.home, &self.launcher);
        self.home.present()?;
        self.paint_bar();
        self.bar.present()
    }

    /// Send one shell → app message. A failed **key** delivery is a dropped
    /// event with one diagnostic, never truncation; a failed show/hide is
    /// detected by the death check in `await_ack`.
    fn send(&mut self, pid: u32, msg: model::AppMsg) {
        let (bytes, len) = model::encode_app(msg);
        let status = sys::ipc_send(sys::ipc_handle(pid), &bytes[..len]);
        if status < 0
            && let model::AppMsg::Key(_) = msg
        {
            let mut line = model::key_dropped(status);
            emit(&mut line);
        }
    }

    /// Drain every queued app → shell message. Key echoes and protocol errors
    /// are reported as they arrive; the first ack-relevant message is returned
    /// (keys after it stay queued for the next drain, so nothing is lost).
    fn drain(&mut self, want: Option<Want>) -> Option<Ack> {
        loop {
            let mut byte = [0u8; 1];
            if sys::ipc_recv(&mut byte) != 1 {
                return None;
            }
            match self.parser.feed(byte[0]) {
                model::Feed::Message(model::ChildMsg::Key(byte)) => {
                    let mut line = model::key_routed(byte);
                    emit(&mut line);
                }
                model::Feed::Message(model::ChildMsg::Failed(errno)) => {
                    return Some(Ack::Failed(errno));
                }
                model::Feed::Message(model::ChildMsg::Shown) => {
                    if want == Some(Want::Shown) {
                        return Some(Ack::Shown);
                    }
                }
                model::Feed::Message(model::ChildMsg::Hidden) => {
                    if want == Some(Want::Hidden) {
                        return Some(Ack::Hidden);
                    }
                }
                model::Feed::Pending => {}
                model::Feed::Unknown(op) => {
                    let mut line = model::protocol_error(op);
                    emit(&mut line);
                }
            }
        }
    }

    /// Wait for one ack from `pid`, draining key echoes and protocol errors on
    /// the way. Deaths are reported, never waited through.
    fn await_ack(&mut self, pid: u32, want: Want, budget_ms: i64) -> Ack {
        let start = sys::time();
        let deadline = start.saturating_add(budget_ms);
        let mut polls = 0u32;
        loop {
            let code = sys::waitpid(pid, 0);
            if code != sys::EBUSY {
                return Ack::Dead(code);
            }
            if let Some(ack) = self.drain(Some(want)) {
                return ack;
            }
            polls = polls.saturating_add(1);
            let timed_out = polls > 200_000 || (start >= 0 && sys::time() > deadline);
            if timed_out {
                return Ack::Timeout;
            }
            let _ = sys::yield_now();
        }
    }

    fn tab_index(&self, pid: u32) -> Option<usize> {
        (0..model::MAX_APP_TABS)
            .find(|index| self.tabs.tab(*index).is_some_and(|tab| tab.pid == pid))
    }

    fn current_content(&self) -> Content {
        match self.tabs.focused() {
            Some(tab) => Content::App(tab.pid),
            None => Content::Home,
        }
    }

    fn announce_focus(&mut self) {
        match self.current_content() {
            Content::Home => marker(model::MARK_FOCUS_HOME),
            Content::App(_) => {
                if let Some(tab) = self.tabs.focused() {
                    let mut line = model::role_line(model::MARK_TAB_ACTIVE, tab.role);
                    emit(&mut line);
                }
            }
        }
    }

    /// A tab died (crash or a clean exit nobody initiated). Close it, report
    /// it, and re-focus whatever the model chose — the shell always survives.
    fn after_death(&mut self, pid: u32, code: i64) -> Result<(), i64> {
        // Only the shown tab's window died with it; a hidden tab's death
        // leaves the visible scene untouched.
        if self.shown == Some(Content::App(pid)) {
            self.shown = None;
        }
        let Some(index) = self.tab_index(pid) else {
            return Ok(());
        };
        self.tabs.close(index);
        if code != 0 {
            let mut line = model::crash_closed(code);
            emit(&mut line);
        } else {
            marker(model::MARK_CLOSE);
        }
        let target = self.current_content();
        self.set_content(target)?;
        self.announce_focus();
        if code != 0 {
            marker(model::MARK_SHELL_ALIVE);
        }
        Ok(())
    }

    /// Kill and reap a wedged tab, then drop it from the model.
    fn discard(&mut self, pid: u32) {
        let _ = sys::kill(pid);
        let _ = reap_within(pid, 2000);
        if let Some(index) = self.tab_index(pid) {
            self.tabs.close(index);
        }
        self.shown = None;
    }

    /// Destroy the currently shown content window, ordered by acks.
    fn hide_shown(&mut self) -> Result<HideOutcome, i64> {
        match self.shown.take() {
            None => Ok(HideOutcome::Hidden),
            Some(Content::Home) => {
                self.home.hide()?;
                Ok(HideOutcome::Hidden)
            }
            Some(Content::App(pid)) => {
                self.send(pid, model::AppMsg::Hide);
                match self.await_ack(pid, Want::Hidden, 2000) {
                    Ack::Hidden => Ok(HideOutcome::Hidden),
                    Ack::Dead(code) => Ok(HideOutcome::Died(pid, code)),
                    _ => {
                        // Never a silent overlap (packet §4.4): the wedged tab
                        // is named and closed.
                        marker(model::MARK_TAB_WEDGED);
                        Ok(HideOutcome::Wedged(pid))
                    }
                }
            }
        }
    }

    /// Make `target` the one content window, in the ordered hide/show
    /// sequence. Every failure is reported; the shell never enters a state
    /// with two content windows.
    fn set_content(&mut self, target: Content) -> Result<(), i64> {
        if self.shown == Some(target) {
            return Ok(());
        }
        match self.hide_shown()? {
            HideOutcome::Hidden => {}
            HideOutcome::Died(pid, code) => {
                self.after_death(pid, code)?;
                return Ok(());
            }
            HideOutcome::Wedged(pid) => {
                self.discard(pid);
                let next = self.current_content();
                if next != target {
                    return self.set_content(next);
                }
            }
        }
        match target {
            Content::Home => {
                // Focus landing on Home always shows the list from row 0 —
                // Esc, a close and a crash all return here with the same
                // scene (the lane pins it as HOME_SCENE).
                self.launcher.reset();
                self.show_home()?;
                self.shown = Some(Content::Home);
                Ok(())
            }
            Content::App(pid) => {
                if self.tab_index(pid).is_none() {
                    return Ok(());
                }
                self.send(pid, model::AppMsg::Show);
                match self.await_ack(pid, Want::Shown, 2000) {
                    Ack::Shown => {
                        self.shown = Some(target);
                        self.paint_bar();
                        self.present_bar()
                    }
                    Ack::Dead(code) => {
                        self.after_death(pid, code)?;
                        Ok(())
                    }
                    _ => {
                        marker(model::MARK_TAB_WEDGED);
                        self.discard(pid);
                        let next = self.current_content();
                        if next != target {
                            return self.set_content(next);
                        }
                        Ok(())
                    }
                }
            }
        }
    }

    /// Open the launcher's selection: singleton focus, cap refusal, or a spawn
    /// that only becomes a tab after the child's `shown` ack.
    fn open_selected(&mut self) -> Result<(), i64> {
        let role = self.launcher.selected();
        match self.tabs.plan_open(role) {
            model::OpenOutcome::Existing(index) => {
                self.tabs.activate(index);
                let target = self.current_content();
                self.set_content(target)?;
                let mut line = model::role_line(model::MARK_SINGLETON, role);
                emit(&mut line);
                self.announce_focus();
                Ok(())
            }
            model::OpenOutcome::CapReached => {
                marker(model::MARK_TAB_CAP);
                Ok(())
            }
            model::OpenOutcome::Opened(index) => self.spawn_role(role, index),
        }
    }

    fn spawn_role(&mut self, role: model::Role, index: usize) -> Result<(), i64> {
        // One content window: hide Home before the child presents its own.
        if let Some(Content::Home) = self.shown {
            self.home.hide()?;
            self.shown = None;
        }
        let pid = sys::spawn(model::SPAWN_IMAGE, role.argv());
        if pid <= 0 {
            let mut line = model::open_failed(if pid == 0 { sys::EINVAL } else { pid });
            emit(&mut line);
            let target = self.current_content();
            return self.set_content(target);
        }
        let pid = pid as u32;
        match self.await_ack(pid, Want::Shown, 2000) {
            Ack::Shown => {
                if !self.tabs.commit_open(index, role, pid) {
                    // The slot moved between plan and commit: never publish a
                    // phantom tab.
                    self.discard(pid);
                    let mut line = model::open_failed(sys::EINVAL);
                    emit(&mut line);
                    let target = self.current_content();
                    return self.set_content(target);
                }
                self.shown = Some(Content::App(pid));
                let mut line = model::role_line(model::MARK_OPEN, role);
                emit(&mut line);
                self.paint_bar();
                self.present_bar()
            }
            Ack::Failed(errno) => {
                let _ = reap_within(pid, 2000);
                let mut line = model::open_failed(errno);
                emit(&mut line);
                let target = self.current_content();
                self.set_content(target)
            }
            Ack::Dead(code) => {
                let mut line = model::open_failed(code);
                emit(&mut line);
                let target = self.current_content();
                self.set_content(target)
            }
            Ack::Timeout | Ack::Hidden => {
                marker(model::MARK_TAB_WEDGED);
                self.discard(pid);
                let target = self.current_content();
                self.set_content(target)
            }
        }
    }

    /// Esc: hide the focused app, focus Home with the selector on row 0.
    fn focus_home(&mut self) -> Result<(), i64> {
        self.tabs.focus_home();
        self.launcher.reset();
        self.set_content(Content::Home)?;
        self.announce_focus();
        Ok(())
    }

    fn cycle(&mut self, delta: i32) -> Result<(), i64> {
        self.tabs.cycle(delta);
        let target = self.current_content();
        self.set_content(target)?;
        self.announce_focus();
        Ok(())
    }

    /// Delete: hide (ordered), `Kill`, then a close only after `waitpid`
    /// reaps code 0 (packet §4.3).
    fn close_focused(&mut self) -> Result<(), i64> {
        let Some(tab) = self.tabs.focused() else {
            return Ok(());
        };
        match self.hide_shown()? {
            HideOutcome::Hidden => {}
            HideOutcome::Died(pid, code) => {
                self.after_death(pid, code)?;
                return Ok(());
            }
            HideOutcome::Wedged(pid) => {
                self.discard(pid);
                let target = self.current_content();
                self.set_content(target)?;
                self.announce_focus();
                return Ok(());
            }
        }
        let status = sys::kill(tab.pid);
        if status != 0 {
            let mut line = model::close_failed(status);
            emit(&mut line);
            // A refused kill leaves the tab open (and hidden): re-show it so
            // the UI tells the truth.
            let target = self.current_content();
            self.set_content(target)?;
            return Ok(());
        }
        match reap_within(tab.pid, 2000) {
            Some(0) => {
                if let Some(index) = self.tab_index(tab.pid) {
                    self.tabs.close(index);
                }
                marker(model::MARK_CLOSE);
                let target = self.current_content();
                self.set_content(target)?;
                self.announce_focus();
            }
            Some(code) => {
                self.after_death(tab.pid, code)?;
            }
            None => {
                marker(model::MARK_TAB_WEDGED);
            }
        }
        Ok(())
    }

    fn on_key(&mut self, key: i64) -> Result<(), i64> {
        match model::shell_key(self.tabs.focus(), key) {
            model::KeyAction::MoveSelection(delta) => {
                self.launcher.move_by(delta);
                self.show_home()
            }
            model::KeyAction::OpenSelected => self.open_selected(),
            model::KeyAction::CloseFocused => self.close_focused(),
            model::KeyAction::FocusHome => self.focus_home(),
            model::KeyAction::CycleTab(delta) => self.cycle(delta),
            model::KeyAction::Forward(byte) => {
                if let Some(tab) = self.tabs.focused() {
                    self.send(tab.pid, model::AppMsg::Key(byte));
                }
                Ok(())
            }
            model::KeyAction::Ignore => Ok(()),
        }
    }

    /// Reap any tab whose child died while the shell was not waiting on it —
    /// this is the crash path when the PIT preempted the shell.
    fn poll_tabs(&mut self) -> Result<(), i64> {
        let mut pids = [0u32; model::MAX_APP_TABS];
        let mut count = 0usize;
        for index in 0..model::MAX_APP_TABS {
            if let Some(tab) = self.tabs.tab(index) {
                pids[count] = tab.pid;
                count += 1;
            }
        }
        for &pid in pids.iter().take(count) {
            if self.tab_index(pid).is_none() {
                continue;
            }
            let code = sys::waitpid(pid, 0);
            if code != sys::EBUSY {
                self.after_death(pid, code)?;
            }
        }
        Ok(())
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

    // F1.5 increment 2 (D-49): the shell's idle wait is the parking UAL-6
    // event wait, not a `yield` spin. `gfx_wait_event` halts in the kernel
    // between 10 ms PIT polls (its own `idle_syscall` loop), and the explicit
    // `yield_now` after each wait hands the CPU to a runnable app so the two
    // tabs never ping-pong at full speed. The 100 Hz tick stays the ceiling.
    //
    // Input ownership (packet §4 rule 5): the event service owns the decoded
    // keyboard and mouse, so keys arrive here as 16-byte records and no key
    // can be consumed twice. `key_read` stays as the **serial** fallback —
    // COM1 bytes are not routed through the event service — so the lane's
    // serial input still reaches the shell.
    let mut record = [0u8; sys::EVENT_RECORD_LEN];
    let mut mouse_seen: u32 = 0;
    loop {
        if let Err(errno) = shell.poll_tabs() {
            die("tab reaping failed", errno);
        }
        let _ = shell.drain(None);

        let waited = sys::gfx_wait_event(&mut record, 10);
        if waited < 0 {
            die("event wait failed", waited);
        }
        if waited == sys::EVENT_RECORD_LEN as i64
            && let Some(event) = sys::EventRecord::from_bytes(&record)
        {
            match event.kind {
                1 => {
                    // A key uses the same `encode_key` vocabulary `key_read`
                    // returns, so `on_key` needs no translation.
                    if let Err(errno) = shell.on_key(i64::from(event.a)) {
                        die("key handling failed", errno);
                    }
                }
                2 => {
                    mouse_seen = mouse_seen.saturating_add(1);
                    if mouse_seen == 1 {
                        let mut line = model::mouse_ok(1);
                        emit(&mut line);
                    }
                    // D-53: a mouse record no longer re-presents the scene.
                    // The kernel applies the motion **and** flushes only the
                    // pointer's rectangles (`compositor::present_cursor`), so
                    // the old per-record `present_bar()` re-rendered and
                    // full-flushed ~8 MiB at the trackpad's ~200 Hz — the fan.
                    // The bar's own content is unchanged by a mouse record.
                }
                _ => {}
            }
        }

        // Serial-only in practice (the event pump drained the keyboard).
        let key = sys::key_read();
        if key != model::KEY_NONE
            && let Err(errno) = shell.on_key(key)
        {
            die("key handling failed", errno);
        }
        let _ = sys::yield_now();
    }
}
