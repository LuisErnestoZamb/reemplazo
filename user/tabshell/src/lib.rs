//! The Fase-1 tab shell's **pure model**: roles, the tab set, the v1 key map,
//! the layout geometry, the shell↔app IPC codec and every serial marker.
//!
//! Nothing here issues a syscall, allocates, or touches hardware. The two
//! ring-3 binaries (`src/shell.rs`, `src/app.rs`) are thin drivers over this
//! module, and the `cargo xtask tabshell` lane's host tests share the exact
//! same constants through `xtask`'s dev-dependency — so a marker or a pixel
//! probe can never drift between the guest and the lane.
//!
//! Source decisions: D-40 (build order, keyboard-first), D-44 (tab bar, zone
//! ownership, no floating windows), D-47 (feature-complete slice),
//! D-48 (input = IPC forwarding, app list = compiled-in roles, capacity =
//! singleton per role + 2 app tabs).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

// --- Layout ----------------------------------------------------------------
//
// The compositor refuses a user window unless its **whole outer frame** fits
// the framebuffer and sits at or below the mirrored console band
// (`mmpolicy::client_frame_fits`, `client_frame_avoids_console_band`). The
// band is 200 px on QEMU's 1024×768 and 400 px on the MacBook's 1280×800
// (25 rows × 8 px × text scale 1 or 2), so the one rectangle valid on both
// machines is `x = 0, y >= 400, width <= 1024, height <= 768 - y`.
//
// F1 uses it verbatim: the bar's frame is `(0, 400, 1024×60)` and the content
// frame is `(0, 460, 1024×308)`. Their client rectangles are 1020×34 (exactly
// the 34 px minimum client height) and 1020×282. On the MacBook the right
// 256 px and bottom 32 px stay unused; on QEMU nothing is left over.

/// Outer frame of the tab bar (the shell's only permanent window).
pub const BAR_X: i32 = 0;
/// Top edge of the bar's outer frame: the MacBook's exact console band.
pub const BAR_Y: i32 = 400;
/// Width of the bar's outer frame (fits both framebuffers).
pub const BAR_FRAME_W: u32 = 1024;
/// Height of the bar's outer frame (22 px title + 2 px borders + 34 px client).
pub const BAR_FRAME_H: u32 = 60;

/// Outer frame of the content area (Home or exactly one app at a time).
pub const CONTENT_X: i32 = 0;
/// Top edge of the content frame: directly below the bar.
pub const CONTENT_Y: i32 = 460;
/// Width of the content frame.
pub const CONTENT_FRAME_W: u32 = 1024;
/// Height of the content frame: ends exactly at 768 on QEMU.
pub const CONTENT_FRAME_H: u32 = 308;

/// Client width of both frames (`frame - 2 × 2 px border`).
pub const CLIENT_W: u32 = 1020;
/// Client height of the bar (`frame - 26`).
pub const BAR_CLIENT_H: u32 = 34;
/// Client height of the content (`frame - 26`).
pub const CONTENT_CLIENT_H: u32 = 282;

/// Hard cap on app tabs. The shell owns the bar's and Home's surfaces, and the
/// registry admits four surfaces globally (`gfx_surface::MAX_SURFACES`) and
/// two per process, so two apps is the structural maximum of F1
/// (`MAX_APP_TABS` × 1 + the shell's 2 = 4). More tabs need a surface-policy
/// decision in the kernel, not a UI one (D-48).
pub const MAX_APP_TABS: usize = 2;

/// The one executable `Spawn` resolves today (`spawn::GIT_IMAGE`). The tab
/// shell reloads its own staged image into a fresh address space and selects
/// the role through `argv`; F2's `spawn_path` 58 replaces this constant with
/// the manifest-driven path.
pub const SPAWN_IMAGE: &[u8] = b"/GIT.ELF";

// --- Colours (`0x00RRGGBB`, the surface word) ------------------------------

pub const BAR_BG: u32 = 0x1B_24_30;
pub const ACTIVE_TAB_BG: u32 = 0x2E_6D_A4;
pub const INACTIVE_TAB_BG: u32 = 0x33_3C_48;
pub const HOME_BG: u32 = 0x10_1A_24;
pub const APP_BG: u32 = 0x20_40_20;
pub const CRASH_APP_BG: u32 = 0x4A_20_20;
pub const TEXT_FG: u32 = 0xE6_ED_F3;
pub const SELECTION_BG: u32 = 0x2E_6D_A4;

