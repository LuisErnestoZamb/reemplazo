//! M2: a bounded, tabbed ring-3 desktop over the existing user syscall ABI.
//! No allocator and no direct hardware access; each app owns fixed seeded
//! static storage and renders through the staged 80x25 VGA service.

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

use userlib as sys;

core::arch::global_asm!(include_str!("../start.S"), options(att_syntax));

mod browser;
mod chat;
mod editor;
mod http;
mod terminal;
mod util;

use util::{ATTR_INVERSE, ATTR_TITLE, Screen};

const IDLE_MS: i64 = 240_000;
const IDLE_POLL_FALLBACK: u32 = 20_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Chat,
    Editor,
    Terminal,
    Browser,
}

impl Tab {
    fn index(self) -> usize {
        match self {
            Self::Chat => 0,
            Self::Editor => 1,
            Self::Terminal => 2,
            Self::Browser => 3,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Chat => Self::Editor,
            Self::Editor => Self::Terminal,
            Self::Terminal => Self::Browser,
            Self::Browser => Self::Chat,
        }
    }

    fn from_digit(key: i64) -> Option<Self> {
        match key {
            k if k == b'1' as i64 => Some(Self::Chat),
            k if k == b'2' as i64 => Some(Self::Editor),
            k if k == b'3' as i64 => Some(Self::Terminal),
            k if k == b'4' as i64 => Some(Self::Browser),
            _ => None,
        }
    }
}

fn chrome(screen: &Screen, active: Tab) {
    screen.clear();
    screen.row(0, ATTR_TITLE);
    let names = [b"chat".as_slice(), b"editor", b"terminal", b"browser"];
    let mut x = 0u16;
    for (index, name) in names.iter().enumerate() {
        let attr = if index == active.index() {
            ATTR_INVERSE
        } else {
            ATTR_TITLE
        };
        let mut label = [b' '; 20];
        let mut len = 0usize;
        let _ = util::append(&mut label, &mut len, b" ");
        let _ = util::append_u64(&mut label, &mut len, (index + 1) as u64);
        let _ = util::append(&mut label, &mut len, b":");
        let _ = util::append(&mut label, &mut len, name);
        let _ = util::append(&mut label, &mut len, b" ");
        x = screen.text(x, 0, &label[..len], attr);
        x = screen.text(x, 0, b" ", ATTR_TITLE);
    }
    if x < screen.cols {
        screen.text(x, 0, b"Tab/cycle Esc/chat", ATTR_TITLE);
    }
}

fn render(screen: &Screen, active: Tab) {
    chrome(screen, active);
    match active {
        Tab::Chat => chat::render(screen),
        Tab::Editor => editor::render(screen),
        Tab::Terminal => terminal::render(screen),
        Tab::Browser => browser::render(screen),
    }
    screen.flush();
}

fn switch(active: &mut Tab, next: Tab) {
    if *active == Tab::Editor && next != Tab::Editor {
        editor::save();
    }
    *active = next;
}

fn summary(reason: &[u8], started: i64) -> ! {
    editor::save();
    let uptime = sys::time().max(0).saturating_sub(started) / 1000;
    let mut line = [b' '; 112];
    let mut len = 0usize;
    let _ = util::append(&mut line, &mut len, b"desktop: reason=");
    let _ = util::append(&mut line, &mut len, reason);
    let _ = util::append(&mut line, &mut len, b" uptime_s=");
    let _ = util::append_u64(&mut line, &mut len, uptime as u64);
    let _ = util::append(&mut line, &mut len, b" chats=");
    let _ = util::append_u64(&mut line, &mut len, chat::sent());
    let _ = util::append(&mut line, &mut len, b" commands=");
    let _ = util::append_u64(&mut line, &mut len, terminal::commands() as u64);
    let _ = util::append(&mut line, &mut len, b" pages=");
    let _ = util::append_u64(&mut line, &mut len, browser::pages() as u64);
    let _ = util::append(&mut line, &mut len, b" notes=");
    let _ = util::append_u64(&mut line, &mut len, editor::document_len() as u64);
    let _ = sys::log_write(&line[..len.min(line.len())]);
    sys::exit(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    // VgaDims is deliberately first: it claims the console and publishes the
    // process VMAs used by every later user pointer syscall.
    let (cols, rows) = match sys::console_dims() {
        Some((cols, rows)) if cols > 0 && rows > 0 => (cols, rows),
        _ => {
            sys::write_str("FATAL: desktop: no VGA console\n");
            sys::exit(1);
        }
    };
    let screen = Screen::new(cols, rows);
    chat::init();
    editor::init();
    terminal::init();
    browser::init();

    let started = sys::time().max(0);
    let mut last_activity = started;
    let mut idle_polls = 0u32;
    let mut active = Tab::Chat;
    let mut dirty = true;
    loop {
        let now = sys::time().max(0);
        if now.saturating_sub(last_activity) >= IDLE_MS {
            summary(b"idle", started);
        }
        if idle_polls >= IDLE_POLL_FALLBACK && now <= started {
            // Fallback only for a stuck/unavailable clock; a working clock
            // always gets the full 240 s rather than a scheduler-speed cap.
            summary(b"clock-stuck", started);
        }
        if dirty {
            render(&screen, active);
            dirty = false;
        }
        let key = sys::key_read();
        if key == sys::KEY_NONE {
            idle_polls = idle_polls.saturating_add(1);
            let _ = sys::yield_now();
            continue;
        }
        idle_polls = 0;
        last_activity = sys::time().max(0);
        dirty = true;

        // Digits are tab shortcuts while the app is not accepting numeric
        // text; once a prompt/document is being edited they remain ordinary
        // input (so `ping 10.0.2.2` and numeric notes are actually possible).
        let digit_tabs = match active {
            Tab::Chat => !chat::has_input(),
            Tab::Editor => editor::tab_digits(),
            Tab::Terminal => !terminal::has_input(),
            Tab::Browser => browser::tab_digits(),
        };
        if digit_tabs && let Some(next) = Tab::from_digit(key) {
            switch(&mut active, next);
            continue;
        }
        if key == sys::KEY_TAB {
            if active == Tab::Browser && browser::tab_links() {
                browser::next_link();
            } else {
                let next = active.next();
                switch(&mut active, next);
            }
            continue;
        }
        if key == sys::KEY_ESC {
            match active {
                Tab::Chat => summary(b"esc", started),
                Tab::Editor => {
                    editor::save();
                    switch(&mut active, Tab::Chat);
                }
                Tab::Terminal => switch(&mut active, Tab::Chat),
                Tab::Browser => {
                    if !browser::back() {
                        switch(&mut active, Tab::Chat);
                    }
                }
            }
            continue;
        }
        match active {
            Tab::Chat => chat::key(key),
            Tab::Editor => editor::handle_key(key),
            Tab::Terminal => terminal::key(key),
            Tab::Browser => browser::key(key),
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    let _ = sys::log_write(b"desktop: panic");
    sys::write_str("FATAL: user-desktop panic\n");
    sys::exit(1)
}
