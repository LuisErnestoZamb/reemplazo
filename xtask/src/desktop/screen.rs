//! What the desktop must show, read from the panel: the strip, the toolbar, the
//! menu, the home screen, what the system says it is doing, and the two programs
//! of the test images.
//!
//! The rectangles are the shipped ones (`user_gpui::tab_strip`); the colours,
//! the texts and where each one goes are written here. A text counts only when
//! every pixel of its box is what the shipped font draws there.

use super::*;
use user_desktop::lang::{self, Lang};
use user_gpui::text::{BODY_PX, CAPTION_PX, LINE_HEIGHT, TITLE_PX};
use user_gpui::{AaFont, Canvas, Point, Rgba, Size, px, widgets};

/// Chrome dimensions. Written out here, and tied to `user_gpui::tab_strip` by a
/// host test, so a change of the shipped geometry has to be acknowledged.
const TAB_STRIP_HEIGHT: i32 = 40;
const TOOLBAR_HEIGHT: i32 = 30;
pub(super) const CHROME_HEIGHT: i32 = TAB_STRIP_HEIGHT + TOOLBAR_HEIGHT; // 70
pub(super) const CONTENT_MARGIN: i32 = 4;
/// The panel at the bottom that says what the system is doing, and the gap above
/// it. No program gets these 148 rows, also while there is nothing to say.
const STEPS_HEIGHT: i32 = 144;
const STEPS_GAP: i32 = 4;
const STEPS_SHOWN: usize = 6;

const STRIP_BG: u32 = 0x080808; // theme::TAB_STRIP
const STRIP_ACTIVE: u32 = 0x333333; // theme::TAB_ACTIVE (tab, toolbar, margin)
const STRIP_HOVER: u32 = 0x212121; // theme::TAB_HOVER
const STRIP_LINE: u32 = 0x4A4A4A; // theme::TAB_SEPARATOR
const INK: u32 = 0xF4F7FA; // theme::TEXT
const INK_MUTED: u32 = 0xA9A9A9; // theme::TEXT_MUTED
/// A close button under the pointer: theme::hover() of the tab below it.
const CLOSE_LIT_ACTIVE: u32 = 0x4B4B4B;
const CLOSE_LIT_INACTIVE: u32 = 0x3C3C3C;
pub(super) const MENU_BG: u32 = 0x2A2A2A; // theme::PANEL_RAISED
pub(super) const CONTENT_BG: u32 = 0x111111; // theme::SURFACE_SUNKEN
const HEADER_BG: u32 = 0x1E1E1E; // theme::PANEL

const ACCENT: u32 = 0x2266AA; // theme::ACCENT
const DANGER: u32 = 0xB91C1C; // theme::DANGER

/// The desktop's own texts that a lane looks for.
pub(super) struct Texts {
    home_title: &'static str,
    home_help: &'static str,
    tab_hint: &'static str,
    open: &'static str,
    no_programs: &'static str,
    steps_title: &'static str,
    retry: &'static str,
    /// The kernel counts these seconds again without a new line on the serial
    /// port.
    waiting: &'static str,
    /// The settings' tab, and the sections in it.
    pub(super) settings: &'static str,
    sections: [&'static str; 4],
}

/// Written out here and not taken from the desktop, whose table is what is
/// under test.
pub(super) const fn texts(lang: Lang) -> &'static Texts {
    match lang {
        Lang::English => &Texts {
            home_title: "No program is open",
            home_help: "Click + to see the programs, or press 1 to 9 to open one.",
            tab_hint: "Tab: next tab",
            open: "open",
            no_programs: "No programs",
            steps_title: "What the system is doing",
            retry: "Retry",
            waiting: "Waiting for the service, trying again in",
            settings: "Settings",
            sections: ["SSH server", "Drivers", "Logs", "Language"],
        },
        Lang::Spanish => &Texts {
            home_title: "No hay ningún programa abierto",
            home_help: "Haz clic en + para ver los programas, o pulsa del 1 al 9 para abrir uno.",
            tab_hint: "Tab: pestaña siguiente",
            open: "abierto",
            no_programs: "No hay programas",
            steps_title: "Qué está haciendo el sistema",
            retry: "Reintentar",
            waiting: "Esperando al servicio, nuevo intento en",
            settings: "Configuración",
            sections: ["Servidor SSH", "Drivers", "Registro", "Idioma"],
        },
        Lang::French => &Texts {
            home_title: "Aucun programme n'est ouvert",
            home_help: "Cliquez sur + pour voir les programmes, ou appuyez sur 1 à 9 pour en ouvrir un.",
            tab_hint: "Tab : onglet suivant",
            open: "ouvert",
            no_programs: "Aucun programme",
            steps_title: "Ce que fait le système",
            retry: "Réessayer",
            waiting: "En attente du service, nouvel essai dans",
            settings: "Paramètres",
            sections: ["Serveur SSH", "Pilotes", "Journal", "Langue"],
        },
    }
}

/// The languages in the settings, top to bottom.
const LANGUAGES: [(Lang, &str); 3] = [
    (Lang::English, "English"),
    (Lang::Spanish, "Español"),
    (Lang::French, "Français"),
];

/// The last row of a menu with more programs than rows.
pub(super) const MORE: &str = "More programs";

/// A frame of the panel. On a screen with fewer colours each channel may be
/// `tolerance` off.
pub(super) struct View {
    pub(super) frame: wmtest::Ppm,
    pub(super) tolerance: u32,
    /// What the kernel had said about its steps by then.
    pub(super) steps: Vec<Step>,
}

/// One step that the kernel told the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Step {
    mark: String,
    text: String,
}

/// The steps that the panel shows, from the serial log, where each is
/// `step: [<mark>] <text>`. Only the newest can still be going on.
pub(super) fn steps(lines: &[String]) -> Vec<Step> {
    let told: Vec<_> = lines
        .iter()
        .filter_map(|line| line.trim_end().strip_prefix("step: [")?.split_once("] "))
        .collect();
    let last = told.len().saturating_sub(1);
    let shown = told
        .iter()
        .enumerate()
        .skip(told.len().saturating_sub(STEPS_SHOWN));
    shown
        .map(|(at, &(mark, text))| Step {
            mark: if mark == "en curso" && at < last {
                ""
            } else {
                mark
            }
            .into(),
            text: text.into(),
        })
        .collect()
}