// --- Bar chips (bar-client coordinates) -----------------------------------

/// Left inset of the first chip.
pub const HOME_CHIP_X: i32 = 4;
/// Top inset of every chip.
pub const CHIP_Y: i32 = 4;
/// Chip width.
pub const CHIP_W: i32 = 120;
/// Chip height.
pub const CHIP_H: i32 = 26;
/// Gap between chips.
pub const CHIP_GAP: i32 = 8;
/// First tab chip's client x (after the Home chip).
pub const TAB_CHIP_X0: i32 = HOME_CHIP_X + CHIP_W + CHIP_GAP;
/// Text inset inside a chip.
pub const LABEL_INSET: i32 = 6;
/// Chip label glyph scale (1 = 8 px cells; small but unambiguous).
pub const CHIP_SCALE: u32 = 1;

/// Screen x of chip `index` (0 = Home, 1.. = app tab `index - 1`).
pub const fn chip_client_x(index: usize) -> i32 {
    if index == 0 {
        HOME_CHIP_X
    } else {
        TAB_CHIP_X0 + (index as i32 - 1) * (CHIP_W + CHIP_GAP)
    }
}

/// Client rectangle `(x, y, w, h)` of chip `index`, in bar-client space.
pub const fn chip_client_rect(index: usize) -> (i32, i32, i32, i32) {
    (chip_client_x(index), CHIP_Y, CHIP_W, CHIP_H)
}

/// Screen point used by the lane to prove a chip's fill: the chip's right
/// third, vertically centred, deliberately past the label (the host test
/// checks that arithmetic).
pub const fn chip_probe(index: usize) -> (i32, i32) {
    (
        BAR_X + 2 + chip_client_x(index) + CHIP_W - 10,
        BAR_Y + 24 + CHIP_Y + CHIP_H / 2,
    )
}

/// A bar background probe: right of every chip, inside the bar client.
pub const PROBE_BAR_BG: (i32, i32) = (700, 440);
/// A content probe: below all Home text and inside the content client.
pub const PROBE_CONTENT: (i32, i32) = (512, 600);

// --- Home launcher rows (content-client coordinates) -----------------------

/// Left inset of the launcher list.
pub const LIST_X: i32 = 12;
/// Width of one launcher row.
pub const LIST_W: i32 = 500;
/// Height of one launcher row.
pub const LIST_ROW_H: i32 = 30;
/// First row's top edge.
pub const LIST_Y0: i32 = 36;
/// Row stride (row plus gap).
pub const LIST_STRIDE: i32 = 36;
/// Text inset inside a row.
pub const LIST_TEXT_INSET: i32 = 20;
/// The launcher row glyph scale.
pub const LIST_SCALE: u32 = 1;
/// Probe x inset used by the lane (past every label, inside the row).
pub const LIST_PROBE_DX: i32 = 400;

/// Client rectangle `(x, y, w, h)` of launcher row `index`.
pub const fn list_row_rect(index: usize) -> (i32, i32, i32, i32) {
    (
        LIST_X,
        LIST_Y0 + (index as i32) * LIST_STRIDE,
        LIST_W,
        LIST_ROW_H,
    )
}

/// Screen point used by the lane to prove a row's selection fill.
pub const fn list_row_probe(index: usize) -> (i32, i32) {
    (
        CONTENT_X + 2 + LIST_X + LIST_PROBE_DX,
        CONTENT_Y + 24 + LIST_Y0 + (index as i32) * LIST_STRIDE + LIST_ROW_H / 2,
    )
}

/// Home chip index (the lane's probe contract).
pub const HOME_CHIP_INDEX: usize = 0;

/// App-tab chip index for tab slot `tab`.
pub const fn tab_chip_index(tab: usize) -> usize {
    tab + 1
}

// --- The app list (D-48: the roles compiled into the staged image) --------

/// One launchable app. The v1 list is compiled in; F2's manifest replaces it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    App,
    Crash,
}

impl Role {
    /// The launcher's order. `selection` indexes this array.
    pub const ALL: [Role; 2] = [Role::App, Role::Crash];

