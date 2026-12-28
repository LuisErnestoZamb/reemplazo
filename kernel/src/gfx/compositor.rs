//! Fixed-capacity kernel window compositor.
//!
//! The compositor owns both the RAM surface and the bounded framebuffer view.
//! Every frame is rebuilt in RAM in back-to-front window order, then the mouse
//! cursor is drawn last. Only after that complete image exists is it copied to
//! the hardware, so an old cursor can never survive as a ghost.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::fb::{Framebuffer, PixelFormat};
use crate::keyboard::Key;
use crate::mouse::{MouseButtons, MouseEvent};

use mmpolicy::{
    DamageRect, DamageTracker, client_frame_fits, client_frame_for_title, min_window_frame,
    retire_window_generation, title_fits, title_is_printable_ascii, window_generation_is_usable,
    window_id_decode, window_id_encode,
};

use super::font::{AaFont, BitmapFont, Scale, TextStyle, psf_probe_font};
use super::input::Event;
use super::surface::{Color, Rect, Surface};

pub const MAX_WINDOWS: usize = mmpolicy::MAX_WINDOWS;
pub const BACK_BUFFER_WIDTH: usize = 1280;
const TITLE_HEIGHT: u32 = mmpolicy::WINDOW_TITLE_HEIGHT;
const TERMINAL_COLS: usize = 56;
const TERMINAL_ROWS: usize = 14;
const TITLE_CAP: usize = mmpolicy::WINDOW_TITLE_CAP;

// The palette is the theme's (`mmpolicy::theme`, packet 50 increment 2): the
// compositor names roles, never literals, so the kernel chrome and the ring-3
// apps cannot drift apart again. The words are unchanged, which is why the
// `wmtest` pixel probes keep their meaning.
const DESKTOP: Color = mmpolicy::theme::DESKTOP;
const DESKTOP_RUN: Color = mmpolicy::theme::DESKTOP_RUN;
const BORDER_COLOR: Color = mmpolicy::theme::BORDER;
const TITLE_ACTIVE: Color = mmpolicy::theme::ACCENT;
const TITLE_INACTIVE: Color = mmpolicy::theme::ACCENT_IDLE;
const TITLE_TEXT: Color = mmpolicy::theme::TEXT;
const TERMINAL_BG: Color = mmpolicy::theme::SURFACE_SUNKEN;
const TERMINAL_FG: Color = mmpolicy::theme::TERMINAL_TEXT;
const INFO_BG: Color = mmpolicy::theme::NOTE_BG;
const INFO_FG: Color = mmpolicy::theme::TEXT_INVERSE;
const CURSOR_BLACK: Color = mmpolicy::theme::CURSOR_OUTLINE;
const CURSOR_WHITE: Color = mmpolicy::theme::CURSOR_FILL;
/// Title text size and inset come from the theme's type scale.
const TITLE_TEXT_SIZE: u8 = mmpolicy::theme::TITLE_TEXT_SIZE;
const TITLE_TEXT_INSET: i32 = mmpolicy::theme::TITLE_TEXT_INSET as i32;
/// Pointer bitmap geometry: twelve columns by eighteen rows (the masks in
/// [`Compositor::draw_cursor`]).
const CURSOR_W: u32 = 12;
const CURSOR_H: u32 = 18;
const CURSOR_PIXELS: usize = (CURSOR_W * CURSOR_H) as usize;

/// The scene pixels **under** the pointer, saved so a pointer-only present can
/// put them back instead of re-compositing the whole frame (D-53).
///
/// The D-53 fan finding: every pointer report called `present()`, which
/// re-rendered the 1280×800 scene and full-flushed it — roughly 8 MiB of pixel
/// traffic per report, and the geyser trackpad reports at ~200 Hz. With the
/// backdrop the same report costs one 12×18 restore, one 12×18 capture, and a
/// flush of the old ∪ new cursor rows.
struct CursorBackdrop {
    pixels: [Color; CURSOR_PIXELS],
    /// The clipped rectangle `pixels` belongs to (`w × h` of the 12×18 grid).
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// False until the first full render has captured a scene to restore.
    valid: bool,
    /// The clipped rectangle the pointer is **currently drawn** at in the
    /// surface. A partial present is legal only while this equals the
    /// backdrop's own rectangle: that is the proof the erase covers every
    /// pointer pixel before the new backdrop is captured. If the two ever
    /// diverge (a draw without its capture, a capture that raced the draw),
    /// the erase cannot be trusted and the caller degrades to `present()`
    /// (D-54: a stale backdrop is exactly a trailing pointer).
    drawn: Option<(u32, u32, u32, u32)>,
}

impl CursorBackdrop {
    const fn new() -> Self {
        Self {
            pixels: [0; CURSOR_PIXELS],
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            valid: false,
            drawn: None,
        }
    }

    /// The backdrop's own rectangle — the region the next erase repaints.
    const fn rect(&self) -> (u32, u32, u32, u32) {
        (self.x, self.y, self.w, self.h)
    }