/// One line of text and where it must be.
#[derive(Clone, Copy)]
struct Line<'a> {
    x: i32,
    y: i32,
    text: &'a str,
    ink: u32,
    ground: u32,
    size: u8,
}

/// Clear ground a text must have after it, so that a longer one is refused.
const AFTER_TEXT: i32 = 8;

fn measure(text: &str, size: u8) -> i32 {
    AaFont::embedded().map_or(0, |font| font.measure(text, size))
}

/// Top of the line box that centres capital letters on row `middle`.
fn centred(size: u8, middle: i32) -> i32 {
    let ascent = AaFont::embedded().map_or(0, |font| font.ascent(size));
    middle + (i32::from(size) * 73 / 100 + 1) / 2 - ascent
}

impl Line<'_> {
    /// The box: left, top, width, height.
    fn area(&self) -> (i32, i32, i32, i32) {
        let height = AaFont::embedded().map_or(0, |font| {
            font.ascent(self.size) + font.descent(self.size).abs()
        });
        let width = measure(self.text, self.size) + AFTER_TEXT;
        (self.x, self.y, width, height)
    }

    fn pixels(&self) -> Vec<(i32, i32, u32)> {
        self.pixels_before(AFTER_TEXT)
    }

    /// The pixels of the text and of `after` columns of clear ground.
    fn pixels_before(&self, after: i32) -> Vec<(i32, i32, u32)> {
        let (left, top, width, height) = self.area();
        let width = width - AFTER_TEXT + after;
        let mut words = vec![self.ground; (width * height) as usize];
        let size = Size {
            width: px(width),
            height: px(height),
        };
        let ground = Rgba::from_rgb(self.ground);
        let mut canvas = Canvas::new(&mut words, size);
        canvas.clear(ground);
        let origin = Point { x: px(0), y: px(0) };
        canvas.draw_text_sized(
            origin,
            self.text,
            Rgba::from_rgb(self.ink),
            ground,
            self.size,
        );
        let at = |i: usize| (left + i as i32 % width, top + i as i32 / width);
        words
            .iter()
            .enumerate()
            .map(|(i, word)| (at(i).0, at(i).1, word & 0xFF_FFFF))
            .collect()
    }
}

impl View {
    pub(super) fn size(&self) -> (i32, i32) {
        (self.frame.width as i32, self.frame.height as i32)
    }

    fn check(&self, probes: &[(i32, i32, u32)]) -> Result<(), String> {
        if self.tolerance == 0 {
            return wmtest::assert_pixels(&self.frame, probes);
        }
        for &(x, y, want) in probes {
            let got = self.frame.pixel(x, y).ok_or("a probe is off the screen")?;
            let near = [16, 8, 0].iter().all(|shift| {
                (got >> shift & 0xFF).abs_diff(want >> shift & 0xFF) <= self.tolerance
            });
            if !near {
                return Err(format!(
                    "pixel ({x},{y}) expected about #{want:06X}, got #{got:06X}"
                ));
            }
        }
        Ok(())
    }

    fn text(&self, line: Line<'_>) -> Result<(), String> {
        self.check(&line.pixels())
            .map_err(|e| format!("text {:?}: {e}", line.text))
    }

    /// `line`, whatever comes after it.
    fn text_start(&self, line: Line<'_>) -> Result<(), String> {
        self.check(&line.pixels_before(0))
            .map_err(|e| format!("text {:?}...: {e}", line.text))
    }

    /// Top of the panel that says what the system is doing.
    fn steps_top(&self) -> i32 {
        self.size().1 - CONTENT_MARGIN - STEPS_HEIGHT
    }

    /// The panel says what the kernel told, line by line, and offers to try
    /// again while something in sight failed.
    fn check_steps(&self, lang: Lang) -> Result<(), String> {
        if self.steps.is_empty() {
            return Ok(());
        }
        // The desktop's own tests hold these words to the kernel's.
        let said = |step: &Step| (lang::step(lang, &step.mark), lang::step(lang, &step.text));
        let said: Vec<_> = self.steps.iter().map(said).collect();
        let line = |x, y, text, ink, ground, size| Line {
            x,
            y,
            text,
            ink,
            ground,
            size,
        };
        let (x, top) = (CONTENT_MARGIN + 14, self.steps_top());
        let texts = texts(lang);
        self.text(line(
            x,
            top + 12,
            texts.steps_title,
            INK,
            HEADER_BG,
            BODY_PX,
        ))?;
        for (row, (step, (mark, said))) in self.steps.iter().zip(&said).enumerate() {
            let (mark, said) = (mark.as_str(), said.as_str());
            let y = top + 34 + row as i32 * LINE_HEIGHT;
            let failed = step.mark == "error";
            if failed {
                // The red ends 4 pixels after the word.
                self.text_start(line(x, y + 1, mark, INK, DANGER, CAPTION_PX))?;
            } else {
                self.text(line(x, y, mark, INK_MUTED, HEADER_BG, BODY_PX))?;
            }
            let ink = if failed || row + 1 == self.steps.len() {
                INK
            } else {
                INK_MUTED
            };
            let text = |text| line(x + 72, y, text, ink, HEADER_BG, BODY_PX);
            if said.starts_with(texts.waiting) {
                self.text_start(text(texts.waiting))?;
            } else {
                self.text(text(said))?;
            }
        }
        // The button, 96x24, or the ground in its place.
        let left = self.size().0 - CONTENT_MARGIN - 14 - 96;
        if self.steps.iter().any(|step| step.mark == "error") {
            let x = left + (96 - measure(texts.retry, CAPTION_PX)) / 2;
            let y = top + 8 + (24 - widgets::font_line(CAPTION_PX)) / 2;
            return self.text(line(x, y, texts.retry, INK, ACCENT, CAPTION_PX));
        }
        self.check(&[
            (left + 4, top + 12, HEADER_BG),
            (left + 48, top + 20, HEADER_BG),
        ])
    }
}

/// The open menu: its rows and the marked one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OpenMenu {
    pub(super) rows: Vec<&'static str>,
    pub(super) selected: usize,
}

/// What the desktop itself must be showing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Shown {
    pub(super) tabs: Vec<&'static str>,
    pub(super) active: Option<usize>,
    pub(super) hover: Option<Hit>,
    pub(super) menu: Option<OpenMenu>,
    /// On the toolbar in place of the active tab's name.
    pub(super) notice: Option<&'static str>,
    /// The language that was chosen, English without a choice.
    pub(super) lang: Lang,
}

