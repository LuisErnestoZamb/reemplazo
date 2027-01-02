//! A running desktop in the hands of a lane: every action a person can take,
//! each followed by a look at the panel for exactly what it must cause.

pub(super) use super::screen::Button;
use super::screen::{self, OpenMenu, Shown, View};
use super::system::Settings;
use super::*;
use user_desktop::lang::Lang;

/// Longest wait for a program to open: the shell's own limit is 5 s, and the
/// clock of an emulated machine is not the host's.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// How long the machine runs between two looks at the panel.
const FRAME_EVERY: Duration = Duration::from_millis(150);

/// The same for what a program that computes lets be seen only for a time. Its
/// clock counts instructions, so on a fast host it gains on the host's clock.
const FRAME_SOON: Duration = Duration::from_millis(10);

/// Most rows of the menu.
const MENU_ROWS: usize = 16;

/// What the kernel said about the memory of a program that ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Returned {
    pub(super) pid: u32,
    pub(super) freed: u32,
    pub(super) kept: u32,
    pub(super) free: u32,
    /// Bytes of the kernel's heap that are taken.
    pub(super) heap: u32,
}

impl Returned {
    /// From `apps: pid 2 gave back 60 frames, 0 kept, 50000 free, heap 9000`.
    fn parse(line: &str) -> Option<Self> {
        let rest = line.trim_end().strip_prefix("apps: pid ")?;
        let (pid, rest) = rest.split_once(" gave back ")?;
        let (freed, rest) = rest.split_once(" frames, ")?;
        let (kept, rest) = rest.split_once(" kept, ")?;
        let (free, heap) = rest.split_once(" free, heap ")?;
        Some(Self {
            pid: pid.parse().ok()?,
            freed: freed.parse().ok()?,
            kept: kept.parse().ok()?,
            free: free.parse().ok()?,
            heap: heap.parse().ok()?,
        })
    }
}

/// Where a lane drives the machine and leaves its captures.
#[derive(Clone, Copy)]
pub(super) struct Bench<'a> {
    pub(super) port: u16,
    pub(super) iso_dir: &'a Path,
    /// `iso_dir`, as QEMU knows it.
    pub(super) monitor_dir: &'a str,
    pub(super) label: &'a str,
    /// The names in the menu, in its order.
    pub(super) programs: &'static [&'static str],
    /// How far each colour channel may be off.
    pub(super) tolerance: u32,
}

pub(super) struct Desk<'a> {
    pub(super) hmp: Hmp,
    pub(super) observer: &'a mut Observer,
    bench: Bench<'a>,
    size: (i32, i32),
    pointer: (i32, i32),
    /// What the panel has to show now.
    pub(super) shown: Shown,
}

/// What TESTAPP says after copying, cutting or pasting `notes`, which is all its
/// text but the line feed at the end.
pub(super) fn clipboard_line(done: &str, notes: &str) -> String {
    format!("testapp: {done}: {} bytes.", notes.len() + 1)
}

/// What TESTAPP said in `lines` about the clipboard, refusals too. Its other
/// processes and threads may speak in between.
fn clipboard_lines(lines: &[String]) -> Vec<String> {
    const STARTS: [&str; 5] = ["Copiado", "Cortado", "Pegado", "No ", "El portapapeles"];
    let about = |line: &&str| {
        let said = line.strip_prefix("testapp: ");
        said.is_some_and(|said| STARTS.iter().any(|start| said.starts_with(start)))
    };
    let lines = lines.iter().map(|line| line.trim_end());
    lines.filter(about).map(str::to_string).collect()
}

impl<'a> Desk<'a> {
    /// Wait for the desktop's window. Touches nothing on the machine.
    pub(super) fn start(bench: Bench<'a>, observer: &'a mut Observer) -> Result<Self, String> {
        observer.wait_window_marker(Instant::now() + BOOT_TIMEOUT)?;
        let hmp = Hmp::connect_to(bench.port, Instant::now() + KEY_STEP_TIMEOUT)
            .map_err(|e| format!("cannot connect HMP monitor: {e}"))?;
        let mut desk = Self {
            hmp,
            observer,
            bench,
            size: (0, 0),
            pointer: (0, 0),
            shown: Shown::default(),
        };
        let view = desk.view()?;
        require_window_framebuffer(&view.frame)
            .map_err(|e| format!("the desktop's framebuffer: {e}"))?;
        desk.size = view.size();
        Ok(desk)
    }

    /// The empty home screen: no program is open, and none ever was.
    pub(super) fn home(&mut self) -> Result<(), String> {
        // Off the text: the kernel puts the pointer in the middle.
        self.park()?;
        self.look("home")?;
        self.nothing_started()
    }

    pub(super) fn nothing_started(&mut self) -> Result<(), String> {
        self.observer.drain();
        let started = |line: &&String| {
            ["desktop: ", "apps: pid", "apps: loaded"]
                .iter()
                .any(|start| line.starts_with(start))
        };
        match self.observer.lines.iter().find(started) {
            Some(line) => Err(format!("a program ran before anybody opened it: {line}")),
            None => Ok(()),
        }
    }

    pub(super) fn pointer(&self) -> (i32, i32) {
        self.pointer
    }

