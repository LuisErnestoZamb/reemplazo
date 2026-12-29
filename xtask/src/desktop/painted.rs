//! What the desktop really paints, held on the host to what its lane expects:
//! the shipped shell and painters on one side, and on the other the texts that
//! `screen` writes out for each language (issue #84). No machine is started.

use super::screen::{self, OpenMenu, Shown, View};
use super::*;
use user_desktop::lang::Lang;
use user_desktop::settings::{Hit as InSettings, Section};
use user_desktop::shell::{Shell, System, Target};
use user_desktop::view;
use user_gpui::{Canvas, Pixels, Size, px};

/// `ENOENT` and `EBUSY`, as the kernel answers.
const ENOENT: i64 = -2;
const EBUSY: i64 = -16;

/// A kernel with one program, which shows its window at once.
#[derive(Default)]
struct Machine {
    inbox: Vec<u8>,
    steps: String,
    language: Option<Vec<u8>>,
}

fn put(out: &mut [u8], bytes: &[u8]) -> i64 {
    out[..bytes.len()].copy_from_slice(bytes);
    bytes.len() as i64
}

impl System for Machine {
    fn app_list(&mut self, out: &mut [u8]) -> i64 {
        put(out, b"TESTAPP\n")
    }
    fn spawn_path(&mut self, _: &[u8], _: &[u8]) -> i64 {
        7
    }
    fn fs_grant(&mut self, _: u32, _: &[u8]) -> i64 {
        0
    }
    fn has_folder(&mut self, _: &[u8]) -> bool {
        true
    }
    fn waitpid(&mut self, _: u32) -> i64 {
        EBUSY
    }
    fn kill(&mut self, _: u32) -> i64 {
        0
    }
    fn send(&mut self, pid: u32, message: &[u8]) -> i64 {
        // The answer to a question is the same letter, small.
        self.inbox.push(message[0].to_ascii_lowercase());
        self.inbox.extend(pid.to_le_bytes());
        message.len() as i64
    }
    fn receive(&mut self, out: &mut [u8]) -> i64 {
        put(out, &std::mem::take(&mut self.inbox))
    }
    fn driver_info(&mut self, _: &mut [u8]) -> i64 {
        0
    }
    fn steplog_read(&mut self, out: &mut [u8]) -> i64 {
        put(out, self.steps.as_bytes())
    }
    fn driver_retry(&mut self) -> i64 {
        0
    }
    fn power_off(&mut self) -> i64 {
        0
    }
    fn sshd_state(&mut self, _: u64) -> i64 {
        0
    }
    fn kernel_log_read(&mut self, _: u64, _: &mut [u8]) -> i64 {
        0
    }
    fn load_language(&mut self, out: &mut [u8]) -> i64 {
        self.language.as_ref().map_or(ENOENT, |code| put(out, code))
    }
    fn save_language(&mut self, code: &[u8]) -> i64 {
        self.language = Some(code.into());
        0
    }
    fn time(&mut self) -> i64 {
        0
    }
    fn print(&mut self, _: &str) {}
    fn close_menu(&mut self) {}
}

const W: i32 = 1280;
const H: i32 = 800;
const SIZE: Size<Pixels> = Size {
    width: px(W),
    height: px(H),
};

/// The panel, with the menu's window above it, as a lane reads it.
fn panel(shell: &Shell, log: &[String]) -> View {
    let mut words = vec![0; (W * H) as usize];
    view::paint(&mut Canvas::new(&mut words, SIZE), shell, None);
    if let Some(selected) = shell.menu() {
        let menu = view::menu(shell, SIZE);
        let (at, size) = (menu.frame.origin, menu.frame.size);
        let mut window = vec![0; (size.width.0 * size.height.0) as usize];
        let mut canvas = Canvas::new(&mut window, size);
        view::paint_menu(&mut canvas, shell, &menu, selected);
        for (row, line) in (at.y.0..).zip(window.chunks(size.width.0 as usize)) {
            let start = (row * W + at.x.0) as usize;
            words[start..start + line.len()].copy_from_slice(line);
        }
    }
    let mut bytes = format!("P6\n{W} {H}\n255\n").into_bytes();
    for word in &words {
        bytes.extend(&word.to_be_bytes()[1..]);
    }
    View {
        frame: wmtest::Ppm::parse(&bytes).expect("a valid frame"),
        tolerance: 0,
        steps: screen::steps(log),
    }
}

/// `shown` is on the panel, and in no other language.
fn only_in(view: &View, shown: &Shown) {
    shown.check(view).unwrap();
    for lang in Lang::ALL.into_iter().filter(|lang| *lang != shown.lang) {
        let other = Shown {
            lang,
            ..shown.clone()
        };
        assert!(other.check(view).is_err(), "also {lang:?}: {shown:?}");
    }
}

#[test]
fn a_desktop_without_a_choice_is_in_english() {
    let mut machine = Machine::default();
    let mut shell = Shell::new(view::client(SIZE));
    shell.restore_language(&mut machine);
    only_in(&panel(&shell, &[]), &Shown::default());
}

/// In each language: the settings, the menu with an open program, the home
/// screen, the kernel's steps, and all of it again after a restart.
#[test]
fn the_desktop_paints_what_the_lane_expects_in_each_language() {
    let told = [
        ("listo", "Lista enviada (3 dispositivos)"),
        ("error", "Rechazado: Red inalambrica, la firma no es valida"),
        ("en curso", "Esperando al servicio, nuevo intento en 60 s"),
    ];
    let log = told.map(|(mark, text)| format!("step: [{mark}] {text}"));
    let steps: String = told
        .iter()
        .map(|(mark, text)| format!("{mark:<8} {text}\n"))
        .collect();
    for lang in Lang::ALL {
        let mut machine = Machine {
            steps: steps.clone(),
            ..Machine::default()
        };
        let machine = &mut machine;
        let mut shell = Shell::new(view::client(SIZE));
        shell.press(machine, Target::Strip(Hit::System));
        shell.press(machine, Target::MenuRow(2));
        for hit in [
            InSettings::Section(Section::Language),
            InSettings::Language(lang),
        ] {
            shell.press(machine, Target::Settings(hit));
        }
        shell.poll(machine);
        let mut shown = Shown {
            tabs: vec![screen::texts(lang).settings],
            active: Some(0),
            lang,
            ..Shown::default()
        };
        let settings = panel(&shell, &log);
        only_in(&settings, &shown);
        for other in Lang::ALL {
            let verdict = screen::languages(&settings, other);
            assert_eq!(verdict.is_ok(), other == lang, "{other:?}: {verdict:?}");
        }

        shell.press(machine, Target::Strip(Hit::Plus));
        shell.press(machine, Target::MenuRow(0));
        for _ in 0..4 {
            shell.take_changed();
            shell.poll(machine);
        }
        shell.press(machine, Target::Strip(Hit::Plus));
        shown.tabs.push("Testapp");
        shown.active = Some(1);
        shown.menu = Some(OpenMenu {
            rows: vec!["Testapp"],
            selected: 0,
        });
        only_in(&panel(&shell, &log), &shown);

        let mut shell = Shell::new(view::client(SIZE));
        shell.restore_language(machine);
        shell.poll(machine);
        let home = Shown {
            lang,
            ..Shown::default()
        };
        only_in(&panel(&shell, &log), &home);
    }
}