impl Shown {
    pub(super) fn layout(&self, width: i32) -> Layout {
        Layout::new(width, self.tabs.len(), self.active)
    }

    /// The Tab key went to the next tab. That may turn the page of the strip,
    /// and another tab is then under the `pointer`, which did not move.
    pub(super) fn next_tab(&mut self, width: i32, pointer: (i32, i32)) {
        let count = self.tabs.len();
        self.active = self.active.map(|index| (index + 1) % count);
        self.notice = None;
        self.hover = self.layout(width).hit(pointer.0, pointer.1);
    }

    /// The tab `from` went to the place `to`, and the active one is the same.
    pub(super) fn move_tab(&mut self, from: usize, to: usize) {
        let active = self.active.map(|index| self.tabs[index]);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        // No two tabs have the same title.
        self.active = self.tabs.iter().position(|tab| Some(*tab) == active);
    }

    pub(super) fn menu_place(&self, width: i32) -> Option<Menu> {
        let menu = self.menu.as_ref()?;
        Some(Menu::new(width, &self.layout(width), menu.rows.len()))
    }

    /// A point that hits `target`, away from the glyphs.
    pub(super) fn target(&self, width: i32, target: Hit) -> (i32, i32) {
        let layout = self.layout(width);
        let slot = |index| layout.tab(index).expect("a tab in sight");
        match target {
            Hit::Tab(index) => (slot(index).frame.origin.x.0 + 100, 20),
            Hit::Close(index) => {
                let close = slot(index).close.origin;
                (close.x.0 + 14, close.y.0 + 14)
            }
            Hit::Page(index) => {
                let mut arrows = layout.arrows();
                let (_, arrow) = arrows.find(|(to, _)| *to == index).expect("an arrow");
                (arrow.origin.x.0 + 14, arrow.origin.y.0 + 14)
            }
            Hit::Plus => (layout.plus.origin.x.0 + 22, layout.plus.origin.y.0 + 22),
            Hit::System => (layout.system.origin.x.0 + 24, layout.system.origin.y.0 + 24),
        }
    }

    /// Every pixel the strip, the toolbar, the content frame and the menu are
    /// held to. All of them keep clear of glyphs and of the 12x18 cursor at the
    /// points [`Shown::target`] returns.
    pub(super) fn probes(&self, width: i32) -> Vec<(i32, i32, u32)> {
        let layout = self.layout(width);
        let base = TAB_STRIP_HEIGHT - 1;
        let mut probes = Vec::new();
        for (index, slot) in layout.tabs() {
            let active = Some(index) == self.active;
            let on_close = self.hover == Some(Hit::Close(index));
            let body = self.tab_ground(index);
            let (left, right) = (slot.frame.origin.x.0, slot.frame.right().0);
            // Above the title, and clear of it at any width.
            probes.push((left + 60, 8, body));
            // The row above the toolbar: only the active tab reaches it.
            probes.push((
                left + 60,
                base,
                if active { STRIP_ACTIVE } else { STRIP_BG },
            ));
            if active {
                // Rounded shoulders, and flares that are gone 9 px up.
                probes.extend([
                    (left, 4, STRIP_BG),
                    (right - 1, 4, STRIP_BG),
                    (left + 8, 4, STRIP_ACTIVE),
                    (left - 1, base, STRIP_ACTIVE),
                    (right, base, STRIP_ACTIVE),
                    (left - 1, base - 8, STRIP_BG),
                    (right, base - 8, STRIP_BG),
                ]);
            }
            let (x, y) = (slot.close.origin.x.0, slot.close.origin.y.0);
            let lit = if active {
                CLOSE_LIT_ACTIVE
            } else {
                CLOSE_LIT_INACTIVE
            };
            probes.push((x + 10, y + 1, if on_close { lit } else { body }));
            // The crossing of the x: solid ink.
            let ink = if active || on_close { INK } else { INK_MUTED };
            probes.push((x + 10, y + 10, ink));
        }

        let (plus_x, plus_y) = (layout.plus.origin.x.0, layout.plus.origin.y.0);
        let (plus_bg, plus_ink) = match (self.menu.is_some(), self.hover) {
            (true, _) => (STRIP_ACTIVE, INK),
            (false, Some(Hit::Plus)) => (STRIP_HOVER, INK),
            (false, _) => (STRIP_BG, INK_MUTED),
        };
        let (system_x, system_y) = (layout.system.origin.x.0, layout.system.origin.y.0);
        let (system_bg, system_ink) = if self.hover == Some(Hit::System) {
            (STRIP_HOVER, INK)
        } else {
            (STRIP_BG, INK_MUTED)
        };
        probes.extend([
            // The square at the right end: its button, its outline, its inside.
            (system_x + 14, system_y + 2, system_bg),
            (system_x + 14, system_y + 7, system_ink),
            (system_x + 7, system_y + 14, system_ink),
            (system_x + 14, system_y + 14, system_bg),
            (plus_x + 14, plus_y + 2, plus_bg),
            (plus_x + 14, plus_y + 14, plus_ink),
            (plus_x + 14, plus_y + 7, plus_ink),
            (plus_x + 7, plus_y + 14, plus_ink),
            (plus_x + 13, plus_y + 13, plus_bg),
            // No tab and no second plus between the plus and the square.
            ((plus_x + 60).min(system_x - 3), 20, STRIP_BG),
            (width - 3, 20, STRIP_BG),
        ]);

        for (index, arrow) in layout.arrows() {
            let (x, y) = (arrow.origin.x.0, arrow.origin.y.0);
            let lit = self.hover == Some(Hit::Page(index));
            probes.push((x + 10, y + 1, if lit { STRIP_HOVER } else { STRIP_BG }));
        }

        // Toolbar row and content frame: one surface, in the active tab's
        // colour.
        probes.extend([
            (3, TAB_STRIP_HEIGHT, STRIP_ACTIVE),
            (width - 3, TAB_STRIP_HEIGHT, STRIP_ACTIVE),
            (200, TAB_STRIP_HEIGHT + 2, STRIP_ACTIVE),
            (200, CHROME_HEIGHT - 1, STRIP_ACTIVE),
            (1, CHROME_HEIGHT + 100, STRIP_ACTIVE),
            (width - 2, CHROME_HEIGHT + 300, STRIP_ACTIVE),
            (CONTENT_MARGIN, CHROME_HEIGHT, STRIP_ACTIVE), // rounded corner
            (CONTENT_MARGIN + 20, CHROME_HEIGHT, CONTENT_BG),
            // Just inside the curve, above the first row any program draws.
            (CONTENT_MARGIN + 3, CHROME_HEIGHT + 5, CONTENT_BG),
            (CONTENT_MARGIN - 1, CHROME_HEIGHT + 5, STRIP_ACTIVE),
        ]);

        if let (Some(menu), Some(open)) = (self.menu_place(width), &self.menu) {
            let frame = menu.frame;
            probes.retain(|&(x, y, _)| !frame.contains(px(x), px(y)));
            let (x, y) = (frame.origin.x.0, frame.origin.y.0);
            probes.push((x + 120, y, STRIP_LINE));
            probes.push((x + 120, y + 3, MENU_BG));
            for (index, row) in menu.rows().iter().enumerate() {
                probes.push((
                    row.origin.x.0 + 120,
                    row.origin.y.0 + 3,
                    if index == open.selected {
                        STRIP_ACTIVE
                    } else {
                        MENU_BG
                    },
                ));
            }
        }
        probes
    }