    /// Marker/chip label.
    pub const fn label(self) -> &'static str {
        match self {
            Role::App => "app",
            Role::Crash => "crash",
        }
    }

    /// Chip label (title case, for the bar).
    pub const fn chip_label(self) -> &'static str {
        match self {
            Role::App => "Demo",
            Role::Crash => "Crash",
        }
    }

    /// Window title (printable ASCII, ≤ 24 bytes).
    pub const fn window_title(self) -> &'static str {
        match self {
            Role::App => "demo",
            Role::Crash => "crash",
        }
    }

    /// The `argv` blob `Spawn` writes into the child's stack page.
    pub const fn argv(self) -> &'static [u8] {
        match self {
            Role::App => b"app\0",
            Role::Crash => b"crash\0",
        }
    }

    /// The app's client background (the lane's pixel contract).
    pub const fn background(self) -> u32 {
        match self {
            Role::App => APP_BG,
            Role::Crash => CRASH_APP_BG,
        }
    }
}

/// What a process is when it starts, from the `argc`/`argv` block `Spawn`
/// wrote at the bottom of its stack (`argc == 0` in the boot process).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Child {
    /// The demo tab: one surface + one window, echoes keys.
    App,
    /// The crash tab: same, but the byte `b` faults it deliberately.
    Crash,
    /// The increment-1 boot self-test: present one window, then fault at
    /// once, so the kernel's fault-resume branch is exercised by the commit
    /// that lands it (packet §7 F7). Never reachable from the launcher.
    SelfTest,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Startup {
    /// `argc == 0`: entered by `load::boot_proof`; this process is the shell.
    Shell,
    /// A spawned child with a recognized role.
    Child(Child),
    /// `argc > 0` and `argv[0]` names no role: the binary must fail loudly.
    Unknown,
}

/// Classify a process from the kernel-written argv block. `argv0` is the
/// NUL-free first argument (the caller bounds the read).
pub fn classify_startup(argc: u64, argv0: &[u8]) -> Startup {
    if argc == 0 {
        return Startup::Shell;
    }
    match argv0 {
        b"app" => Startup::Child(Child::App),
        b"crash" => Startup::Child(Child::Crash),
        b"selftest" => Startup::Child(Child::SelfTest),
        _ => Startup::Unknown,
    }
}

// --- The tab set -----------------------------------------------------------

/// One open app tab: its role and the pid `Spawn` returned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tab {
    pub role: Role,
    pub pid: u32,
}

/// What has focus. `Home` is the shell's own tab, never a spawned process.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Home,
    Tab(usize),
}

/// The result of an open request: the shell must distinguish a real spawn
/// from the singleton re-open and from the cap refusal *before* spawning.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenOutcome {
    /// A new slot exists at this index; the caller spawns and fills the pid.
    Opened(usize),
    /// The role is already open at this index: focus it, never spawn again.
    Existing(usize),
    /// `MAX_APP_TABS` are open: refuse with `TABSHELL_TAB_CAP`, no spawn.
    CapReached,
}

/// The fixed-capacity tab set. Slots stay dense: `open` appends and `close`
/// shifts left, so `Tab(i)` always names a live slot in bar order.
#[derive(Clone, Copy)]
pub struct Tabs {
    slots: [Option<Tab>; MAX_APP_TABS],
    focus: Focus,
}

