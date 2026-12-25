//! What the desktop must show, read from the panel: the strip, the toolbar, the
//! menu, the home screen and the two programs of the test images.
//!
//! The rectangles are the shipped ones (`user_gpui::tab_strip`); the colours,
//! the texts and where each one goes are written here. A text counts only when
//! every pixel of its box is what the shipped font draws there.

use super::*;
use user_gpui::text::{BODY_PX, CAPTION_PX, LINE_HEIGHT, TITLE_PX};
use user_gpui::{AaFont, Canvas, Point, Rgba, Size, px, widgets};

/// Chrome dimensions. Written out here, and tied to `user_gpui::tab_strip` by a
/// host test, so a change of the shipped geometry has to be acknowledged.
const TAB_STRIP_HEIGHT: i32 = 40;
const TOOLBAR_HEIGHT: i32 = 30;
pub(super) const CHROME_HEIGHT: i32 = TAB_STRIP_HEIGHT + TOOLBAR_HEIGHT; // 70
pub(super) const CONTENT_MARGIN: i32 = 4;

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

const HOME_TITLE: &str = "No hay ningún programa abierto";
const HOME_HELP: &str = "Haz clic en + para ver los programas, o pulsa del 1 al 9 para abrir uno.";
const TAB_HINT: &str = "Tab: pestaña siguiente";
const OPEN: &str = "abierto";

/// A frame of the panel. On a screen with fewer colours each channel may be
/// `tolerance` off.
pub(super) struct View {
    pub(super) frame: wmtest::Ppm,
    pub(super) tolerance: u32,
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
        let (left, top, width, height) = self.area();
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
}

impl Shown {
    pub(super) fn layout(&self, width: i32) -> Layout {
        Layout::new(width, self.tabs.len())
    }

    pub(super) fn menu_place(&self, width: i32) -> Option<Menu> {
        let menu = self.menu.as_ref()?;
        Some(Menu::new(width, &self.layout(width), menu.rows.len()))
    }

    /// A point that hits `target`, away from the glyphs.
    pub(super) fn target(&self, width: i32, target: Hit) -> (i32, i32) {
        let layout = self.layout(width);
        match target {
            Hit::Tab(index) => (layout.tabs()[index].frame.origin.x.0 + 100, 20),
            Hit::Close(index) => {
                let close = layout.tabs()[index].close.origin;
                (close.x.0 + 14, close.y.0 + 14)
            }
            Hit::Plus => (layout.plus.origin.x.0 + 22, layout.plus.origin.y.0 + 22),
        }
    }