    /// The rows at the bottom that no program gets: the panel with the steps,
    /// the home screen's ground, or nothing below a program.
    fn band(&self, view: &View) -> Vec<(i32, i32, u32)> {
        let top = view.steps_top();
        let (gap, corner, inside) = match (view.steps.is_empty(), self.tabs.is_empty()) {
            (false, _) => (STRIP_ACTIVE, STRIP_ACTIVE, HEADER_BG),
            (true, true) => (CONTENT_BG, CONTENT_BG, CONTENT_BG),
            (true, false) => (STRIP_ACTIVE, STRIP_ACTIVE, STRIP_ACTIVE),
        };
        let mut probes = vec![
            (300, top - STEPS_GAP, gap),
            (300, top - 1, gap),
            (CONTENT_MARGIN, top, corner),
            (300, top, inside),
            (300, top + STEPS_HEIGHT - 1, inside),
            (300, top + STEPS_HEIGHT, STRIP_ACTIVE),
        ];
        if self.tabs.is_empty() {
            // Else it is the last row of the program's window, and its own.
            probes.push((300, top - STEPS_GAP - 1, CONTENT_BG));
        }
        probes
    }

    fn tab_ground(&self, index: usize) -> u32 {
        if Some(index) == self.active {
            STRIP_ACTIVE
        } else if matches!(self.hover, Some(Hit::Tab(i) | Hit::Close(i)) if i == index) {
            STRIP_HOVER
        } else {
            STRIP_BG
        }
    }

    fn texts(&self, view: &View) -> Vec<Line<'static>> {
        let (width, height) = view.size();
        let texts = texts(self.lang);
        let mut lines = Vec::new();
        for (index, slot) in self.layout(width).tabs() {
            lines.push(Line {
                x: slot.title.origin.x.0,
                y: centred(BODY_PX, 21),
                text: self.tabs[index],
                ink: if Some(index) == self.active {
                    INK
                } else {
                    INK_MUTED
                },
                ground: self.tab_ground(index),
                size: BODY_PX,
            });
        }
        let toolbar = |x: i32, text: &'static str, ink: u32| Line {
            x,
            y: centred(CAPTION_PX, TAB_STRIP_HEIGHT + TOOLBAR_HEIGHT / 2),
            text,
            ink,
            ground: STRIP_ACTIVE,
            size: CAPTION_PX,
        };
        let name = self.active.map_or("", |index| self.tabs[index]);
        lines.push(toolbar(21, self.notice.unwrap_or(name), INK));
        if self.tabs.len() > 1 {
            let x = width - 21 - measure(texts.tab_hint, CAPTION_PX);
            lines.push(toolbar(x, texts.tab_hint, INK_MUTED));
        }
        if self.tabs.is_empty() {
            // In the middle of what the steps leave.
            let steps_h = if view.steps.is_empty() {
                0
            } else {
                STEPS_HEIGHT + STEPS_GAP
            };
            let panel_h = height - CHROME_HEIGHT - CONTENT_MARGIN - steps_h;
            let middle = CHROME_HEIGHT + panel_h / 2;
            for (y, text, ink, size) in [
                (middle - 2 * LINE_HEIGHT, texts.home_title, INK, TITLE_PX),
                (middle, texts.home_help, INK_MUTED, BODY_PX),
            ] {
                let room = width - 2 * CONTENT_MARGIN;
                lines.push(Line {
                    x: CONTENT_MARGIN + (room - measure(text, size)) / 2,
                    y,
                    text,
                    ink,
                    ground: CONTENT_BG,
                    size,
                });
            }
        }
        if let (Some(menu), Some(open)) = (self.menu_place(width), &self.menu) {
            let frame = menu.frame;
            lines.retain(|line| {
                let (x, y, w, h) = line.area();
                x >= frame.right().0
                    || y >= frame.bottom().0
                    || x + w <= frame.origin.x.0
                    || y + h <= frame.origin.y.0
            });
            if open.rows.is_empty() {
                let row = Menu::new(width, &self.layout(width), 1).rows()[0];
                lines.push(Line {
                    x: row.origin.x.0 + 11,
                    y: centred(BODY_PX, row.origin.y.0 + row.size.height.0 / 2),
                    text: texts.no_programs,
                    ink: INK_MUTED,
                    ground: MENU_BG,
                    size: BODY_PX,
                });
            }
            for (index, (row, name)) in menu.rows().iter().zip(&open.rows).enumerate() {
                let (ground, ink) = if index == open.selected {
                    (STRIP_ACTIVE, INK)
                } else {
                    (MENU_BG, INK_MUTED)
                };
                let middle = row.origin.y.0 + row.size.height.0 / 2;
                lines.push(Line {
                    x: row.origin.x.0 + 36,
                    y: centred(BODY_PX, middle),
                    text: name,
                    ink,
                    ground,
                    size: BODY_PX,
                });
                lines.push(Line {
                    x: row.right().0 - 11 - measure(texts.open, CAPTION_PX),
                    y: centred(CAPTION_PX, middle),
                    text: if self.tabs.contains(name) {
                        texts.open
                    } else {
                        ""
                    },
                    ink: INK_MUTED,
                    ground,
                    size: CAPTION_PX,
                });
            }
        }
        lines
    }

    /// The strip, the toolbar, the frame and the menu are right, whatever the
    /// texts say.
    pub(super) fn check_shapes(&self, view: &View) -> Result<(), String> {
        require_window_framebuffer(&view.frame)?;
        view.check(&self.probes(view.size().0))?;
        view.check(&self.band(view))
    }

    /// The panel shows exactly this.
    pub(super) fn check(&self, view: &View) -> Result<(), String> {
        self.check_shapes(view)
            .and_then(|()| {
                self.texts(view)
                    .into_iter()
                    .try_for_each(|line| view.text(line))
            })
            .and_then(|()| view.check_steps(self.lang))
            .map_err(|e| format!("{self:?}: {e}"))
    }
}