    /// The panel now.
    pub(super) fn panel(&mut self) -> Result<wmtest::Ppm, String> {
        self.view().map(|view| view.frame)
    }

    fn view(&mut self) -> Result<View, String> {
        let name = format!("{}.ppm", self.bench.label);
        let frame = capture_stopped(
            &mut self.hmp,
            &self.bench.iso_dir.join(&name),
            &format!("{}/{name}", self.bench.monitor_dir),
        )?;
        Ok(View {
            frame,
            tolerance: self.bench.tolerance,
            steps: screen::steps(&self.observer.lines),
        })
    }

    /// Wait until the panel passes `check`, and keep that frame as
    /// `<lane>-<step>.ppm`.
    fn wait<T>(
        &mut self,
        step: &str,
        check: impl Fn(&View) -> Result<T, String>,
    ) -> Result<T, String> {
        self.wait_every(FRAME_EVERY, step, check)
    }

    /// [`Desk::wait`], with the machine running for `pause` between two frames.
    fn wait_every<T>(
        &mut self,
        pause: Duration,
        step: &str,
        check: impl Fn(&View) -> Result<T, String>,
    ) -> Result<T, String> {
        let deadline = Instant::now() + KEY_STEP_TIMEOUT;
        loop {
            self.observer.drain();
            if self.observer.fatal {
                return Err(format!("{step}: fatal marker in the serial log"));
            }
            let error = match self.view().and_then(|view| check(&view)) {
                Ok(found) => {
                    let label = self.bench.label;
                    let from = self.bench.iso_dir.join(format!("{label}.ppm"));
                    let to = self.bench.iso_dir.join(format!("{label}-{step}.ppm"));
                    std::fs::copy(&from, &to)
                        .map_err(|e| format!("cannot save {}: {e}", to.display()))?;
                    println!("{label}: {step}: the panel is right");
                    return Ok(found);
                }
                Err(e) => e,
            };
            if Instant::now() >= deadline {
                return Err(format!("{step}: timed out; last: {error}"));
            }
            std::thread::sleep(pause);
        }
    }

    /// Wait until the desktop's own part of the panel is as expected.
    pub(super) fn look(&mut self, step: &str) -> Result<(), String> {
        let shown = self.shown.clone();
        self.wait(step, |view| shown.check(view))
    }

    /// TESTAPP is in the active tab with this first line and status.
    pub(super) fn testapp(
        &mut self,
        step: &str,
        notes: &str,
        status: Option<&str>,
    ) -> Result<(), String> {
        let shown = self.shown.clone();
        self.wait(step, |view| {
            shown.check(view)?;
            screen::testapp(view, notes, status)
        })
    }

    /// Press `key`, and TESTAPP says exactly `line`.
    pub(super) fn says(&mut self, key: &str, line: &str) -> Result<(), String> {
        let mark = self.mark();
        self.key(key)?;
        let first = line.split_inclusive(' ').take(2).collect::<String>();
        match self.line(mark, &first)? {
            said if said.trim_end() == line => Ok(()),
            said => Err(format!("{key}: {said:?}, not {line:?}")),
        }
    }

    /// TESTAPP, in the active tab, writes its file with this key, and shows it.
    pub(super) fn save(&mut self, step: &str, save: Save) -> Result<(), String> {
        let mark = self.mark();
        self.key(save.key)?;
        self.line(mark, save.done)?;
        self.testapp(step, save.notes, Some(save.done))
    }

    /// The keys reach TESTAPP, which is in the active tab and shows `notes`, and
    /// it copies, cuts and pastes that text. It shows the same afterwards.
    pub(super) fn clipboard(&mut self, step: &str, notes: &str) -> Result<(), String> {
        self.clipboard_while(step, notes, 1, |_| Ok(()))
    }