    /// Every pixel the strip, the toolbar, the content frame and the menu are
    /// held to. All of them keep clear of glyphs and of the 12x18 cursor at the
    /// points [`Shown::target`] returns.
    pub(super) fn probes(&self, width: i32) -> Vec<(i32, i32, u32)> {
        let layout = self.layout(width);
        let base = TAB_STRIP_HEIGHT - 1;
        let mut probes = Vec::new();
        for (index, slot) in layout.tabs().iter().enumerate() {
            let active = Some(index) == self.active;
            let on_close = self.hover == Some(Hit::Close(index));
            let body = self.tab_ground(index);
            let (left, right) = (slot.frame.origin.x.0, slot.frame.right().0);
            probes.push((left + 150, 8, body));
            // The row above the toolbar: only the active tab reaches it.
            probes.push((
                left + 150,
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
        probes.extend([
            (plus_x + 14, plus_y + 2, plus_bg),
            (plus_x + 14, plus_y + 14, plus_ink),
            (plus_x + 14, plus_y + 7, plus_ink),
            (plus_x + 7, plus_y + 14, plus_ink),
            (plus_x + 13, plus_y + 13, plus_bg),
            // No tab and no second plus after the plus.
            (plus_x + 60, 20, STRIP_BG),
            (width - 3, 20, STRIP_BG),
        ]);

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

    fn tab_ground(&self, index: usize) -> u32 {
        if Some(index) == self.active {
            STRIP_ACTIVE
        } else if matches!(self.hover, Some(Hit::Tab(i) | Hit::Close(i)) if i == index) {
            STRIP_HOVER
        } else {
            STRIP_BG
        }
    }

    fn texts(&self, (width, height): (i32, i32)) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (index, slot) in self.layout(width).tabs().iter().enumerate() {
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
            let x = width - 21 - measure(TAB_HINT, CAPTION_PX);
            lines.push(toolbar(x, TAB_HINT, INK_MUTED));
        }
        if self.tabs.is_empty() {
            let panel_h = height - CHROME_HEIGHT - CONTENT_MARGIN;
            let middle = CHROME_HEIGHT + panel_h / 2;
            for (y, text, ink, size) in [
                (middle - 2 * LINE_HEIGHT, HOME_TITLE, INK, TITLE_PX),
                (middle, HOME_HELP, INK_MUTED, BODY_PX),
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
                    x: row.right().0 - 11 - measure(OPEN, CAPTION_PX),
                    y: centred(CAPTION_PX, middle),
                    text: if self.tabs.contains(name) { OPEN } else { "" },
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
        view.check(&self.probes(view.size().0))
    }

    /// The panel shows exactly this.
    pub(super) fn check(&self, view: &View) -> Result<(), String> {
        self.check_shapes(view)
            .and_then(|()| {
                self.texts(view.size())
                    .into_iter()
                    .try_for_each(|line| view.text(line))
            })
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

/// TESTAPP with this first line of `/NOTES.TXT`, and `status` when it matters.
pub(super) fn testapp(view: &View, notes: &str, status: Option<&str>) -> Result<(), String> {
    let row = |row: i32| widgets::PAD + row * LINE_HEIGHT;
    let line =
        |at, text, ink, size| view.text(inside(widgets::PAD, row(at), text, ink, CONTENT_BG, size));
    line(0, "Test program", INK, TITLE_PX)?;
    line(2, notes, INK, BODY_PX)?;
    status.map_or(Ok(()), |status| line(4, status, INK_MUTED, BODY_PX))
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
    let content_h = view.size().1 - CHROME_HEIGHT - CONTENT_MARGIN;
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
        let mut bytes = format!("P6\n{W} {H}\n255\n").into_bytes();
        for word in words {
            bytes.extend(&word.to_be_bytes()[1..]);
        }
        View {
            frame: wmtest::Ppm::parse(&bytes).expect("a valid frame"),
            tolerance: 0,
        }
    }

    /// The state as the shipped painters draw it, like `user/desktop`'s view.
    fn paint(shown: &Shown) -> Vec<u32> {
        let size = Size {
            width: px(W as i32),
            height: px(H as i32),
        };
        let tab = |title| Tab {
            title,
            icon: TabIcon::Program,
        };
        let tabs: Vec<_> = shown.tabs.iter().map(|title| tab(title)).collect();
        let mut words = vec![0u32; W * H];
        let mut canvas = Canvas::new(&mut words, size);
        let layout = shown.layout(W as i32);
        let open = shown.menu.is_some();
        tab_strip::paint(&mut canvas, &layout, &tabs, shown.active, shown.hover, open);
        let name = shown.active.map_or("", |index| shown.tabs[index]);
        let hint = if tabs.len() > 1 { TAB_HINT } else { "" };
        tab_strip::paint_toolbar(&mut canvas, "", shown.notice.unwrap_or(name), hint);
        let panel = tab_strip::content(size);
        canvas.fill_rect(panel, widgets::SUNKEN);
        if tabs.is_empty() {
            let middle = panel.origin.y.0 + panel.size.height.0 / 2;
            for (y, text, ink, px_size) in [
                (
                    middle - 2 * LINE_HEIGHT,
                    HOME_TITLE,
                    widgets::TEXT,
                    TITLE_PX,
                ),
                (middle, HOME_HELP, widgets::MUTED, BODY_PX),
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
        if let (Some(menu), Some(place)) = (&shown.menu, shown.menu_place(W as i32)) {
            tab_strip::paint_menu_panel(&mut canvas, &place);
            let entries: Vec<_> = menu
                .rows
                .iter()
                .map(|name| MenuEntry {
                    tab: tab(name),
                    state: if shown.tabs.contains(name) { OPEN } else { "" },
                })
                .collect();
            tab_strip::paint_menu_rows(&mut canvas, &place, &entries, menu.selected);
        }
        words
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
            menu(shown(&[], None, Some(Hit::Plus)), 0),
            menu(shown(&[], None, None), 1),
            shown(&BOTH[..1], Some(0), None),
            shown(&BOTH[1..], Some(0), None),
            shown(&BOTH, Some(0), None),
            shown(&BOTH, Some(1), None),
            shown(&BOTH, Some(1), Some(Hit::Tab(0))),
            shown(&BOTH, Some(1), Some(Hit::Close(0))),
            shown(&BOTH, Some(1), Some(Hit::Close(1))),
            menu(shown(&BOTH[..1], Some(0), None), 1),
            Shown {
                notice: Some("Testapp ha fallado y se ha cerrado."),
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
        for at in [0, 3, 11] {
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