/// A line of a program's own window, in its coordinates.
fn inside(x: i32, y: i32, text: &str, ink: u32, ground: u32, size: u8) -> Line<'_> {
    Line {
        x: CONTENT_MARGIN + x,
        y: CHROME_HEIGHT + y,
        text,
        ink,
        ground,
        size,
    }
}

/// The buttons of the question about a folder, from left to right.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Button {
    Once,
    Always,
    No,
}

const BUTTONS: [(Button, &str); 3] = [
    (Button::Once, "Allow once"),
    (Button::Always, "Always allow"),
    (Button::No, "No"),
];

impl View {
    /// Where the question about a folder is: 480x140 in the middle of the place
    /// for a program's window.
    fn question_at(&self) -> (i32, i32) {
        let height = self.steps_top() - STEPS_GAP - CHROME_HEIGHT;
        let x = (self.size().0 - 480) / 2;
        (x, CHROME_HEIGHT + (height - 140) / 2)
    }

    /// Left end and top of a button of 138x32.
    fn button_at(&self, button: Button) -> (i32, i32) {
        let (x, y) = self.question_at();
        (x + 20 + button as i32 * (138 + 12), y + 56)
    }

    /// A point on it.
    pub(super) fn button(&self, button: Button) -> (i32, i32) {
        let (x, y) = self.button_at(button);
        (x + 69, y + 16)
    }
}

/// The desktop asks whether TESTAPP may use the documents, and Enter would press
/// `selected`.
pub(super) fn question(view: &View, selected: Button) -> Result<(), String> {
    let (x, y) = view.question_at();
    let line = |y, text, ink, size| Line {
        x: x + 20,
        y,
        text,
        ink,
        ground: MENU_BG,
        size,
    };
    let text = "Allow Testapp to use Documents?";
    view.text(line(y + 18, text, INK, TITLE_PX))?;
    let note = "Always allow: waiting for the settings registry";
    view.text(line(y + 104, note, INK_MUTED, CAPTION_PX))?;
    for (button, title) in BUTTONS {
        let (left, top) = view.button_at(button);
        let lit = view.check(&[(left + 3, top + 3, ACCENT)]).is_ok();
        if lit != (button == selected) {
            return Err(format!("{title:?} is marked: {lit}"));
        }
    }
    Ok(())
}

/// TESTAPP with this first line of its `NOTES.TXT`, and `status` when it matters.
pub(super) fn testapp(view: &View, notes: &str, status: Option<&str>) -> Result<(), String> {
    let row = |row: i32| widgets::PAD + row * LINE_HEIGHT;
    let line =
        |at, text, ink, size| view.text(inside(widgets::PAD, row(at), text, ink, CONTENT_BG, size));
    line(0, "Test program", INK, TITLE_PX)?;
    line(2, notes, INK, BODY_PX)?;
    status.map_or(Ok(()), |status| line(4, status, INK_MUTED, BODY_PX))
}

/// At least `count` of the last serial `lines` are in the log of the settings,
/// whose first row is at `(x, y)`.
pub(super) fn kernel_log(
    view: &View,
    (x, y): (i32, i32),
    lines: &[String],
    count: usize,
) -> Result<(), String> {
    const ROWS: i32 = 20;
    // Narrower than the narrowest window, so that none of them is cut.
    let texts = lines.iter().map(|line| line.trim_end());
    let texts = texts.filter(|text| !text.is_empty() && measure(text, CAPTION_PX) < 500);
    let texts: Vec<_> = texts.rev().take(2 * ROWS as usize).collect();
    let is_there = |row: &i32| {
        texts.iter().any(|text| {
            let line = Line {
                x,
                y: y + row * LINE_HEIGHT,
                text,
                ink: INK_MUTED,
                ground: CONTENT_BG,
                size: CAPTION_PX,
            };
            view.text(line).is_ok()
        })
    };
    match (0..ROWS).filter(is_there).count() {
        found if found >= count => Ok(()),
        found => Err(format!("{found} lines of the kernel's log, not {count}")),
    }
}

/// The settings in the active tab, with the languages at the right and the one of
/// `lang` marked.
pub(super) fn languages(view: &View, lang: Lang) -> Result<(), String> {
    let row = |x: i32, y: i32, text, chosen| {
        let (ink, ground) = if chosen {
            (INK, ACCENT)
        } else {
            (INK_MUTED, CONTENT_BG)
        };
        view.text(inside(x + 12, y + 10, text, ink, ground, BODY_PX))
    };
    for (at, section) in (0..).zip(texts(lang).sections) {
        row(8, 8 + at * 36, section, at == 3)?;
    }
    for (at, (one, name)) in (0..).zip(LANGUAGES) {
        row(200, 20 + at * 36, name, one == lang)?;
    }
    Ok(())
}

/// Where DRIVERS writes its row `at`, and the ground under it.
fn driver_row(at: usize) -> (i32, u32) {
    let striped = mmpolicy::theme::blend(CONTENT_BG, HEADER_BG, 10);
    let y = widgets::PAD + LINE_HEIGHT + 2 + at as i32 * LINE_HEIGHT + 2;
    (
        y,
        if at.is_multiple_of(2) {
            CONTENT_BG
        } else {
            striped
        },
    )
}

/// Where DRIVERS writes its status bar.
fn driver_bar(view: &View) -> i32 {
    let content_h = view.steps_top() - STEPS_GAP - CHROME_HEIGHT;
    content_h - widgets::BAR_H + (widgets::BAR_H - widgets::font_line(CAPTION_PX)) / 2
}

/// DRIVERS says `state` about the device in its row `at`, and its status bar
/// starts with `bar`. Without one nothing is asked: it counts the `devices`.
pub(super) fn driver_state(
    view: &View,
    at: usize,
    state: &str,
    bar: Option<&str>,
    devices: usize,
) -> Result<(), String> {
    let (y, ground) = driver_row(at);
    let x = widgets::PAD + 680;
    view.text(inside(x, y, state, INK_MUTED, ground, BODY_PX))?;
    match bar {
        Some(bar) => {
            let y = driver_bar(view);
            view.text(inside(widgets::PAD, y, bar, INK, MENU_BG, CAPTION_PX))
        }
        None => driver_count(view, devices).map(drop),
    }
}