    /// Does the pointer's drawn footprint coincide with the saved backdrop?
    fn erase_matches_draw(&self) -> bool {
        self.valid && self.drawn == Some(self.rect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositorError {
    NoFramebuffer,
    UnsupportedGeometry,
    BackBufferUnavailable,
    UnsupportedFormat,
    SurfaceMismatch,
    TooManyWindows,
    DuplicateWindowId,
    InvalidWindowGeometry,
    InvalidWindowTitle,
    InvalidWindowId,
    WindowGenerationExhausted,
    UserBlitFailed,
    FlushShortWrite,
}

/// A small real terminal-like client. It accepts only decoded keyboard input;
/// there is no script injecting characters or pointer motion into it.
#[derive(Clone, Copy)]
pub struct Terminal {
    lines: [[u8; TERMINAL_COLS]; TERMINAL_ROWS],
    lengths: [u8; TERMINAL_ROWS],
    row: usize,
    col: usize,
}

impl Terminal {
    pub const fn new() -> Self {
        Self {
            lines: [[b' '; TERMINAL_COLS]; TERMINAL_ROWS],
            lengths: [0; TERMINAL_ROWS],
            row: 0,
            col: 0,
        }
    }

    pub fn write_str(&mut self, text: &str) {
        // Initial content is bounded like interactive input. `write_str` is
        // also useful to future kernel clients without introducing the heap.
        for &byte in text.as_bytes().iter().take(TERMINAL_COLS * TERMINAL_ROWS) {
            match byte {
                b'\n' => self.newline(),
                0x20..=0x7E => self.put(byte),
                _ => self.put(b'?'),
            }
        }
    }

    fn put(&mut self, byte: u8) {
        if self.col == TERMINAL_COLS {
            self.newline();
        }
        self.lines[self.row][self.col] = byte;
        self.col += 1;
        self.lengths[self.row] = self.col as u8;
    }

    fn newline(&mut self) {
        if self.row + 1 < TERMINAL_ROWS {
            self.row += 1;
        } else {
            for row in 1..TERMINAL_ROWS {
                self.lines[row - 1] = self.lines[row];
                self.lengths[row - 1] = self.lengths[row];
            }
            self.lines[TERMINAL_ROWS - 1] = [b' '; TERMINAL_COLS];
            self.lengths[TERMINAL_ROWS - 1] = 0;
        }
        self.col = 0;
        self.lengths[self.row] = 0;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = usize::from(self.lengths[self.row]).min(TERMINAL_COLS);
        } else {
            return;
        }
        // Moving back to a completely full wrapped row still deletes its last
        // cell; do not require a second Backspace just to enter the row.
        if self.col == TERMINAL_COLS {
            self.col -= 1;
        }
        self.lines[self.row][self.col] = b' ';
        self.lengths[self.row] = self.col as u8;
    }

    /// Apply one real decoded key. Returns whether visible state changed.
    pub fn handle_key(&mut self, key: Key) -> bool {
        match key {
            Key::Char(c) if c.is_ascii() && !c.is_ascii_control() => {
                self.put(c as u8);
                true
            }
            Key::Enter => {
                self.newline();
                true
            }
            Key::Backspace => {
                self.backspace();
                true
            }
            Key::Tab => {
                for _ in 0..4 {
                    self.put(b' ');
                }
                true
            }
            _ => false,
        }
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

/// A ring-3 window's identity and dimensions. The compositor stores no frame
/// address: the surface registry remains the sole owner and sole freer of the
/// frames, and the installed resolver looks the handle up on every present.
#[derive(Clone, Copy)]
pub struct UserSurface {
    /// Opaque generation-checked surface-registry handle, never a user pointer.
    pub handle: i64,
    /// Process that owns the surface. Ownership/liveness checks stay in userland.
    pub owner: u32,
    /// Surface width, exactly equal to the window client rect's width.
    pub width: u64,
    /// Surface height, exactly equal to the window client rect's height.
    pub height: u64,
}

// UAL-5 R11: the new carrier is bounded and contains no inline frame storage.
const _: [(); 32] = [(); core::mem::size_of::<UserSurface>()];

/// Resolve user pixels into the clipped client rectangle of `dst`.
///
/// This is the compositor's only user-pixel dependency. It is a plain function
/// pointer so `gfx` never imports `userland`: B2 installs the registry-backed
/// resolver from the userland side. `false` means unavailable/stale pixels and
/// makes the complete present fail without touching the hardware framebuffer.
pub type UserBlit = for<'a> fn(
    handle: i64,
    owner: u32,
    dst: &mut Surface<'a>,
    x: i32,
    y: i32,
    width: usize,
    height: usize,
) -> bool;

// Deliberately inline: fixed-capacity window storage must not allocate. The
// enum is large because the terminal owns its complete bounded scrollback.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy)]
pub enum Client {
    Terminal(Terminal),
    Info,
    /// A ring-3 window carrying only an opaque surface handle and metadata.
    User(UserSurface),
}

/// One owned window. Its title and all client storage are inline and bounded.
#[derive(Clone, Copy)]
pub struct Window {
    pub id: u64,
    /// Outer frame, including title bar and border, in desktop coordinates.
    pub frame: Rect,
    pub client: Client,
    title: [u8; TITLE_CAP],
    title_len: usize,
}

impl Window {
    pub fn new(id: u64, frame: Rect, title: &str, client: Client) -> Self {
        let mut stored_title = [b' '; TITLE_CAP];
        let mut title_len = 0;
        for &byte in title.as_bytes().iter().take(TITLE_CAP) {
            stored_title[title_len] = if byte.is_ascii() && !byte.is_ascii_control() {
                byte
            } else {
                b'?'
            };
            title_len += 1;
        }
        Self {
            id,
            frame,
            client,
            title: stored_title,
            title_len,
        }
    }

    pub fn title(&self) -> &str {
        // Construction accepts ASCII bytes only and substitutes every other
        // byte, so this cannot fail. Avoid a panic even if that changes later.
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("window")
    }

    /// Title bar height, accounting for empty title (chromeless) windows.
    /// An empty title (title_len == 0) means no title bar: the window is
    /// chromeless, without a border either. A non-empty title has a 22px title bar.
    pub fn title_height(&self) -> u32 {
        if self.title_len == 0 { 0 } else { TITLE_HEIGHT }
    }

    fn border(&self) -> u32 {
        mmpolicy::window_border(self.title_len)
    }

    pub fn title_rect(&self) -> Rect {
        let inner = self.frame.inset(self.border());
        let title_h = self.title_height().min(inner.h);
        Rect::new(inner.x, inner.y, inner.w, title_h)
    }

    pub fn client_rect(&self) -> Rect {
        let inner = self.frame.inset(self.border());
        let title = self.title_height().min(inner.h);
        Rect::new(
            inner.x,
            inner.y.saturating_add(title as i32),
            inner.w,
            inner.h - title,
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    window: usize,
    grab_x: i32,
    grab_y: i32,
}

/// Where a program's pointer is: `x` in the upper half, `y` in the lower one.
/// Not in the [`Compositor`], because the timer tick moves the pointer also
/// while a system call holds that to draw a scene.
static POINTER: AtomicU64 = AtomicU64::new(0);
/// The compositor has not drawn it there yet.
static POINTER_MOVED: AtomicBool = AtomicBool::new(false);

fn pointer() -> (i32, i32) {
    let packed = POINTER.load(Ordering::Relaxed);
    ((packed >> 32) as i32, packed as i32)
}

fn set_pointer(x: i32, y: i32) {
    let packed = u64::from(x as u32) << 32 | u64::from(y as u32);
    POINTER.store(packed, Ordering::Relaxed);
}

/// Apply a relative pointer motion with **no** focus, raise or drag
/// side effects (F1.5 §7 answer 2: motion + buttons only). Called by the
/// ring-3 event pump for every mouse record; the button bits travel in
/// the record itself, and click-to-focus stays deferred behind the
/// post-60 ABI block (D-40 §6). Clamps to the framebuffer; a zero delta or a
/// move clamped back to the same cell is a no-op (a button-only report must
/// not force a flush).
///
/// Returns `true` when the position really changed, so the caller knows a
/// [`Compositor::present_cursor`] is needed (D-53: the pump flushes the pointer
/// instead of the shell re-presenting the whole scene per report).
pub fn pointer_move(dx: i32, dy: i32) -> bool {
    let Some(screen) = crate::fb::framebuffer() else {
        return false;
    };
    let screen = screen.info();
    let previous = pointer();
    // Both axes clamp into the rows the compositor **owns and flushes**:
    // the mirrored console band (`0..console_band_rows`) is painted by the
    // text mirror and deliberately skipped by every flush, so a pointer
    // there could be drawn and restored in the shadow surface but never on
    // screen (D-54).
    let x = mmpolicy::clamp_cursor_x(previous.0.saturating_add(dx), screen.width as u32);
    let y = mmpolicy::clamp_cursor_y(
        previous.1.saturating_add(dy),
        crate::fb::console_band_rows(),
        screen.height as u32,
    );
    if (dx, dy) == (0, 0) || previous == (x, y) {
        return false;
    }
    set_pointer(x, y);
    POINTER_MOVED.store(true, Ordering::Relaxed);
    true
}

/// The complete WM state. Window slots never move, so focus/drag indices stay
/// valid while the separate bottom-to-top `order` array is rearranged.
pub struct Compositor {
    framebuffer: Framebuffer,
    surface: Surface<'static>,
    windows: [Option<Window>; MAX_WINDOWS],
    order: [u8; MAX_WINDOWS],
    order_len: usize,
    focused: Option<usize>,
    dragging: Option<Drag>,
    cursor_x: i32,
    cursor_y: i32,
    buttons: MouseButtons,
    dirty: bool,
    /// Next id generation for each fixed slot; kernel clients never use it.
    generations: [u64; MAX_WINDOWS],
    user_blit: Option<UserBlit>,
    /// Sticky for one render. `flush_full` checks it before the first MMIO write.
    user_blit_failed: bool,
    /// Damage tracker for partial flushes (D-44).
    damage: DamageTracker,
    /// Set by `mark_full_damage`: the next flush must repaint everything,
    /// regardless of what the bounded tracker captured (fail-closed: an
    /// overflowing tracker must degrade to a full flush, never to a
    /// partially-painted screen).
    full_damage: bool,
    /// Scene pixels under the pointer (D-53's cursor-only present).
    cursor_bg: CursorBackdrop,
    /// A pointer move is pending since the last present. Kept apart from
    /// `dirty` so `present_cursor` can prove that **nothing but the pointer**
    /// changed — with any scene change it degrades to a full present instead
    /// of silently dropping that change.
    cursor_moved: bool,
    /// The antialiased title font (packet 50 §2). `None` means the compiled-in
    /// subset failed to parse; titles then fall back to the 8x8 bitmap font
    /// and `install_compositor` has already printed `TITLE_FONT_FAIL`.
    title_font: Option<AaFont>,
}

impl Compositor {
    pub fn new(
        framebuffer: Framebuffer,
        surface: Surface<'static>,
    ) -> Result<Self, CompositorError> {
        let info = framebuffer.info();
        if info.format != PixelFormat::DirectRgb32 {
            return Err(CompositorError::UnsupportedFormat);
        }
        if info.width != surface.width() || info.height != surface.height() {
            return Err(CompositorError::SurfaceMismatch);
        }
        // The chrome title font is compiled in (no disk in the boot smoke).
        // A broken asset is loud and fails soft to the bitmap font.
        let title_font = AaFont::embedded();
        match &title_font {
            Some(font) => serial_println!(
                "TITLE_FONT_OK px={} upem={}",
                TITLE_TEXT_SIZE,
                font.units_per_em()
            ),
            None => serial_println!("TITLE_FONT_FAIL"),
        }
        let cursor_x = (info.width / 2) as i32;
        // The initial position must also respect the console band: rows above
        // it are never flushed by the compositor (D-54).
        let cursor_y = mmpolicy::clamp_cursor_y(
            (info.height / 2) as i32,
            crate::fb::console_band_rows(),
            info.height as u32,
        );
        set_pointer(cursor_x, cursor_y);
        Ok(Self {
            framebuffer,
            surface,
            windows: [None; MAX_WINDOWS],
            order: [u8::MAX; MAX_WINDOWS],
            order_len: 0,
            focused: None,
            dragging: None,
            cursor_x,
            cursor_y,
            buttons: MouseButtons::empty(),
            dirty: true,
            generations: [1; MAX_WINDOWS],
            user_blit: None,
            user_blit_failed: false,
            damage: DamageTracker::new(),
            full_damage: false,
            cursor_bg: CursorBackdrop::new(),
            cursor_moved: false,
            title_font,
        })
    }

    /// Install the two real, overlapping proof clients. No synthetic input is
    /// generated: the initial cursor position and initial z-order are just the
    /// WM's initial state, not mouse events.
    pub fn seed_proof_windows(&mut self) -> Result<(), CompositorError> {
        let notes = Window::new(
            1,
            Rect::new(360, 250, 420, 240),
            "Window stack / input",
            Client::Info,
        );
        let mut terminal = Terminal::new();
        terminal.write_str("reemplazo kernel WM\n");
        terminal.write_str("Real keyboard: type here\n");
        terminal.write_str("Mouse: click raises; drag titles\n");
        terminal.write_str("Esc returns to the console\n");
        terminal.write_str("> ");
        let terminal = Window::new(
            2,
            Rect::new(70, 70, 540, 320),
            "kernel terminal",
            Client::Terminal(terminal),
        );
        self.add_window(notes)?;
        self.add_window(terminal)?; // top + focused: overlap is visible proof
        Ok(())
    }

    fn add_window(&mut self, window: Window) -> Result<usize, CompositorError> {
        if self.order_len == MAX_WINDOWS {
            return Err(CompositorError::TooManyWindows);
        }
        if self
            .windows
            .iter()
            .flatten()
            .any(|existing| existing.id == window.id)
        {
            return Err(CompositorError::DuplicateWindowId);
        }
        let (min_w, min_h) = min_window_frame(window.title_len);
        if window.frame.w < min_w
            || window.frame.h < min_h
            || window.frame.w as usize > self.surface.width()
            || window.frame.h as usize > self.surface.height()
        {
            return Err(CompositorError::InvalidWindowGeometry);
        }
        let slot = self
            .windows
            .iter()
            .position(Option::is_none)
            .ok_or(CompositorError::TooManyWindows)?;
        self.windows[slot] = Some(window);
        self.order[self.order_len] = slot as u8;
        self.order_len += 1;
        self.focused = Some(slot);
        self.dirty = true;
        Ok(slot)
    }

    /// Install the one pixel resolver shared by all user windows.
    ///
    /// The function pointer is `Copy`; no closure, registry reference or frame
    /// pointer crosses this boundary. Changing it requests one on-demand redraw,
    /// never a redraw loop.
    pub fn set_user_blit(&mut self, blit: UserBlit) {
        self.user_blit = Some(blit);
        self.dirty = true;
    }

    /// Remove the pixel resolver, restoring the no-resolver state. Any user
    /// window still present will fail its next render closed without flushing.
    pub fn clear_user_blit(&mut self) {
        self.user_blit = None;
        self.dirty = true;
    }

    /// Register one user surface as a window without presenting it.
    ///
    /// Every validation precedes every mutation. In particular, a refused
    /// create neither allocates an id nor advances a slot generation.
    pub fn add_user_window(
        &mut self,
        user: UserSurface,
        x: i32,
        y: i32,
        title: &str,
    ) -> Result<u64, CompositorError> {
        if !title_is_printable_ascii(title.as_bytes()) || !title_fits(title.len(), user.width) {
            return Err(CompositorError::InvalidWindowTitle);
        }
        // The geometry must be derived from the SAME title contract as
        // `Window::client_rect` and the `gfx_window` preflight: an empty title
        // is chromeless (no 22px bar), otherwise the frame would grow by the
        // title height here and be refused against the framebuffer even though
        // the caller asked for a borderless window.
        let geometry = client_frame_for_title(x, y, user.width, user.height, title.len())
            .ok_or(CompositorError::InvalidWindowGeometry)?;
        if !client_frame_fits(&geometry, self.surface.width(), self.surface.height()) {
            return Err(CompositorError::InvalidWindowGeometry);
        }
        let slot = self
            .windows
            .iter()
            .position(Option::is_none)
            .ok_or(CompositorError::TooManyWindows)?;
        let generation = self.generations[slot];
        if !window_generation_is_usable(generation) {
            return Err(CompositorError::WindowGenerationExhausted);
        }
        let id = window_id_encode(slot, generation);
        if id == 0 {
            return Err(CompositorError::InvalidWindowId);
        }
        let frame = Rect::new(
            geometry.frame.x,
            geometry.frame.y,
            geometry.frame.w,
            geometry.frame.h,
        );
        let window = Window::new(id, frame, title, Client::User(user));
        let expected_client = Rect::new(
            geometry.client.x,
            geometry.client.y,
            geometry.client.w,
            geometry.client.h,
        );
        if window.client_rect() != expected_client {
            return Err(CompositorError::InvalidWindowGeometry);
        }
        self.add_window(window)?;
        Ok(id)
    }

    /// Remove a live user window and retire its generation. The pixels and
    /// surface handle are deliberately untouched: only the registry can retire
    /// or free the surface itself.
    pub fn remove_user_window(&mut self, id: u64) -> Result<(), CompositorError> {
        let (slot, _) = window_id_decode(id).ok_or(CompositorError::InvalidWindowId)?;
        let window = self
            .window(slot)
            .copied()
            .ok_or(CompositorError::InvalidWindowId)?;
        if window.id != id || !matches!(window.client, Client::User(_)) {
            return Err(CompositorError::InvalidWindowId);
        }
        let position = self.order[..self.order_len]
            .iter()
            .position(|&entry| usize::from(entry) == slot)
            .ok_or(CompositorError::InvalidWindowId)?;

        // All refusal checks are above this commit point.
        for index in position..self.order_len - 1 {
            self.order[index] = self.order[index + 1];
        }
        self.order_len -= 1;
        self.order[self.order_len] = u8::MAX;
        self.windows[slot] = None;
        self.generations[slot] = retire_window_generation(self.generations[slot]);
        if self.focused == Some(slot) {
            self.focused = self.order[..self.order_len]
                .last()
                .map(|&entry| usize::from(entry));
        }
        if self.dragging.is_some_and(|drag| drag.window == slot) {
            self.dragging = None;
        }
        self.dirty = true;
        Ok(())
    }

    /// Render and synchronously flush one complete frame on demand.
    /// Uses damage tracking (D-44) for efficient flushing.
    pub fn present(&mut self) -> Result<(), CompositorError> {
        self.render();
        self.flush()
    }

    /// Flush **only the pointer's own rectangle** after [`Self::pointer_move`]
    /// (D-53). The scene did not change — the pump is the only producer of
    /// pointer motion and it reports that fact through `cursor_moved` — so this
    /// restores the saved backdrop at the old position, damages the old ∪ new
    /// rects, captures the scene under the new position and draws the pointer
    /// there. Any pending scene change (`dirty`, a full-damage request, a
    /// failed user blit) degrades to a full [`Self::present`], so a change can
    /// never be dropped.
    pub fn present_cursor(&mut self) -> Result<(), CompositorError> {
        if !self.only_the_cursor_moved() {
            return self.present();
        }
        self.redraw_cursor()
    }

    /// [`Self::present_cursor`] from the timer tick, which has no time for a
    /// whole scene: `None` when it would take one, and nothing was drawn.
    pub fn present_cursor_now(&mut self) -> Option<Result<(), CompositorError>> {
        (self.damage.is_empty() && self.only_the_cursor_moved()).then(|| self.redraw_cursor())
    }

    fn only_the_cursor_moved(&self) -> bool {
        // The partial path is legal only when the saved backdrop is a clean
        // scene **and** it sits exactly under the pointer (`erase_matches_draw`).
        // Any other pending change — or any divergence between where the
        // pointer is drawn and what the backdrop saved — degrades to a full
        // present, so a scene change can never be dropped and a stale backdrop
        // can never be painted back (D-54's trail).
        !self.dirty
            && !self.full_damage
            && !self.user_blit_failed
            && self.cursor_bg.valid
            && self.cursor_bg.erase_matches_draw()
    }

    fn redraw_cursor(&mut self) -> Result<(), CompositorError> {
        self.follow_pointer();
        let fb_w = self.surface.width() as u32;
        let fb_h = self.surface.height() as u32;
        // 1. Erase first: put the **clean** scene back under the old pointer.
        //    The backdrop was captured before the pointer was drawn there, so
        //    this restores the scene, never the previous pointer.
        let (old_x, old_y, old_w, old_h) = self.cursor_bg.rect();
        self.restore_cursor_backdrop();
        self.cursor_bg.drawn = None;
        let _ = self
            .damage
            .add(DamageRect::new(old_x, old_y, old_w, old_h), fb_w, fb_h);
        // 2. Capture only after the erase, then draw: the saved pixels are the
        //    scene under the new position with no pointer in it.
        if !self.capture_cursor_backdrop() {
            // Outside the framebuffer: no clean backdrop exists, so repaint.
            return self.present();
        }
        self.draw_cursor();
        let remembered = self.damage.add(
            DamageRect::new(
                self.cursor_bg.x,
                self.cursor_bg.y,
                self.cursor_bg.w,
                self.cursor_bg.h,
            ),
            fb_w,
            fb_h,
        );
        if !remembered {
            self.full_damage = true;
        }
        self.cursor_moved = false;
        self.flush()
    }

    /// Save the scene pixels under the pointer. `false` when the pointer's
    /// rectangle lies entirely outside the framebuffer (nothing to save).
    fn capture_cursor_backdrop(&mut self) -> bool {
        let fb_w = self.surface.width() as u32;
        let fb_h = self.surface.height() as u32;
        let Some((x, y, w, h)) = mmpolicy::clipped_cursor_rect(
            self.cursor_x,
            self.cursor_y,
            CURSOR_W,
            CURSOR_H,
            fb_w,
            fb_h,
        ) else {
            self.cursor_bg.valid = false;
            return false;
        };
        for row in 0..h {
            for col in 0..w {
                let color = self
                    .surface
                    .pixel((x + col) as usize, (y + row) as usize)
                    .unwrap_or(DESKTOP);
                self.cursor_bg.pixels[(row * CURSOR_W + col) as usize] = color;
            }
        }
        self.cursor_bg.x = x;
        self.cursor_bg.y = y;
        self.cursor_bg.w = w;
        self.cursor_bg.h = h;
        self.cursor_bg.valid = true;
        true
    }

    /// Write the saved backdrop back into the surface at the saved rectangle.
    fn restore_cursor_backdrop(&mut self) {
        if !self.cursor_bg.valid {
            return;
        }
        let (x, y, w, h) = (
            self.cursor_bg.x,
            self.cursor_bg.y,
            self.cursor_bg.w,
            self.cursor_bg.h,
        );
        for row in 0..h {
            for col in 0..w {
                let color = self.cursor_bg.pixels[(row * CURSOR_W + col) as usize];
                self.surface
                    .put_pixel((x + col) as i32, (y + row) as i32, color);
            }
        }
    }

    /// The windows, the topmost first.
    pub(crate) fn topmost_first(&self) -> impl Iterator<Item = &Window> {
        let order = self.order[..self.order_len].iter().rev();
        order.filter_map(|slot| self.window(usize::from(*slot)))
    }

    pub fn window(&self, slot: usize) -> Option<&Window> {
        self.windows.get(slot)?.as_ref()
    }

    pub fn focused_window(&self) -> Option<usize> {
        self.focused
    }

    pub fn cursor(&self) -> (i32, i32) {
        (self.cursor_x, self.cursor_y)
    }

    /// Take over where [`pointer_move`] has put the pointer meanwhile. Once per
    /// drawing, because the timer tick can move it again in the middle of one.
    fn follow_pointer(&mut self) {
        if POINTER_MOVED.swap(false, Ordering::Relaxed) {
            (self.cursor_x, self.cursor_y) = pointer();
            self.cursor_moved = true;
        }
    }

    fn raise_and_focus(&mut self, slot: usize) {
        let Some(position) = self.order[..self.order_len]
            .iter()
            .position(|&entry| usize::from(entry) == slot)
        else {
            return;
        };
        for index in position..self.order_len - 1 {
            self.order[index] = self.order[index + 1];
        }
        self.order[self.order_len - 1] = slot as u8;
        self.focused = Some(slot);
        self.dirty = true;
    }

    fn topmost_at(&self, x: i32, y: i32) -> Option<usize> {
        for index in (0..self.order_len).rev() {
            let slot = usize::from(self.order[index]);
            if self
                .window(slot)
                .is_some_and(|window| window.frame.contains(x, y))
            {
                return Some(slot);
            }
        }
        None
    }

    fn clamp_frame(frame: Rect, x: i32, y: i32, width: usize, height: usize) -> Rect {
        let max_x = (width as i32 - frame.w as i32).max(0);
        let max_y = (height as i32 - frame.h as i32).max(0);
        Rect::new(x.clamp(0, max_x), y.clamp(0, max_y), frame.w, frame.h)
    }

    fn handle_mouse(&mut self, event: MouseEvent) {
        let old_cursor = (self.cursor_x, self.cursor_y);
        let old_buttons = self.buttons;
        if !event.overflow {
            // Same owned-and-flushed row clamp as `pointer_move` (D-54).
            self.cursor_x = mmpolicy::clamp_cursor_x(
                self.cursor_x.saturating_add(i32::from(event.dx)),
                self.surface.width() as u32,
            );
            self.cursor_y = mmpolicy::clamp_cursor_y(
                self.cursor_y.saturating_add(i32::from(event.dy)),
                crate::fb::console_band_rows(),
                self.surface.height() as u32,
            );
        }
        self.buttons = event.buttons;

        let left_pressed = self.buttons.left() && !old_buttons.left();
        let pressed = left_pressed
            || (self.buttons.right() && !old_buttons.right())
            || (self.buttons.middle() && !old_buttons.middle());
        if pressed {
            if let Some(slot) = self.topmost_at(self.cursor_x, self.cursor_y) {
                self.raise_and_focus(slot);
                if left_pressed
                    && let Some(window) = self.windows[slot]
                    && window.title_rect().contains(self.cursor_x, self.cursor_y)
                {
                    self.dragging = Some(Drag {
                        window: slot,
                        grab_x: self.cursor_x - window.frame.x,
                        grab_y: self.cursor_y - window.frame.y,
                    });
                }
            } else {
                self.focused = None;
                self.dragging = None;
            }
            self.dirty = true;
        }

        if self.buttons.left()
            && let Some(drag) = self.dragging
            && let Some(window) = self.windows[drag.window].as_mut()
        {
            let x = self.cursor_x.saturating_sub(drag.grab_x);
            let y = self.cursor_y.saturating_sub(drag.grab_y);
            window.frame = Self::clamp_frame(
                window.frame,
                x,
                y,
                self.surface.width(),
                self.surface.height(),
            );
            self.dirty = true;
        }
        if !self.buttons.left() {
            self.dragging = None;
        }
        if old_cursor != (self.cursor_x, self.cursor_y) || old_buttons != self.buttons {
            self.dirty = true;
        }
    }

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Key(key) => {
                let Some(slot) = self.focused else {
                    return;
                };
                if let Some(Window {
                    client: Client::Terminal(terminal),
                    ..
                }) = self.windows[slot].as_mut()
                    && terminal.handle_key(key)
                {
                    self.dirty = true;
                }
            }
        }
    }

    pub fn needs_redraw(&self) -> bool {
        // A pointer move is a redraw need too (the kernel WM loop presents on
        // this flag; the ring-3 path flushes through `present_cursor`).
        self.dirty || self.cursor_moved
    }

    /// Mark the entire screen as dirty (called after render when the full
    /// scene is rebuilt). For efficiency, damage tracking is done at row-level.
    pub fn mark_full_damage(&mut self) {
        // The bounded damage tracker cannot represent "everything changed":
        // one rect per row would overflow its 8 slots after the first 8 rows,
        // and the silently-ignored overflow left rows 8.. unpainted (the
        // `wmtest` ReadbackMismatch at (0, 8)). A full-damage request is a
        // FLAG, not tracker content; `flush()` consumes it with a full,
        // band-aware repaint (`flush_full` writes from row 0 when the text
        // mirror is off, so the band is covered in every mirror state).
        self.full_damage = true;
    }

    /// Mark a region as dirty needing repaint. Used by window operations,
    /// cursor movement, and other changes that affect the framebuffer.
    #[allow(dead_code)] // Will be used for window blit damage tracking
    pub fn mark_dirty(&mut self, rect: Rect) {
        // Convert signed rect to unsigned, clamp to bounds
        let fb_w = self.surface.width() as u32;
        let fb_h = self.surface.height() as u32;

        let x = rect.x.max(0) as u32;
        let y = rect.y.max(0) as u32;
        let w = rect.w;
        let h = rect.h;

        if w > 0 && h > 0 {
            let damage = DamageRect::new(x, y, w, h);
            if !self.damage.add(damage, fb_w, fb_h) {
                self.full_damage = true; // no room to remember it
            }
        }
    }

    /// Flush the compositor. Uses damage tracking (D-44): only repaints
    /// dirty rows when the damage is small, full flush when damage exceeds
    /// 50% of screen area or when tracker is full.
    ///
    /// Boot, mode changes, and explicit full-damage requests still get full flush.
    pub fn flush(&mut self) -> Result<(), CompositorError> {
        // Fail closed if a user blit failed during render
        if self.user_blit_failed {
            return Err(CompositorError::UserBlitFailed);
        }

        let fb_w = self.surface.width() as u32;
        let fb_h = self.surface.height() as u32;

        // Determine if we should do a full flush or partial. A full-damage
        // request (the flag) always wins, and the bounded tracker's own
        // threshold guards the overflow it cannot represent.
        let do_full_flush = self.full_damage || self.damage.should_full_flush(fb_w, fb_h);

        if do_full_flush || self.damage.is_empty() {
            // Full flush or no damage: paint everything (band-aware)
            self.flush_full()?;
        } else {
            // Partial flush: only paint dirty rows
            self.flush_dirty()?;
        }

        // Reset damage state after successful flush
        self.damage.clear();
        self.full_damage = false;
        Ok(())
    }

    /// Flush only the damaged rectangles. Video memory is slow to write, so a
    /// pointer move must not cost whole rows.
    fn flush_dirty(&mut self) -> Result<(), CompositorError> {
        // The mirrored text console owns the rows above the band.
        let band_rows = crate::fb::console_band_rows().unwrap_or(0);
        for rect in self.damage.iter() {
            let left = rect.x as usize;
            let right = (left + rect.w as usize).min(self.surface.width());
            let bottom = ((rect.y + rect.h) as usize).min(self.surface.height());
            for y in band_rows.max(rect.y as usize)..bottom {
                crate::power::window();
                let pixels = self
                    .surface
                    .row(y)
                    .and_then(|row| row.get(left..right))
                    .ok_or(CompositorError::FlushShortWrite)?;
                if self.framebuffer.write_row(left, y, pixels) != pixels.len() {
                    return Err(CompositorError::FlushShortWrite);
                }
            }
        }
        Ok(())
    }

    /// Full-scene redraw. Cursor pixels are intentionally the final writes.
    /// After render, the full screen is marked as dirty for the flush.
    pub fn render(&mut self) {
        self.follow_pointer();
        // Failure is per render, not a permanent poison: a later present may
        // succeed after B2's registry again makes the surface available.
        self.user_blit_failed = false;
        self.surface.clear(DESKTOP);
        for y in (0..self.surface.height()).step_by(32) {
            self.surface
                .hline(0, y as i32, self.surface.width() as u32, DESKTOP_RUN);
        }
        // Exercise the validated PSF v2 path and 2x glyph scaling in the same
        // real frame that is read back for WM_OK (the question-mark glyph is
        // non-blank in the built-in PSF probe image).
        if let Some(font) = psf_probe_font() {
            let probe_y = self.surface.height() as i32 - 24;
            font.draw_char(
                &mut self.surface,
                12,
                probe_y,
                '?',
                TextStyle {
                    fg: CURSOR_WHITE,
                    bg: DESKTOP,
                    scale: Scale::X2,
                },
            );
        }
        for index in 0..self.order_len {
            let slot = usize::from(self.order[index]);
            if let Some(window) = self.windows[slot] {
                self.draw_window(&window, self.focused == Some(slot));
            }
        }
        // The cursor is the frame's last write. Capture the scene under it
        // first, so a later pointer-only present restores a clean backdrop
        // instead of the pointer over itself (D-53).
        self.capture_cursor_backdrop();
        self.draw_cursor();
        self.dirty = false;
        self.cursor_moved = false;
        // Mark full damage for the flush - the entire scene below the band was drawn
        self.mark_full_damage();
    }

    fn draw_window(&mut self, window: &Window, focused: bool) {
        self.surface.fill_rect(window.frame, BORDER_COLOR);
        let title = window.title_rect();
        // Skip title bar for empty-title (chromeless) windows
        if title.h > 0 {
            self.surface.fill_rect(
                title,
                if focused {
                    TITLE_ACTIVE
                } else {
                    TITLE_INACTIVE
                },
            );
            // Title text: the scalable antialiased path (packet 50 §2). Only the
            // title switches — the terminal and info clients below, the console
            // band and the PSF probe stay on their bitmap path, whose exact glyph
            // pixels `wmtest` asserts.
            let title_background = if focused {
                TITLE_ACTIVE
            } else {
                TITLE_INACTIVE
            };
            match self.title_font.as_mut() {
                Some(font) => {
                    let px = TITLE_TEXT_SIZE;
                    // Centering the line box is theme policy, not compositor
                    // arithmetic: the host pins assert the same function.
                    let baseline = title.y.saturating_add(mmpolicy::theme::title_baseline(
                        TITLE_HEIGHT,
                        font.ascent(px),
                        font.descent(px),
                    ));
                    font.draw_text(
                        &mut self.surface,
                        title.x.saturating_add(TITLE_TEXT_INSET),
                        baseline,
                        window.title(),
                        px,
                        TITLE_TEXT,
                    );
                }
                None => BitmapFont::Builtin8x8.draw_text(
                    &mut self.surface,
                    title.x.saturating_add(7),
                    title.y.saturating_add(7),
                    window.title(),
                    TextStyle {
                        fg: TITLE_TEXT,
                        bg: title_background,
                        scale: Scale::X1,
                    },
                ),
            }
        }
        let client = window.client_rect();
        match window.client {
            Client::Terminal(terminal) => {
                self.surface.fill_rect(client, TERMINAL_BG);
                for (row, line) in terminal.lines.iter().enumerate() {
                    let len = usize::from(terminal.lengths[row]).min(TERMINAL_COLS);
                    // Every line is ASCII by construction; lossy conversion is
                    // only a defensive fallback and cannot allocate/panic.
                    let text = core::str::from_utf8(&line[..len]).unwrap_or("");
                    BitmapFont::Builtin8x8.draw_text(
                        &mut self.surface,
                        client.x.saturating_add(8),
                        client.y.saturating_add(8).saturating_add((row * 12) as i32),
                        text,
                        TextStyle {
                            fg: TERMINAL_FG,
                            bg: TERMINAL_BG,
                            scale: Scale::X1,
                        },
                    );
                }
            }
            Client::Info => {
                self.surface.fill_rect(client, INFO_BG);
                for (row, text) in [
                    "Fixed-capacity kernel compositor",
                    "Two overlapping real windows",
                    "Click a window to focus + raise",
                    "Drag its title bar to move it",
                    "PS/2 packets are relative",
                    "USB HID pointer: later task",
                ]
                .iter()
                .enumerate()
                {
                    BitmapFont::Builtin8x8.draw_text(
                        &mut self.surface,
                        client.x.saturating_add(14),
                        client
                            .y
                            .saturating_add(16)
                            .saturating_add((row * 22) as i32),
                        text,
                        TextStyle {
                            fg: INFO_FG,
                            bg: INFO_BG,
                            scale: Scale::X1,
                        },
                    );
                }
            }
            Client::User(user) => {
                let available = self.user_blit.is_some_and(|blit| {
                    blit(
                        user.handle,
                        user.owner,
                        &mut self.surface,
                        client.x,
                        client.y,
                        client.w as usize,
                        client.h as usize,
                    )
                });
                if !available {
                    // The back buffer is scratch and may be partially drawn;
                    // `flush_full` is the hardware commit point and refuses.
                    self.user_blit_failed = true;
                }
            }
        }
        if window.border() > 0 {
            self.surface.rect_outline(window.frame, BORDER_COLOR);
        }
    }

    fn draw_cursor(&mut self) {
        // Twelve columns by eighteen rows. The black outline and white fill
        // are separate masks; bit 11 is the leftmost column.
        const OUTLINE: [u16; 18] = [
            0b1000_0000_0000,
            0b1100_0000_0000,
            0b1110_0000_0000,
            0b1111_0000_0000,
            0b1111_1000_0000,
            0b1111_1100_0000,
            0b1111_1110_0000,
            0b1111_1111_0000,
            0b1111_1111_1000,
            0b1111_1111_1100,
            0b1111_1111_1110,
            0b1111_1100_0000,
            0b1110_1110_0000,
            0b1100_1110_0000,
            0b1000_0111_0000,
            0b0000_0111_0000,
            0b0000_0011_0000,
            0,
        ];
        const FILL: [u16; 18] = [
            0,
            0b1000_0000_0000,
            0b1100_0000_0000,
            0b1110_0000_0000,
            0b1111_0000_0000,
            0b1111_1000_0000,
            0b1111_1100_0000,
            0b1111_1110_0000,
            0b1111_1111_0000,
            0b1111_1111_1000,
            0b1111_1100_0000,
            0b1111_1000_0000,
            0b1100_1100_0000,
            0b1000_0110_0000,
            0b0000_0110_0000,
            0b0000_0010_0000,
            0,
            0,
        ];
        for (row, (&outline, &fill)) in OUTLINE.iter().zip(FILL.iter()).enumerate() {
            for col in 0..12u32 {
                let mask = 0x800 >> col;
                let x = self.cursor_x.saturating_add(col as i32);
                let y = self.cursor_y.saturating_add(row as i32);
                if outline & mask != 0 {
                    self.surface.put_pixel(x, y, CURSOR_BLACK);
                }
                if fill & mask != 0 {
                    self.surface.put_pixel(x, y, CURSOR_WHITE);
                }
            }
        }
        // Record the footprint that was actually written (the same clip
        // `capture_cursor_backdrop` saved), so the next partial present can
        // prove its erase covers it (D-54).
        self.cursor_bg.drawn = mmpolicy::clipped_cursor_rect(
            self.cursor_x,
            self.cursor_y,
            CURSOR_W,
            CURSOR_H,
            self.surface.width() as u32,
            self.surface.height() as u32,
        );
    }

    /// Independent content checks for the initial proof scene. These expected
    /// colors come from the two seeded window geometries, not from a second
    /// copy of the framebuffer: a blank frame or reversed Z order fails here.
    pub fn verify_proof_scene(&self) -> Result<(), (usize, usize)> {
        let probe_y = self.surface.height() - 24;
        let checks = [
            (0, 0, DESKTOP_RUN),
            (72, 72, TITLE_ACTIVE),
            (650, 252, TITLE_INACTIVE),
            (400, 260, TERMINAL_BG), // overlap: terminal must be above notes
            (650, 300, INFO_BG),
            (16, probe_y, CURSOR_WHITE), // non-blank PSF '?' at 2x
            (
                self.cursor_x as usize,
                self.cursor_y as usize,
                CURSOR_BLACK, // cursor was drawn last
            ),
        ];
        self.verify_pixels(&checks)
    }

    /// Check exact pixels in the RAM scene. The WM's temporary user client uses
    /// this before the independent full-frame hardware readback; the checks are
    /// caller-supplied expected content, not another copy of the framebuffer.
    pub fn verify_pixels(&self, checks: &[(usize, usize, Color)]) -> Result<(), (usize, usize)> {
        for &(x, y, expected) in checks {
            if self.surface.pixel(x, y) != Some(expected) {
                return Err((x, y));
            }
        }
        Ok(())
    }

    /// Copy each visible row owned by the compositor, never stride padding,
    /// through the framebuffer's own byte-pitch-aware API. A live text mirror
    /// retains its top band; with no band (including the WM lane) this remains
    /// the originally bounded full-frame flush.
    pub fn flush_full(&mut self) -> Result<(), CompositorError> {
        // This guard belongs at the commit point, not only in `present`: the WM
        // event loop also calls render + flush directly and must fail closed.
        if self.user_blit_failed {
            return Err(CompositorError::UserBlitFailed);
        }
        let first_row = crate::fb::console_band_rows().unwrap_or(0);
        // If the mirror is disabled (e.g., during boot proof), we must flush
        // the entire screen including the band, since the compositor owns it now.
        let start_row = if crate::fb::mirroring() { first_row } else { 0 };
        for y in start_row..self.surface.height() {
            crate::power::window();
            let row = self
                .surface
                .row(y)
                .ok_or(CompositorError::FlushShortWrite)?;
            if row.len() != self.surface.width()
                || row.len() > self.surface.stride()
                || self.framebuffer.write_row(0, y, row) != row.len()
            {
                return Err(CompositorError::FlushShortWrite);
            }
        }
        Ok(())
    }

    /// Compare every visible hardware pixel with the just-rendered RAM frame.
    /// Returns the first mismatch; success is the only path to `WM_OK`.
    pub fn verify_full_frame(&self) -> Result<(), (usize, usize)> {
        let mut readback = [0u32; BACK_BUFFER_WIDTH];
        for y in 0..self.surface.height() {
            let expected = self.surface.row(y).ok_or((0, y))?;
            if self
                .framebuffer
                .read_row(0, y, &mut readback[..expected.len()])
                != expected.len()
            {
                return Err((0, y));
            }
            for (x, (&actual, &expected)) in readback
                .iter()
                .zip(expected.iter())
                .enumerate()
                .take(expected.len())
            {
                if actual != self.framebuffer.shown(expected) {
                    return Err((x, y));
                }
            }
        }
        Ok(())
    }
}