impl Tabs {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_APP_TABS],
            focus: Focus::Home,
        }
    }

    pub fn len(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_full(&self) -> bool {
        self.slots.iter().all(|slot| slot.is_some())
    }

    pub fn tab(&self, index: usize) -> Option<Tab> {
        *self.slots.get(index)?
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// The focused app tab, if any.
    pub fn focused(&self) -> Option<Tab> {
        match self.focus {
            Focus::Home => None,
            Focus::Tab(index) => self.tab(index),
        }
    }

    pub fn find(&self, role: Role) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.is_some_and(|tab| tab.role == role))
    }

    /// Decide an open request **without mutating** if it is refused: the shell
    /// calls this before `Spawn`, so a refused open can never leave a phantom
    /// tab or a retry loop (packet §4.2).
    pub fn plan_open(&self, role: Role) -> OpenOutcome {
        if let Some(index) = self.find(role) {
            return OpenOutcome::Existing(index);
        }
        if self.is_full() {
            return OpenOutcome::CapReached;
        }
        match self.slots.iter().position(|slot| slot.is_none()) {
            Some(index) => OpenOutcome::Opened(index),
            None => OpenOutcome::CapReached,
        }
    }

    /// Commit a successful spawn into the slot `plan_open` returned. Refuses
    /// (returns false) if that slot is no longer free — the caller must then
    /// kill the child it just spawned rather than publish a phantom tab.
    pub fn commit_open(&mut self, index: usize, role: Role, pid: u32) -> bool {
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        if slot.is_some() {
            return false;
        }
        *slot = Some(Tab { role, pid });
        self.focus = Focus::Tab(index);
        true
    }

    /// Focus a live slot. Returns false for an empty slot.
    pub fn activate(&mut self, index: usize) -> bool {
        if self.tab(index).is_some() {
            self.focus = Focus::Tab(index);
            true
        } else {
            false
        }
    }

    /// Remove a slot. If it had focus the neighbour takes it — the previous
    /// tab when there is one, else the next, else Home (packet §2.3).
    pub fn close(&mut self, index: usize) -> Option<Tab> {
        let removed = self.slots.get_mut(index)?.take()?;
        let mut at = index;
        while at + 1 < MAX_APP_TABS {
            self.slots[at] = self.slots[at + 1];
            at += 1;
        }
        self.slots[MAX_APP_TABS - 1] = None;
        match self.focus {
            Focus::Tab(focused) if focused == index => {
                self.focus = if index > 0 && self.slots[index - 1].is_some() {
                    Focus::Tab(index - 1)
                } else if self.slots[0].is_some() {
                    Focus::Tab(0)
                } else {
                    Focus::Home
                };
            }
            Focus::Tab(focused) if focused > index => {
                self.focus = Focus::Tab(focused - 1);
            }
            _ => {}
        }
        Some(removed)
    }

    /// Focus Home (Esc) without touching the slots.
    pub fn focus_home(&mut self) {
        self.focus = Focus::Home;
    }

    /// Left/Right: walk `[Home, tab 0, tab 1, …]` cyclically. `Home` is always
    /// in the order, so an empty set still has a stable focus target.
    pub fn cycle(&mut self, delta: i32) {
        let mut order = [Focus::Home; MAX_APP_TABS + 1];
        let mut count = 1usize;
        for index in 0..MAX_APP_TABS {
            if self.slots[index].is_some() {
                order[count] = Focus::Tab(index);
                count += 1;
            }
        }
        let current = order[..count]
            .iter()
            .position(|focus| *focus == self.focus)
            .unwrap_or(0);
        let next = if delta >= 0 {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        self.focus = order[next];
    }
}

impl Default for Tabs {
    fn default() -> Self {
        Self::new()
    }
}

/// The launcher's selection, a pure index into [`Role::ALL`].
#[derive(Clone, Copy)]
pub struct Launcher {
    selection: usize,
}

impl Launcher {
    pub const fn new() -> Self {
        Self { selection: 0 }
    }

    pub fn selection(&self) -> usize {
        self.selection
    }

    pub fn selected(&self) -> Role {
        Role::ALL[self.selection.min(Role::ALL.len() - 1)]
    }

    /// Up/Down: wrap through the compiled-in list.
    pub fn move_by(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        let len = Role::ALL.len();
        let step = if delta > 0 { 1 } else { len - 1 };
        self.selection = (self.selection + step) % len;
    }

    /// Esc from an app returns Home with the selector on the first row.
    pub fn reset(&mut self) {
        self.selection = 0;
    }
}

impl Default for Launcher {
    fn default() -> Self {
        Self::new()
    }
}

// --- The v1 key map (D-40 #5, keyboard-first) ------------------------------

pub const KEY_NONE: i64 = 0;
pub const KEY_ENTER: i64 = 0x0D;
pub const KEY_ESC: i64 = 0x1B;
pub const KEY_BACKSPACE: i64 = 0x08;
pub const KEY_TAB: i64 = 0x09;
pub const KEY_DELETE: i64 = 0x7F;
pub const KEY_UP: i64 = 0x80;
pub const KEY_DOWN: i64 = 0x81;
pub const KEY_LEFT: i64 = 0x82;
pub const KEY_RIGHT: i64 = 0x83;
pub const KEY_HOME: i64 = 0x84;
pub const KEY_END: i64 = 0x85;
pub const KEY_PGUP: i64 = 0x86;
pub const KEY_PGDN: i64 = 0x87;

/// How the shell reacts to one raw `key_read` code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyAction {
    Ignore,
    /// Home only: move the launcher selection (−1 up, +1 down).
    MoveSelection(i32),
    /// Home only: open the selected app.
    OpenSelected,
    /// App focused: close the focused tab (`kill`).
    CloseFocused,
    /// App focused: focus Home.
    FocusHome,
    /// Any focus: previous/next tab.
    CycleTab(i32),
    /// App focused: forward the printable byte to the app.
    Forward(u8),
}