/// The status bar counts the devices. Returns how many it calls driverless.
fn driver_count(view: &View, devices: usize) -> Result<usize, String> {
    let y = driver_bar(view);
    let mut last = Err("no device was found".into());
    for without in 0..=devices {
        let text = format!("Devices: {devices}   Without driver: {without}");
        last = view
            .text(inside(widgets::PAD, y, &text, INK, MENU_BG, CAPTION_PX))
            .map(|()| without);
        if last.is_ok() {
            break;
        }
    }
    last
}

/// DRIVERS with every device the kernel found, as (`location`, `vendor:device`),
/// and their number in the status bar. Returns how many it calls driverless.
pub(super) fn drivers(view: &View, devices: &[(String, String)]) -> Result<usize, String> {
    let pad = widgets::PAD;
    for (x, heading) in [
        (0, "PCI location"),
        (120, "Vendor:Device"),
        (250, "Class"),
        (360, "Name"),
        (680, "State"),
    ] {
        view.text(inside(
            pad + x,
            pad + 2,
            heading,
            INK_MUTED,
            HEADER_BG,
            CAPTION_PX,
        ))?;
    }
    for (at, (location, ids)) in devices.iter().enumerate() {
        let (y, ground) = driver_row(at);
        for (x, text) in [(pad, location), (pad + 120, ids)] {
            // Bright with a working driver, muted otherwise.
            let line = |ink| view.text(inside(x, y, text, ink, ground, BODY_PX));
            line(INK).or_else(|_| line(INK_MUTED))?;
        }
    }
    driver_count(view, devices.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use user_gpui::tab_strip::{self, MenuEntry, Tab, TabIcon};
    use user_gpui::{Bounds, Pixels};

    /// The lane's written-out geometry and palette are the shipped ones.
    #[test]
    fn geometry_and_palette_match_the_shipped_ones() {
        use mmpolicy::theme;
        const {
            assert!(TAB_STRIP_HEIGHT == tab_strip::STRIP_H);
            assert!(TOOLBAR_HEIGHT == tab_strip::TOOLBAR_H);
            assert!(CHROME_HEIGHT == tab_strip::CHROME_H);
            assert!(CONTENT_MARGIN == tab_strip::CONTENT_MARGIN);
            assert!(STRIP_BG == theme::TAB_STRIP);
            assert!(STRIP_ACTIVE == theme::TAB_ACTIVE);
            assert!(STRIP_HOVER == theme::TAB_HOVER);
            assert!(STRIP_LINE == theme::TAB_SEPARATOR);
            assert!(INK == theme::TEXT);
            assert!(INK_MUTED == theme::TEXT_MUTED);
            assert!(CLOSE_LIT_ACTIVE == theme::hover(theme::TAB_ACTIVE));
            assert!(CLOSE_LIT_INACTIVE == theme::hover(theme::TAB_HOVER));
            assert!(MENU_BG == theme::PANEL_RAISED);
            assert!(CONTENT_BG == theme::SURFACE_SUNKEN);
            assert!(HEADER_BG == theme::PANEL);
            assert!(ACCENT == theme::ACCENT);
            assert!(DANGER == theme::DANGER);
            // A title, the lines, and 8 pixels above and below.
            assert!(STEPS_HEIGHT == 8 + 26 + STEPS_SHOWN as i32 * LINE_HEIGHT + 8);
        }
        for surface in [theme::PANEL, theme::SURFACE_SUNKEN, theme::TAB_ACTIVE] {
            assert!(theme::contrast_ratio_x100(INK, surface) >= theme::CONTRAST_FLOOR_X100);
        }
        // The MacBook's panel: tabs of 240 px, then the plus.
        let shown = Shown {
            tabs: vec!["Drivers", "Testapp", "Third"],
            ..Shown::default()
        };
        assert_eq!(shown.target(1280, Hit::Tab(2)), (590, 20));
        assert_eq!(shown.layout(1280).plus.origin.x.0, 738);
    }

    const W: usize = 1280;
    const H: usize = 800;

    fn view(words: &[u32]) -> View {
        view_with(words, &[])
    }

    fn view_with(words: &[u32], steps: &[Step]) -> View {
        let mut bytes = format!("P6\n{W} {H}\n255\n").into_bytes();
        for word in words {
            bytes.extend(&word.to_be_bytes()[1..]);
        }
        View {
            frame: wmtest::Ppm::parse(&bytes).expect("a valid frame"),
            tolerance: 0,
            steps: steps.to_vec(),
        }
    }

    /// The state as the shipped painters draw it, like `user/desktop`'s view.
    fn paint(shown: &Shown) -> Vec<u32> {
        paint_with(shown, &[])
    }

    fn paint_with(shown: &Shown, steps: &[Step]) -> Vec<u32> {
        let size = Size {
            width: px(W as i32),
            height: px(H as i32),
        };
        let tab = |title| Tab {
            title,
            icon: TabIcon::Program,
        };
        let texts = texts(shown.lang);
        let tabs: Vec<_> = shown.tabs.iter().map(|title| tab(title)).collect();
        let mut words = vec![0u32; W * H];
        let mut canvas = Canvas::new(&mut words, size);
        let layout = shown.layout(W as i32);
        let open = shown.menu.is_some();
        tab_strip::paint(&mut canvas, &layout, &tabs, shown.active, shown.hover, open);
        let name = shown.active.map_or("", |index| shown.tabs[index]);
        let hint = if tabs.len() > 1 { texts.tab_hint } else { "" };
        tab_strip::paint_toolbar(&mut canvas, "", shown.notice.unwrap_or(name), hint);
        let content = tab_strip::content(size);
        let part = |y: i32, height: i32| Bounds {
            origin: Point {
                x: content.origin.x,
                y: px(y),
            },
            size: Size {
                width: content.size.width,
                height: px(height),
            },
        };
        let (top, bottom) = (content.origin.y.0, content.bottom().0);
        let below = part(bottom - 144, 144);
        let panel = if tabs.is_empty() && steps.is_empty() {
            content
        } else {
            part(top, bottom - 148 - top)
        };
        canvas.fill_rect(content, tab_strip::SURROUND);
        canvas.fill_rect(panel, widgets::SUNKEN);
        if !steps.is_empty() {
            paint_steps(&mut canvas, below, steps, shown.lang);
        }
        if tabs.is_empty() {
            let middle = panel.origin.y.0 + panel.size.height.0 / 2;
            for (y, text, ink, px_size) in [
                (
                    middle - 2 * LINE_HEIGHT,
                    texts.home_title,
                    widgets::TEXT,
                    TITLE_PX,
                ),
                (middle, texts.home_help, widgets::MUTED, BODY_PX),
            ] {
                let width = canvas.measure_text_sized(text, px_size) as i32;
                let at = Point {
                    x: px(panel.origin.x.0 + (panel.size.width.0 - width) / 2),
                    y: px(y),
                };
                canvas.draw_text_sized(at, text, ink, widgets::SUNKEN, px_size);
            }
        }
        tab_strip::frame_content(&mut canvas);
        if panel != content {
            for part in [panel, below] {
                canvas.round_off(part, tab_strip::CONTENT_RADIUS, tab_strip::SURROUND);
            }
        }
        if let (Some(menu), Some(place)) = (&shown.menu, shown.menu_place(W as i32)) {
            tab_strip::paint_menu_panel(&mut canvas, &place);
            let entries: Vec<_> = menu
                .rows
                .iter()
                .map(|name| MenuEntry {
                    tab: tab(name),
                    state: if shown.tabs.contains(name) {
                        texts.open
                    } else {
                        ""
                    },
                })
                .collect();
            if entries.is_empty() {
                tab_strip::paint_menu_note(&mut canvas, &place, texts.no_programs);
            }
            tab_strip::paint_menu_rows(&mut canvas, &place, &entries, menu.selected);
        }
        words
    }

    /// Like `user/desktop`'s `view::steps`.
    fn paint_steps(canvas: &mut Canvas<'_>, frame: Bounds<Pixels>, steps: &[Step], lang: Lang) {
        let rect = |x: i32, y: i32, width: i32, height: i32| Bounds {
            origin: Point { x: px(x), y: px(y) },
            size: Size {
                width: px(width),
                height: px(height),
            },
        };
        canvas.fill_rect(frame, widgets::PANEL);
        let (x, y) = (frame.origin.x.0 + 14, frame.origin.y.0 + 8);
        let mut label = |x: i32, y: i32, text: &str, ink, ground, size| {
            let at = Point { x: px(x), y: px(y) };
            if ground == widgets::DANGER {
                let width = canvas.measure_text_sized(text, size) as i32;
                canvas.fill_rounded(rect(x - 4, y - 1, width + 8, 15), 3, 3, ground);
            }
            canvas.draw_text_sized(at, text, ink, ground, size);
        };
        let (bright, muted, ground) = (widgets::TEXT, widgets::MUTED, widgets::PANEL);
        label(x, y + 4, texts(lang).steps_title, bright, ground, BODY_PX);
        for (row, step) in steps.iter().enumerate() {
            let y = y + 26 + row as i32 * LINE_HEIGHT;
            let failed = step.mark == "error";
            let mark = lang::step(lang, &step.mark);
            let text = lang::step(lang, &step.text);
            if failed {
                label(x, y + 1, mark.as_str(), bright, widgets::DANGER, CAPTION_PX);
            } else {
                label(x, y, mark.as_str(), muted, ground, BODY_PX);
            }
            let news = failed || row + 1 == steps.len();
            let ink = if news { bright } else { muted };
            label(x + 72, y, text.as_str(), ink, ground, BODY_PX);
        }
        if steps.iter().any(|step| step.mark == "error") {
            let place = rect(frame.right().0 - 14 - 96, frame.origin.y.0 + 8, 96, 24);
            widgets::ToolbarButton::new(texts(lang).retry, widgets::State::Normal, true)
                .paint(canvas, place);
        }
    }

    /// Over the home screen and below a program, the panel has to say exactly
    /// what the serial port did.
    #[test]
    fn the_panel_says_what_the_kernel_told() {
        let log = |lines: &[&str]| -> Vec<String> {
            let mut log = vec!["pci: 4 devices found".to_string()];
            log.extend(lines.iter().map(|line| format!("step: {line}\r")));
            log
        };
        let sent = [
            "[en curso] Comprobando la cuenta...",
            "[listo] Cuenta verificada",
            "[en curso] Enviando la lista de dispositivos sin driver...",
            "[listo] Lista enviada (3 dispositivos)",
        ];
        let mut refused = sent.to_vec();
        refused.extend([
            "[en curso] Comprobando la firma...",
            "[error] Rechazado: Audio, la firma no es valida",
            "[en curso] Esperando al servicio, nuevo intento en 60 s",
        ]);
        let logs = [
            steps(&log(&[])),
            steps(&log(&sent[..1])),
            steps(&log(&sent)),
            steps(&log(&refused[..6])),
            steps(&log(&refused)),
        ];
        assert_eq!(logs.each_ref().map(Vec::len), [0, 1, 4, 6, 6]);
        assert_eq!((&*logs[1][0].mark, &*logs[2][0].mark), ("en curso", ""));
        for tabs in [vec![], vec!["Testapp"]] {
            let shown = Shown {
                active: (!tabs.is_empty()).then_some(0),
                tabs,
                ..Shown::default()
            };
            for (on_screen, painted) in logs.iter().enumerate() {
                let frame = paint_with(&shown, painted);
                for (told, steps) in logs.iter().enumerate() {
                    let verdict = shown.check(&view_with(&frame, steps));
                    assert_eq!(
                        verdict.is_ok(),
                        on_screen == told,
                        "{on_screen} as {told}: {verdict:?}"
                    );
                }
                let right = view_with(&frame, painted);
                for (x, y, _) in shown.band(&right) {
                    let mut frame = frame.clone();
                    frame[y as usize * W + x as usize] ^= 1;
                    assert!(
                        shown.check(&view_with(&frame, painted)).is_err(),
                        "({x},{y})"
                    );
                }
            }
        }
        // Only the seconds of the wait may be others.
        let shown = Shown::default();
        let mut later = logs[4].clone();
        later[5].text = "Esperando al servicio, nuevo intento en 7 s".into();
        assert!(
            shown
                .check(&view_with(&paint_with(&shown, &later), &logs[4]))
                .is_ok()
        );
        later[4].text.push('.');
        assert!(
            shown
                .check(&view_with(&paint_with(&shown, &later), &logs[4]))
                .is_err()
        );
    }

    /// Every state is accepted when it is on the screen, refused when any other
    /// one is, and refused when any single pixel it is held to is off.
    #[test]
    fn the_states_are_told_apart_and_every_pixel_counts() {
        const BOTH: [&str; 2] = ["Drivers", "Testapp"];
        let shown = |tabs: &[&'static str], active, hover| Shown {
            tabs: tabs.to_vec(),
            active,
            hover,
            ..Shown::default()
        };
        let many: Vec<&'static str> = (10..50).map(|n| &*format!("T{n}").leak()).collect();
        let menu = |state: Shown, selected| Shown {
            menu: Some(OpenMenu {
                rows: BOTH.to_vec(),
                selected,
            }),
            ..state
        };
        let states = [
            shown(&[], None, None),
            shown(&[], None, Some(Hit::Plus)),
            shown(&[], None, Some(Hit::System)),
            Shown {
                menu: Some(OpenMenu {
                    rows: Vec::new(),
                    selected: 0,
                }),
                ..Shown::default()
            },
            menu(shown(&[], None, Some(Hit::Plus)), 0),
            menu(shown(&[], None, None), 1),
            shown(&BOTH[..1], Some(0), None),
            shown(&BOTH[1..], Some(0), None),
            shown(&BOTH, Some(0), None),
            shown(&BOTH, Some(1), None),
            shown(&[BOTH[1], BOTH[0]], Some(0), None),
            shown(&[BOTH[1], BOTH[0]], Some(1), None),
            shown(&BOTH, Some(1), Some(Hit::Tab(0))),
            shown(&BOTH, Some(1), Some(Hit::Close(0))),
            shown(&BOTH, Some(1), Some(Hit::Close(1))),
            menu(shown(&BOTH[..1], Some(0), None), 1),
            shown(&many, Some(0), None),
            shown(&many, Some(12), None),
            shown(&many, Some(12), Some(Hit::Page(7))),
            shown(&many, Some(39), None),
            Shown {
                lang: Lang::French,
                ..shown(&[], None, None)
            },
            Shown {
                lang: Lang::Spanish,
                ..shown(&BOTH, Some(0), None)
            },
            Shown {
                notice: Some("Testapp failed and was closed."),
                ..shown(&BOTH[..1], Some(0), None)
            },
        ];
        let frames: Vec<_> = states.iter().map(paint).collect();
        for (on_screen, frame) in frames.iter().enumerate() {
            let view = view(frame);
            for (wanted, state) in states.iter().enumerate() {
                let verdict = state.check(&view);
                assert_eq!(
                    verdict.is_ok(),
                    on_screen == wanted,
                    "{on_screen} as {wanted}: {verdict:?}"
                );
            }
        }
        for at in [0, 5, 13] {
            for (x, y, _) in states[at].probes(W as i32) {
                let mut frame = frames[at].clone();
                frame[y as usize * W + x as usize] ^= 1;
                let error = states[at].check(&view(&frame)).expect_err("one pixel off");
                assert!(error.contains(&format!("({x},{y})")), "{error}");
            }
        }
    }

    #[test]
    fn a_text_is_exact_to_its_end() {
        let line = |text| Line {
            x: 30,
            y: 40,
            text,
            ink: INK,
            ground: CONTENT_BG,
            size: BODY_PX,
        };
        let draw = |text| {
            let mut words = vec![CONTENT_BG; W * H];
            for (x, y, word) in line(text).pixels() {
                words[y as usize * W + x as usize] = word;
            }
            view(&words)
        };
        let shown = draw("one-reemplazo user editor");
        assert!(shown.text(line("one-reemplazo user editor")).is_ok());
        for wrong in ["one-reemplazo user edito", "reemplazo user editor", "", "x"] {
            assert!(shown.text(line(wrong)).is_err(), "{wrong:?}");
        }
        // Fewer colours: near is enough, another text is not.
        let mut coarse = shown;
        coarse.tolerance = 8;
        assert!(coarse.text(line("one-reemplazo user editor")).is_ok());
        assert!(coarse.text(line("one-reemplazo user edito")).is_err());
    }

    /// Forty-eight tabs on the lanes' screen: the middle one is the last of its
    /// page, so the Tab key brings the next page under a pointer that stays.
    #[test]
    fn the_tab_key_changes_what_is_under_the_pointer_when_the_page_turns() {
        const WIDTH: i32 = 1280;
        let mut shown = Shown {
            tabs: vec!["T"; 48],
            active: Some(23),
            hover: Some(Hit::Tab(23)),
            ..Shown::default()
        };
        let pointer = shown.target(WIDTH, Hit::Tab(23));
        shown.next_tab(WIDTH, pointer);
        assert_eq!(shown.active, Some(24));
        assert_eq!(shown.hover, Some(Hit::Tab(31)));
        // On the same page nothing moves under it.
        shown.next_tab(WIDTH, pointer);
        assert_eq!(shown.active, Some(25));
        assert_eq!(shown.hover, Some(Hit::Tab(31)));
    }

    #[test]
    fn a_moved_tab_takes_its_title_along_and_the_active_one_stays() {
        let mut shown = Shown {
            tabs: vec!["A", "B", "C"],
            active: Some(0),
            ..Shown::default()
        };
        shown.move_tab(0, 2);
        assert_eq!(
            (&shown.tabs[..], shown.active),
            (&["B", "C", "A"][..], Some(2))
        );
        shown.move_tab(1, 0);
        assert_eq!(
            (&shown.tabs[..], shown.active),
            (&["C", "B", "A"][..], Some(2))
        );
    }

    #[test]
    fn the_framebuffer_gate_refuses_every_undersized_geometry() {
        // The floor is the kernel's compositor's: 864x600.
        for (width, height, fits) in [
            (863, 600, false),
            (864, 599, false),
            (864, 596, false),
            (640, 480, false),
            (864, 600, true),
        ] {
            let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
            bytes.resize(bytes.len() + width * height * 3, 0);
            let frame = wmtest::Ppm::parse(&bytes).expect("a valid frame");
            let verdict = require_window_framebuffer(&frame);
            assert_eq!(verdict.is_ok(), fits, "{width}x{height}: {verdict:?}");
            if let Err(error) = verdict {
                assert!(error.contains("too small") && error.contains("864x600"));
            }
        }
    }
}