    /// The same `rounds` times, with `meanwhile` during each key. TESTAPP says
    /// something else about each of the three, so a key that is lost, comes twice
    /// or changes its place is an error.
    pub(super) fn clipboard_while(
        &mut self,
        step: &str,
        notes: &str,
        rounds: usize,
        mut meanwhile: impl FnMut(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        /// For one key, as [`Hmp::key`] waits.
        const KEY: Duration = Duration::from_millis(300);
        const KEYS: [(&str, &str); 3] = [
            ("ctrl-c", "Copiado"),
            ("ctrl-x", "Cortado"),
            ("ctrl-v", "Pegado"),
        ];
        let mark = self.mark();
        for (key, _) in std::iter::repeat_n(KEYS, rounds).flatten() {
            let pressed = Instant::now();
            self.hmp
                .command(&format!("sendkey {key}"))
                .map_err(|e| format!("sendkey {key}: {e}"))?;
            meanwhile(self)?;
            std::thread::sleep(KEY.saturating_sub(pressed.elapsed()));
        }
        let lines = KEYS.map(|(_, done)| clipboard_line(done, notes));
        let want = vec![lines.clone(); rounds].concat();
        let deadline = Instant::now() + KEY_STEP_TIMEOUT;
        while clipboard_lines(&self.observer.lines[mark..]).len() < want.len()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(50));
            self.observer.drain();
        }
        // One too many would come now.
        std::thread::sleep(Duration::from_millis(500));
        self.observer.drain();
        let said = clipboard_lines(&self.observer.lines[mark..]);
        if said != want {
            return Err(format!("{step}: TESTAPP said {said:?}, not {want:?}"));
        }
        self.testapp(step, notes, Some(&lines[2]))
    }

    /// The question about the documents is on the screen, and nothing of TESTAPP.
    pub(super) fn question(&mut self, step: &str, selected: Button) -> Result<(), String> {
        let shown = self.shown.clone();
        self.wait(step, |view| {
            shown.check(view)?;
            screen::question(view, selected)
        })
    }

    pub(super) fn press_button(&mut self, button: Button) -> Result<(), String> {
        let at = self.view()?.button(button);
        self.click_at(at)
    }

    /// TESTAPP, in the active tab, asks for the documents.
    pub(super) fn ask_for_documents(&mut self, step: &str) -> Result<(), String> {
        let mark = self.mark();
        self.key("shift-8")?;
        self.line(mark, "desktop: TESTAPP asks for Documents")?;
        self.question(step, Button::No)
    }

    /// And the person says yes, with the keys.
    pub(super) fn allow_documents(&mut self) -> Result<(), String> {
        self.ask_for_documents("asks-for-documents")?;
        self.key("left")?;
        self.question("yes-is-marked", Button::Once)?;
        self.says("ret", "testapp: folder /DOC errno=0")
    }

    /// DRIVERS is in the active tab and says `state` about the device at `location`
    /// (as the serial port writes it), and its status bar starts with `bar`, or
    /// asks nothing.
    pub(super) fn driver_state(
        &mut self,
        step: &str,
        location: &str,
        state: &str,
        bar: Option<&str>,
    ) -> Result<(), String> {
        let devices = devices(&self.observer.lines)?;
        let row = devices
            .iter()
            .position(|(at, _)| at.eq_ignore_ascii_case(location))
            .ok_or(format!("no device at {location}"))?;
        let shown = self.shown.clone();
        self.wait(step, |view| {
            shown.check(view)?;
            screen::driver_state(view, row, state, bar, devices.len())
        })
    }

    /// DRIVERS is in the active tab with every device the kernel found.
    pub(super) fn drivers(&mut self, step: &str) -> Result<(), String> {
        let devices = devices(&self.observer.lines)?;
        let shown = self.shown.clone();
        let without = self.wait(step, |view| {
            shown.check(view)?;
            screen::drivers(view, &devices)
        })?;
        println!(
            "{}: {step}: {} devices, {without} without driver",
            self.bench.label,
            devices.len()
        );
        Ok(())
    }

    fn point(&mut self, at: (i32, i32)) -> Result<(), String> {
        point_at(&mut self.hmp, at)?;
        self.pointer = at;
        self.hover();
        Ok(())
    }

    /// What of the strip is under the pointer now.
    fn hover(&mut self) {
        let (x, y) = self.pointer;
        self.shown.hover = self.shown.layout(self.size.0).hit(x, y);
    }

    pub(super) fn width(&self) -> i32 {
        self.size.0
    }

    pub(super) fn click_at(&mut self, at: (i32, i32)) -> Result<(), String> {
        self.point(at)?;
        click(&mut self.hmp)
    }

    /// Press the button on something that turns the computer off. QEMU may be
    /// gone before it answers, so the serial port says whether it worked.
    pub(super) fn press_last(&mut self, at: (i32, i32)) -> Result<(), String> {
        self.point(at)?;
        let _ = self.button(1);
        Ok(())
    }

    fn settings_tab(&self) -> Option<usize> {
        let title = screen::texts(self.shown.lang).settings;
        self.shown.tabs.iter().position(|tab| *tab == title)
    }

    /// The person chose `lang` in the settings, which are in the active tab. All
    /// texts have to be in it.
    pub(super) fn speaks(&mut self, step: &str, lang: Lang) -> Result<(), String> {
        let tab = self.settings_tab().ok_or("the settings are not open")?;
        self.shown.lang = lang;
        self.shown.tabs[tab] = screen::texts(lang).settings;
        let shown = self.shown.clone();
        self.wait(step, |view| {
            shown.check(view)?;
            screen::languages(view, lang)
        })
    }

    /// The settings were chosen in the menu: they have a new tab, or the one
    /// they had is the active one.
    pub(super) fn settings_opened(&mut self) {
        match self.settings_tab() {
            Some(index) => self.shown.active = Some(index),
            None => self.opened(screen::texts(self.shown.lang).settings),
        }
        self.hover();
    }

    /// Their tab was closed.
    pub(super) fn settings_closed(&mut self) -> Result<(), String> {
        let index = self.settings_tab();
        self.removed(index.ok_or("the settings are not open")?);
        Ok(())
    }

    /// The settings are in the active tab, and show at least `count` lines of
    /// the kernel's log.
    pub(super) fn kernel_log(&mut self, step: &str, count: usize) -> Result<(), String> {
        self.observer.drain();
        let lines = self.observer.lines.clone();
        let shown = self.shown.clone();
        let log = Settings::new(self.width()).log();
        self.wait(step, |view| {
            shown.check(view)?;
            screen::kernel_log(view, log, &lines, count)
        })
    }

    /// Leave the pointer where no text and no control is.
    pub(super) fn park(&mut self) -> Result<(), String> {
        self.point((self.size.0 - 60, self.size.1 - 60))
    }

    fn button(&mut self, buttons: u8) -> Result<(), String> {
        self.hmp
            .command(&format!("mouse_button {buttons}"))
            .map(drop)
            .map_err(|e| format!("mouse_button {buttons}: {e}"))
    }

    pub(super) fn key(&mut self, key: &str) -> Result<(), String> {
        self.hmp.key(key).map_err(|e| format!("sendkey {key}: {e}"))
    }

    pub(super) fn mark(&mut self) -> usize {
        self.observer.drain();
        self.observer.lines.len()
    }

    /// Wait for a serial line after `mark` that starts with `wanted`.
    pub(super) fn line(&mut self, mark: usize, wanted: &str) -> Result<String, String> {
        self.wait_line(mark, wanted, OPEN_TIMEOUT)
    }

    pub(super) fn wait_line(
        &mut self,
        mark: usize,
        wanted: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        self.observer
            .wait_after(mark, wanted, Instant::now() + timeout)
    }

    fn name(&self, row: usize) -> (&'static str, String) {
        let title = self.bench.programs[row];
        (title, title.to_uppercase())
    }

    fn opened(&mut self, title: &'static str) {
        self.shown.menu = None;
        self.shown.notice = None;
        self.shown.tabs.push(title);
        self.shown.active = Some(self.shown.tabs.len() - 1);
        self.hover();
    }

    fn removed(&mut self, index: usize) {
        self.shown.tabs.remove(index);
        let last = self.shown.tabs.len().checked_sub(1);
        self.shown.active = match self.shown.active {
            Some(active) if index < active => Some(active - 1),
            active => active.min(last),
        };
        self.shown.notice = None;
        self.hover();
    }

    /// Click the plus; the menu lists every program.
    pub(super) fn open_menu(&mut self, step: &str) -> Result<(), String> {
        self.point_plus()?;
        self.click_plus()?;
        self.look(step)
    }

    /// The menu when it opens: the active program's row is marked, on its page.
    fn menu(&self) -> OpenMenu {
        let active = self.shown.active.map(|index| self.shown.tabs[index]);
        let mut programs = self.bench.programs.iter();
        let at = programs.position(|name| Some(*name) == active).unwrap_or(0);
        let mut rows = self.bench.programs.to_vec();
        let mut selected = at;
        if rows.len() > MENU_ROWS {
            let page = MENU_ROWS - 1;
            rows = rows.chunks(page).nth(at / page).unwrap_or(&[]).to_vec();
            rows.push(screen::MORE);
            selected = at % page;
        }
        OpenMenu { rows, selected }
    }

    /// Click the menu's last row, which shows the next page.
    pub(super) fn next_page(&mut self) -> Result<(), String> {
        let menu = self.shown.menu.as_ref().ok_or("the menu is closed")?;
        let last = menu.rows.len() - 1;
        if menu.rows[last] != screen::MORE {
            return Err("the menu has one page".into());
        }
        let first = menu.rows[0];
        let pages: Vec<_> = self.bench.programs.chunks(MENU_ROWS - 1).collect();
        let page = pages.iter().position(|page| page[0] == first);
        let next = (page.ok_or("an unknown page")? + 1) % pages.len();
        let mut rows = pages[next].to_vec();
        rows.push(screen::MORE);
        self.travel_to_row(last)?;
        self.quick_click()?;
        // The pointer marks the row it is on, if the new page has one there.
        let selected = if last < rows.len() { last } else { 0 };
        self.shown.menu = Some(OpenMenu { rows, selected });
        Ok(())
    }

    fn travel_to_row(&mut self, row: usize) -> Result<(), String> {
        let place = self.shown.menu_place(self.size.0);
        let origin = place.ok_or("the menu is closed")?.rows()[row].origin;
        // Left of the texts, which the pointer must not cover.
        self.travel_to((origin.x.0 + 10, origin.y.0 + 16))
    }

    /// A click that takes no longer than a person's.
    fn quick_click(&mut self) -> Result<(), String> {
        self.button(1)?;
        std::thread::sleep(Duration::from_millis(60));
        self.button(0)?;
        std::thread::sleep(Duration::from_millis(60));
        Ok(())
    }

    /// Point at a row, and click it. The answer is how long the program took,
    /// from the button to its window on the panel.
    pub(super) fn open_row(&mut self, row: usize) -> Result<Duration, String> {
        let (title, name) = self.name(row);
        let place = self
            .shown
            .menu_place(self.size.0)
            .ok_or("the menu is closed")?;
        let origin = place.rows()[row].origin;
        self.point((origin.x.0 + 130, origin.y.0 + 16))?;
        if let Some(menu) = &mut self.shown.menu {
            menu.selected = row;
        }
        self.look(&format!("menu-{}", name.to_lowercase()))?;
        let mark = self.mark();
        let start = Instant::now();
        self.button(1)?;
        self.line(mark, &format!("desktop: opened {name}"))?;
        let took = start.elapsed();
        self.button(0)?;
        self.opened(title);
        println!(
            "{}: {name} opened in {} ms",
            self.bench.label,
            took.as_millis()
        );
        self.park()?;
        Ok(took)
    }

    /// Open a program with its digit, on the home screen.
    pub(super) fn open_digit(&mut self, row: usize) -> Result<(), String> {
        let (title, name) = self.name(row);
        let mark = self.mark();
        self.observer.type_byte(b'1' + row as u8)?;
        self.line(mark, &format!("desktop: opened {name}"))?;
        self.opened(title);
        Ok(())
    }

    pub(super) fn click_tab(&mut self, index: usize) -> Result<(), String> {
        let at = self.shown.target(self.size.0, Hit::Tab(index));
        self.point(at)?;
        click(&mut self.hmp)?;
        self.shown.active = Some(index);
        self.shown.notice = None;
        Ok(())
    }

    /// Ctrl+L or Ctrl+R put the active tab at the place `to`.
    pub(super) fn move_tab(&mut self, key: &str, to: usize) -> Result<(), String> {
        let from = self.shown.active.ok_or("no tab is active")?;
        self.key(key)?;
        self.shown.move_tab(from, to);
        self.hover();
        Ok(())
    }

    /// Press on the tab `from`, move the pointer to `at` and let go there.
    fn drag_tab_to(&mut self, from: usize, at: (i32, i32)) -> Result<(), String> {
        const PAUSE: Duration = Duration::from_millis(60);
        self.point(self.shown.target(self.size.0, Hit::Tab(from)))?;
        self.button(1)?;
        self.shown.active = Some(from);
        self.shown.notice = None;
        std::thread::sleep(PAUSE);
        self.travel_to(at)?;
        std::thread::sleep(PAUSE);
        self.button(0)
    }

    /// Drag the tab `from` to the place of the tab `to`, which shows in the
    /// strip only once the button is up.
    pub(super) fn drag_tab(&mut self, step: &str, from: usize, to: usize) -> Result<(), String> {
        let at = self.shown.target(self.size.0, Hit::Tab(to));
        self.drag_tab_to(from, at)?;
        self.shown.move_tab(from, to);
        self.hover();
        self.look_at_strip(step)
    }

    /// Drag the tab `from` off the strip and let go there: nothing moves.
    pub(super) fn drag_tab_away(&mut self, step: &str, from: usize) -> Result<(), String> {
        self.drag_tab_to(from, (self.size.0 - 60, self.size.1 - 60))?;
        self.look_at_strip(step)
    }

    /// Wait for the desktop's own part, titles included, once the click that
    /// went before has had its time.
    fn look_at_strip(&mut self, step: &str) -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(300));
        self.look(step)
    }

    /// The Tab key left the active tab for the next one.
    pub(super) fn next_tab(&mut self) {
        self.shown.next_tab(self.size.0, self.pointer);
    }

    /// Click a tab's x. The answer is the memory that came back.
    pub(super) fn close_tab(&mut self, index: usize) -> Result<Returned, String> {
        let at = self.shown.target(self.size.0, Hit::Close(index));
        if self.pointer != at {
            self.point(at)?;
        }
        let name = self.shown.tabs[index].to_uppercase();
        self.look(&format!("close-{}", name.to_lowercase()))?;
        let mark = self.mark();
        click(&mut self.hmp)?;
        self.line(mark, &format!("desktop: closed {name}"))?;
        self.removed(index);
        self.returned(mark)
    }

    /// Go to the tab `index` as a person does: with the arrows until it is in
    /// sight, and then with its own click.
    pub(super) fn go_to_tab(&mut self, index: usize) -> Result<(), String> {
        loop {
            let layout = self.shown.layout(self.size.0);
            if layout.tab(index).is_some() {
                break;
            }
            let mut arrows = layout.arrows();
            let nearer = |to: usize| {
                let active = self.shown.active.unwrap_or(0);
                to.abs_diff(index) < active.abs_diff(index)
            };
            let (to, _) = arrows.find(|(to, _)| nearer(*to)).ok_or("no arrow")?;
            self.click_strip(Hit::Page(to), to)?;
        }
        self.click_strip(Hit::Tab(index), index)
    }

    fn click_strip(&mut self, target: Hit, index: usize) -> Result<(), String> {
        self.travel_to(self.shown.target(self.size.0, target))?;
        self.quick_click()?;
        self.shown.active = Some(index);
        self.shown.notice = None;
        self.hover();
        Ok(())
    }

    /// Open the program `index` of a menu with pages. False when the system
    /// refused it with `notice`, for `errno`.
    pub(super) fn open_of_many(
        &mut self,
        index: usize,
        errno: i64,
        notice: &'static str,
    ) -> Result<bool, String> {
        let title = self.bench.programs[index];
        let name = title.to_uppercase();
        self.back_to_plus()?;
        self.quick_click()?;
        self.shown.notice = None;
        self.shown.menu = Some(self.menu());
        let row = loop {
            let menu = self.shown.menu.as_ref().ok_or("the menu is closed")?;
            match menu.rows.iter().position(|row| *row == title) {
                Some(row) => break row,
                None => self.next_page()?,
            }
        };
        self.travel_to_row(row)?;
        let (mark, before) = (self.mark(), self.shown.active);
        self.quick_click()?;
        self.opened(title);
        let deadline = Instant::now() + OPEN_TIMEOUT;
        loop {
            if self.has_line(mark, &format!("desktop: opened {name}")) {
                return Ok(true);
            }
            if self.has_line(mark, &format!("desktop: cannot open {name} errno={errno}")) {
                self.shown.tabs.pop();
                self.shown.active = before;
                self.shown.notice = Some(notice);
                self.hover();
                return Ok(false);
            }
            if self.observer.fatal || Instant::now() >= deadline {
                return Err(format!("{name} neither opened nor was refused"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// On the home screen, `rounds` times: open the program `row` and close it,
    /// as fast as the clicks are seen.
    pub(super) fn open_and_close(&mut self, row: usize, rounds: usize) -> Result<(), String> {
        let (_, name) = self.name(row);
        for _ in 0..rounds {
            let mark = self.mark();
            self.open_digit(row)?;
            let close = self.shown.target(self.size.0, Hit::Close(0));
            if self.pointer != close {
                self.travel_to(close)?;
            }
            self.quick_click()?;
            self.line(mark, &format!("desktop: closed {name}"))?;
            self.removed(0);
        }
        Ok(())
    }

    /// Go to the plus from wherever the pointer is.
    pub(super) fn back_to_plus(&mut self) -> Result<(), String> {
        self.travel_to(self.shown.target(self.size.0, Hit::Plus))
    }

    fn travel_to(&mut self, (x, y): (i32, i32)) -> Result<(), String> {
        self.travel((x - self.pointer.0, y - self.pointer.1))
    }

    /// Close a tab whose program may still be opening, without looking first.
    pub(super) fn cancel_tab_nearby(&mut self, index: usize) -> Result<(), String> {
        let name = self.shown.tabs[index].to_uppercase();
        let mark = self.mark();
        self.leave_tab_nearby(index)?;
        self.line(mark, &format!("desktop: closed {name}"))?;
        Ok(())
    }

    /// Click a tab's x and do not wait for its program to be gone.
    pub(super) fn leave_tab_nearby(&mut self, index: usize) -> Result<(), String> {
        self.travel_to(self.shown.target(self.size.0, Hit::Close(index)))?;
        click(&mut self.hmp)?;
        self.removed(index);
        Ok(())
    }

    /// [`Desk::close_tab`], quick enough for a program that waits.
    pub(super) fn close_tab_nearby(&mut self, index: usize) -> Result<Returned, String> {
        let mark = self.mark();
        self.cancel_tab_nearby(index)?;
        self.returned(mark)
    }

    /// The active tab's program ended with an error.
    pub(super) fn crashed(&mut self, notice: &'static str) {
        if let Some(index) = self.shown.active {
            self.removed(index);
        }
        self.shown.notice = Some(notice);
    }

    /// `count` programs ended after `mark`, and each one, from the second on,
    /// left the same memory free. The first may leave tables that the next use.
    pub(super) fn all_returned(&mut self, mark: usize, count: usize) -> Result<(), String> {
        self.observer.drain();
        let all: Vec<_> = self.observer.lines[mark..]
            .iter()
            .filter_map(|line| Returned::parse(line))
            .collect();
        let same = |one: &Returned| one.kept == 0 && one.free == all[1].free;
        if all.len() != count || !all[1..].iter().all(same) {
            return Err(format!("{count} programs ended, and gave back {all:?}"));
        }
        Ok(())
    }

    /// The last program that ended left as much memory as `before`, and as
    /// much of the kernel's heap.
    pub(super) fn free_again(&mut self, before: Returned) -> Result<(), String> {
        self.observer.drain();
        let mut lines = self.observer.lines.iter().rev();
        let last = lines.find_map(|line| Returned::parse(line));
        let same = |last: &Returned| (last.free, last.heap) == (before.free, before.heap);
        if !last.as_ref().is_some_and(same) {
            return Err(format!("{last:?} is not like {before:?}"));
        }
        Ok(())
    }

    /// The one program whose memory came back after `mark`.
    pub(super) fn returned(&mut self, mark: usize) -> Result<Returned, String> {
        self.observer.drain();
        let mut all = self.observer.lines[mark..]
            .iter()
            .filter_map(|line| Returned::parse(line));
        match (all.next(), all.next()) {
            (Some(one), None) if one.kept == 0 => Ok(one),
            (Some(one), None) => Err(format!("frames were not given back: {one:?}")),
            (first, second) => Err(format!(
                "one program ended, and the kernel reports {first:?} {second:?}"
            )),
        }
    }

    /// The program of a tab that did not answer was ended.
    pub(super) fn silent(&mut self, index: usize, notice: &'static str) {
        self.removed(index);
        self.shown.notice = Some(notice);
    }

    /// Choose a program for which the kernel has no place.
    pub(super) fn has_line(&mut self, mark: usize, wanted: &str) -> bool {
        self.observer.drain();
        let mut lines = self.observer.lines[mark..].iter();
        lines.any(|line| line.starts_with(wanted))
    }

    pub(super) fn point_plus(&mut self) -> Result<(), String> {
        self.point(self.shown.target(self.size.0, Hit::Plus))
    }

    /// Click the plus, where the pointer is already.
    pub(super) fn click_plus(&mut self) -> Result<(), String> {
        click(&mut self.hmp)?;
        self.shown.notice = None;
        self.shown.menu = Some(self.menu());
        Ok(())
    }

    /// Click a row of the open menu, going there straight from the plus. The
    /// new tab is expected at once.
    pub(super) fn click_row_nearby(&mut self, row: usize) -> Result<(), String> {
        self.travel_to_row(row)?;
        click(&mut self.hmp)?;
        self.opened(self.bench.programs[row]);
        Ok(())
    }

    /// Press on a row of the open menu, and see the new tab beside the others
    /// before the shell ends a program that does not answer. The machine stands
    /// still in every frame, so from the press on it runs only between them.
    pub(super) fn press_row_nearby(&mut self, step: &str, row: usize) -> Result<(), String> {
        self.travel_to_row(row)?;
        self.button(1)?;
        self.opened(self.bench.programs[row]);
        let shown = self.shown.clone();
        self.wait_every(FRAME_SOON, step, |view| shown.check_shapes(view))?;
        self.button(0)
    }

    /// Move the pointer by this much, without going to the corner first.
    pub(super) fn travel(&mut self, (mut dx, mut dy): (i32, i32)) -> Result<(), String> {
        self.pointer = (self.pointer.0 + dx, self.pointer.1 + dy);
        while (dx, dy) != (0, 0) {
            let step = (dx.clamp(-80, 80), dy.clamp(-80, 80));
            self.nudge(step.0, step.1)?;
            (dx, dy) = (dx - step.0, dy - step.1);
            std::thread::sleep(Duration::from_millis(30));
        }
        self.hover();
        Ok(())
    }

    /// Like [`Desk::look`], without the texts: the toolbar's one changes while
    /// a program opens.
    pub(super) fn shapes(&mut self, step: &str) -> Result<(), String> {
        let shown = self.shown.clone();
        self.wait(step, |view| shown.check_shapes(view))
    }

    /// What [`Desk::shapes`] would see change since `before`, read from the
    /// panel's memory. Every capture stops the machine, and stopping it lets a
    /// slow disk finish what it was doing.
    pub(super) fn change(&mut self, step: &str, before: &Shown) -> Result<(), String> {
        let (base, pitch) = self.panel_memory()?;
        let old = before.probes(self.size.0);
        let mut probes = self.shown.probes(self.size.0);
        probes.retain(|probe| !old.contains(probe));
        if probes.is_empty() {
            return Err(format!("{step}: nothing changes, so nothing is proved"));
        }
        let deadline = Instant::now() + KEY_STEP_TIMEOUT;
        for (x, y, wanted) in probes {
            let at = base + y as u64 * pitch + x as u64 * 4;
            loop {
                let got = self.word(at)? & 0xFF_FFFF;
                if got == wanted {
                    break;
                }
                self.observer.drain();
                if self.observer.fatal || Instant::now() >= deadline {
                    return Err(format!(
                        "{step}: pixel ({x},{y}) is {got:#x}, not {wanted:#x}"
                    ));
                }
            }
        }
        println!("{}: {step}: the panel is right", self.bench.label);
        Ok(())
    }

    /// Where the panel's memory is, and how many bytes a line has.
    fn panel_memory(&mut self) -> Result<(u64, u64), String> {
        let pci = self.hmp.command("info pci").map_err(|e| e.to_string())?;
        let base = vga_memory(&pci).ok_or("QEMU reports no VGA memory")?;
        let pitch = pitch(&self.observer.lines).ok_or("the kernel reported no 32-bit panel")?;
        Ok((base, pitch))
    }

    fn word(&mut self, at: u64) -> Result<u32, String> {
        let reply = self
            .hmp
            .command(&format!("xp /1xw {at:#x}"))
            .map_err(|e| format!("xp: {e}"))?;
        memory_word(&reply).ok_or(format!("xp answered {reply:?}"))
    }

    /// Move the pointer without waiting for the machine.
    pub(super) fn nudge(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        self.hmp
            .command(&format!("mouse_move {dx} {dy}"))
            .map(drop)
            .map_err(|e| format!("mouse_move: {e}"))
    }

    /// Open and close the menu `times` times over the program in the active
    /// tab, and see each of them in the panel's memory.
    pub(super) fn exercise_menu(&mut self, times: usize) -> Result<(), String> {
        self.point_plus()?;
        self.look("before-menus")?;
        let mut open = self.shown.clone();
        open.menu = Some(self.menu());
        let row = open.menu_place(self.size.0).ok_or("no menu")?.rows()[0];
        // The first row's last lines, over the program's window.
        let (x, y) = (row.origin.x.0 + 120, row.bottom().0 - 3);
        if y < screen::CHROME_HEIGHT || open.menu.is_some_and(|menu| menu.selected == 0) {
            return Err("the probe does not tell the menu from the program".into());
        }
        let (base, pitch) = self.panel_memory()?;
        let at = base + y as u64 * pitch + x as u64 * 4;
        // Reading the memory stops QEMU for a moment, which the machine counts
        // as its own if it was repainting: a look now and then, not all the time.
        const LOOK_EVERY: Duration = Duration::from_millis(60);
        for turn in 1..=times {
            for wanted in [screen::MENU_BG, screen::CONTENT_BG] {
                self.button(1)?;
                let deadline = Instant::now() + KEY_STEP_TIMEOUT;
                loop {
                    std::thread::sleep(LOOK_EVERY);
                    let word = self.word(at)?;
                    if word & 0xFF_FFFF == wanted {
                        break;
                    }
                    self.observer.drain();
                    if self.observer.fatal || Instant::now() >= deadline {
                        return Err(format!(
                            "menu {turn} of {times}: pixel ({x},{y}) is {word:#x}, not {wanted:#x}"
                        ));
                    }
                }
                self.button(0)?;
                // The release has to be seen before the next press.
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        println!(
            "{}: the menu opened and closed {times} times",
            self.bench.label
        );
        self.look("after-menus")
    }
}

/// The devices of the kernel's scan, as DRIVERS writes them.
fn devices(lines: &[String]) -> Result<Vec<(String, String)>, String> {
    let found: Vec<_> = lines
        .iter()
        .filter_map(|line| line.trim_end().strip_prefix("pci: "))
        .filter_map(|line| line.split_once(" class "))
        .filter_map(|(device, _)| device.split_once(' '))
        .map(|(at, ids)| (at.to_uppercase(), ids.to_uppercase()))
        .collect();
    let count = format!("pci: {} devices found", found.len());
    if found.is_empty() || !lines.iter().any(|line| line.trim_end() == count) {
        return Err(format!(
            "the serial log does not name every device: {found:?}"
        ));
    }
    Ok(found)
}

/// Where the VGA card's memory is, from QEMU's `info pci`.
fn vga_memory(info: &str) -> Option<u64> {
    const BAR: &str = "prefetchable memory at 0x";
    let card = &info[info.find("VGA controller")?..];
    let digits = &card[card.find(BAR)? + BAR.len()..];
    let digits = digits.split(|c: char| !c.is_ascii_hexdigit()).next()?;
    u64::from_str_radix(digits, 16).ok()
}

fn pitch(lines: &[String]) -> Option<u64> {
    let line = lines
        .iter()
        .find(|line| line.starts_with("fb:") && line.contains("x32 "))?;
    line.split_once("pitch=")?.1.split(' ').next()?.parse().ok()
}

/// The word in the answer to `xp /1xw`: `00000000fd000000: 0x00111111`.
fn memory_word(reply: &str) -> Option<u32> {
    let at = reply.rfind(": 0x")? + 4;
    u32::from_str_radix(reply.get(at..at + 8)?, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_doubled_or_swapped_key_shows_in_what_testapp_said() {
        let copied = clipboard_line("Copiado", NOTES_LINE);
        let cut = clipboard_line("Cortado", NOTES_LINE);
        assert_eq!(copied, "testapp: Copiado: 22 bytes.");
        let said = [
            "desktop: opened TESTAPP",
            &format!("{copied}\r"),
            "testapp: computes 2",
            &cut,
            "testapp: No hay nada seleccionado.",
        ]
        .map(str::to_string);
        let wanted = [copied, cut, "testapp: No hay nada seleccionado.".into()];
        assert_eq!(clipboard_lines(&said), wanted);
    }

    #[test]
    fn the_kernels_line_about_returned_memory_is_read_whole() {
        let line = "apps: pid 258 gave back 61 frames, 0 kept, 51234 free, heap 98304";
        let returned = Returned {
            pid: 258,
            freed: 61,
            kept: 0,
            free: 51234,
            heap: 98304,
        };
        assert_eq!(Returned::parse(line), Some(returned));
        assert_eq!(
            Returned::parse("apps: 2 programs on the disk, 0 ignored"),
            None
        );
        // The kernel still says it with these words.
        let spawn = include_str!("../../../kernel/src/userland/spawn.rs");
        assert!(
            spawn.contains("\"apps: pid {pid} gave back {} frames, {} kept, {} free, heap {}\"")
        );
    }

    #[test]
    fn the_devices_are_all_or_an_error() {
        let log = |count| {
            [
                "pci: 00:01.1 8086:7010 class 0101".to_string(),
                "pci: 00:1f.2 8086:27c4 class 0101".into(),
                format!("pci: {count} devices found"),
            ]
        };
        let found = devices(&log(2)).unwrap();
        assert_eq!(found[1], ("00:1F.2".into(), "8086:27C4".into()));
        assert!(devices(&log(3)).is_err());
        assert!(devices(&[]).is_err());
    }

    #[test]
    fn qemus_answers_are_read() {
        let pci = "    IDE controller: PCI device 8086:7010\r\n      BAR4: I/O at 0xc040 [0xc04f].\r\n    VGA controller: PCI device 1234:1111\r\n      BAR0: 32 bit prefetchable memory at 0xfd000000 [0xfdffffff].\r\n";
        assert_eq!(vga_memory(pci), Some(0xfd00_0000));
        assert_eq!(vga_memory("no card"), None);
        let reply = "xp /1xw 0xfd000000\r\n00000000fd000000: 0x00111111\r\n(qemu) ";
        assert_eq!(memory_word(reply), Some(0x11_1111));
        assert_eq!(memory_word("(qemu) "), None);
        let log = ["fb: 1024x768x32 pitch=4096 scale=1".to_string()];
        assert_eq!(pitch(&log), Some(4096));
    }
}