/// The one place the key map lives. The app receives nothing while Home is
/// focused, and Home's Up/Down/Enter mean nothing while an app is focused.
pub fn shell_key(focus: Focus, code: i64) -> KeyAction {
    match code {
        KEY_UP if focus == Focus::Home => KeyAction::MoveSelection(-1),
        KEY_DOWN if focus == Focus::Home => KeyAction::MoveSelection(1),
        KEY_ENTER if focus == Focus::Home => KeyAction::OpenSelected,
        KEY_LEFT => KeyAction::CycleTab(-1),
        KEY_RIGHT => KeyAction::CycleTab(1),
        KEY_ESC if focus != Focus::Home => KeyAction::FocusHome,
        KEY_DELETE if focus != Focus::Home => KeyAction::CloseFocused,
        code if (0x20..=0x7E).contains(&code) && focus != Focus::Home => {
            KeyAction::Forward(code as u8)
        }
        _ => KeyAction::Ignore,
    }
}

// --- The shell↔app IPC contract (v1: IPC 25/26 forwarding, no new syscall) --

/// Shell → app: show the window (create it if hidden) and ack `S`.
pub const MSG_SHOW: u8 = b's';
/// Shell → app: destroy the window and ack `H`.
pub const MSG_HIDE: u8 = b'h';
/// App → shell: the window exists and the frame was presented.
pub const MSG_SHOWN: u8 = b'S';
/// App → shell: the window is destroyed; the surface is kept.
pub const MSG_HIDDEN: u8 = b'H';
/// App → shell: startup failed before any window; payload is the errno.
pub const MSG_FAILED: u8 = b'E';
/// App → shell: a forwarded key was received (payload is the byte).
pub const MSG_KEY: u8 = b'k';

/// Longest message on the wire (`E`/`k` plus one payload byte).
pub const MSG_MAX: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParentMsg {
    Show,
    Hide,
}

/// One shell → app message (the app's inbound direction).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppMsg {
    Show,
    Hide,
    /// A forwarded printable key (the `k` opcode plus one byte).
    Key(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChildMsg {
    Shown,
    Hidden,
    /// Startup failure before any window existed; carries the kernel errno.
    Failed(i64),
    Key(u8),
}

pub fn encode_parent(msg: ParentMsg) -> [u8; 1] {
    [match msg {
        ParentMsg::Show => MSG_SHOW,
        ParentMsg::Hide => MSG_HIDE,
    }]
}

pub fn decode_parent(bytes: &[u8]) -> Option<ParentMsg> {
    match bytes {
        [MSG_SHOW] => Some(ParentMsg::Show),
        [MSG_HIDE] => Some(ParentMsg::Hide),
        _ => None,
    }
}

pub fn encode_app(msg: AppMsg) -> ([u8; MSG_MAX], usize) {
    match msg {
        AppMsg::Show => ([MSG_SHOW, 0], 1),
        AppMsg::Hide => ([MSG_HIDE, 0], 1),
        AppMsg::Key(byte) => ([MSG_KEY, byte], 2),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppFeed {
    /// An opcode was consumed; its payload byte is still outstanding.
    Pending,
    Message(AppMsg),
    /// An unknown opcode: the app drops it (it has no serial marker).
    Unknown(u8),
}

/// Incremental decoder for the shell → app direction. The app's payload byte
/// must never be mistaken for an opcode when one read carries two messages.
#[derive(Clone, Copy)]
pub struct AppParser {
    op: Option<u8>,
}

impl AppParser {
    pub const fn new() -> Self {
        Self { op: None }
    }

    pub fn feed(&mut self, byte: u8) -> AppFeed {
        match self.op.take() {
            None => match byte {
                MSG_SHOW => AppFeed::Message(AppMsg::Show),
                MSG_HIDE => AppFeed::Message(AppMsg::Hide),
                MSG_KEY => {
                    self.op = Some(byte);
                    AppFeed::Pending
                }
                other => AppFeed::Unknown(other),
            },
            Some(MSG_KEY) => AppFeed::Message(AppMsg::Key(byte)),
            Some(other) => AppFeed::Unknown(other),
        }
    }
}

pub fn encode_child(msg: ChildMsg) -> ([u8; MSG_MAX], usize) {
    match msg {
        ChildMsg::Shown => ([MSG_SHOWN, 0], 1),
        ChildMsg::Hidden => ([MSG_HIDDEN, 0], 1),
        ChildMsg::Failed(errno) => ([MSG_FAILED, (errno as i8) as u8], 2),
        ChildMsg::Key(byte) => ([MSG_KEY, byte], 2),
    }
}

impl Default for AppParser {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Feed {
    /// An opcode was consumed; its payload byte is still outstanding.
    Pending,
    Message(ChildMsg),
    /// An unknown opcode: the caller prints one diagnostic and drops it.
    Unknown(u8),
}

/// Incremental decoder for the app→shell direction. `ipc_recv` is a byte
/// stream, so one read may carry `S` and `kx` together; this state machine
/// keeps message boundaries instead of assuming one message per read.
#[derive(Clone, Copy)]
pub struct ChildParser {
    op: Option<u8>,
}

impl ChildParser {
    pub const fn new() -> Self {
        Self { op: None }
    }

    pub fn feed(&mut self, byte: u8) -> Feed {
        match self.op.take() {
            None => match byte {
                MSG_SHOWN => Feed::Message(ChildMsg::Shown),
                MSG_HIDDEN => Feed::Message(ChildMsg::Hidden),
                MSG_FAILED | MSG_KEY => {
                    self.op = Some(byte);
                    Feed::Pending
                }
                other => Feed::Unknown(other),
            },
            Some(MSG_FAILED) => Feed::Message(ChildMsg::Failed((byte as i8) as i64)),
            Some(MSG_KEY) => Feed::Message(ChildMsg::Key(byte)),
            // Unreachable: `op` is only ever `E` or `k`.
            Some(other) => Feed::Unknown(other),
        }
    }
}

impl Default for ChildParser {
    fn default() -> Self {
        Self::new()
    }
}

// --- Serial markers --------------------------------------------------------

pub const MARK_LAUNCH: &str = "TABSHELL_LAUNCH_OK";
pub const MARK_FAULT_RESUME: &str = "TABSHELL_FAULT_RESUME_OK";
pub const MARK_OPEN: &str = "TABSHELL_OPEN_OK";
pub const MARK_SINGLETON: &str = "TABSHELL_SINGLETON_OK";
pub const MARK_CLOSE: &str = "TABSHELL_CLOSE_OK";
pub const MARK_CRASH_CLOSED: &str = "TABSHELL_CRASH_TAB_CLOSED";
pub const MARK_SHELL_ALIVE: &str = "TABSHELL_SHELL_ALIVE";
pub const MARK_KEY_ROUTED: &str = "TABSHELL_KEY_ROUTED";
pub const MARK_FOCUS_HOME: &str = "TABSHELL_FOCUS_HOME";
pub const MARK_TAB_ACTIVE: &str = "TABSHELL_TAB_ACTIVE";
/// The first mouse record reached the shell (F1.5 increment 3). Printed once
/// with the running motion-event count, so the lane pins the exact string.
pub const MARK_MOUSE_OK: &str = "TABSHELL_MOUSE_OK";
/// Declared **lane-unreachable** in v1 (F6): the protocol always acks or the
/// child exits nonzero, and `MAX_APP_TABS` is only reachable with a third
/// role, which v1 does not compile in.
pub const MARK_OPEN_FAILED: &str = "TABSHELL_OPEN_FAILED";
pub const MARK_TAB_CAP: &str = "TABSHELL_TAB_CAP";
pub const MARK_TAB_WEDGED: &str = "TABSHELL_TAB_WEDGED";
pub const MARK_PROTOCOL_ERROR: &str = "TABSHELL_PROTOCOL_ERROR";
/// A forwarded key could not be delivered (`IpcSend` errno): the event is
/// dropped with one diagnostic, never truncated.
pub const MARK_KEY_DROPPED: &str = "TABSHELL_KEY_DROPPED";
/// A `Kill` was refused: the tab stays open (packet §4.3) and the refusal is
/// named. Lane-unreachable in v1 (killing a live child always succeeds).
pub const MARK_CLOSE_FAILED: &str = "TABSHELL_CLOSE_FAILED";

// --- Bounded ASCII line builder (no `format!` in no_std) -------------------

pub const LINE_CAP: usize = 64;

/// A fixed-capacity ASCII line. Every append is bounded; an over-long line is
/// truncated (marker lines are constants plus one small token, so this can
/// only trigger on a programming error).
pub struct Line {
    buf: [u8; LINE_CAP],
    len: usize,
}

impl Line {
    pub const fn new() -> Self {
        Self {
            buf: [b'\n'; LINE_CAP],
            len: 0,
        }
    }

    fn push(&mut self, byte: u8) {
        if self.len < LINE_CAP {
            self.buf[self.len] = byte;
            self.len += 1;
        }
    }

    pub fn text(&mut self, text: &str) -> &mut Self {
        for &byte in text.as_bytes() {
            self.push(byte);
        }
        self
    }

    pub fn space(&mut self) -> &mut Self {
        self.push(b' ');
        self
    }

    /// Lowercase hex, two digits — the pinned `TABSHELL_KEY_ROUTED` format.
    pub fn hex_byte(&mut self, byte: u8) -> &mut Self {
        const HEX: [u8; 16] = *b"0123456789abcdef";
        self.push(HEX[(byte >> 4) as usize]);
        self.push(HEX[(byte & 0x0F) as usize]);
        self
    }

    /// Decimal, signed (exit codes are small; a full i64 still fits).
    pub fn dec(&mut self, value: i64) -> &mut Self {
        let negative = value < 0;
        let mut magnitude = value.unsigned_abs();
        let mut digits = [0u8; 20];
        let mut count = 0usize;
        if magnitude == 0 {
            digits[0] = b'0';
            count = 1;
        }
        while magnitude > 0 {
            digits[count] = b'0' + (magnitude % 10) as u8;
            magnitude /= 10;
            count += 1;
        }
        if negative {
            self.push(b'-');
        }
        while count > 0 {
            count -= 1;
            self.push(digits[count]);
        }
        self
    }

    /// Append the newline and return the line. ASCII only, so the UTF-8
    /// conversion cannot fail; the fallback keeps the return infallible.
    pub fn finish(&mut self) -> &str {
        if self.len < LINE_CAP {
            self.buf[self.len] = b'\n';
            self.len += 1;
        } else {
            // A truncated line still terminates: the last byte becomes the
            // newline so two markers can never concatenate on the wire.
            self.buf[LINE_CAP - 1] = b'\n';
        }
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("TABSHELL_LINE_INVALID\n")
    }
}

impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

/// `TABSHELL_KEY_ROUTED 78` for the byte `x` (lowercase hex, pinned).
pub fn key_routed(byte: u8) -> Line {
    let mut line = Line::new();
    line.text(MARK_KEY_ROUTED).space().hex_byte(byte);
    line
}

/// `TABSHELL_MOUSE_OK 1` on the first mouse record (count = records seen).
pub fn mouse_ok(count: u32) -> Line {
    let mut line = Line::new();
    line.text(MARK_MOUSE_OK).space().dec(i64::from(count));
    line
}

/// `TABSHELL_CRASH_TAB_CLOSED code=1`.
pub fn crash_closed(code: i64) -> Line {
    let mut line = Line::new();
    line.text(MARK_CRASH_CLOSED).space().text("code=").dec(code);
    line
}

/// `TABSHELL_OPEN_OK app` / `TABSHELL_SINGLETON_OK crash` / …
pub fn role_line(marker: &str, role: Role) -> Line {
    let mut line = Line::new();
    line.text(marker).space().text(role.label());
    line
}

/// `TABSHELL_OPEN_FAILED -13`.
pub fn open_failed(errno: i64) -> Line {
    let mut line = Line::new();
    line.text(MARK_OPEN_FAILED).space().dec(errno);
    line
}

/// `TABSHELL_PROTOCOL_ERROR 0x3c` — one diagnostic per unknown opcode.
pub fn protocol_error(byte: u8) -> Line {
    let mut line = Line::new();
    line.text(MARK_PROTOCOL_ERROR).space().hex_byte(byte);
    line
}

/// `TABSHELL_KEY_DROPPED -13` — a key the focused app could not receive.
pub fn key_dropped(errno: i64) -> Line {
    let mut line = Line::new();
    line.text(MARK_KEY_DROPPED).space().dec(errno);
    line
}

/// `TABSHELL_CLOSE_FAILED -13` — a refused `Kill`; the tab stays open.
pub fn close_failed(errno: i64) -> Line {
    let mut line = Line::new();
    line.text(MARK_CLOSE_FAILED).space().dec(errno);
    line
}

#[cfg(test)]
mod tests;
