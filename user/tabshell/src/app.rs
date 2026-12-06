//! The tab's child process: one surface + one window in the content rect, an
//! IPC loop, the `shown`/`hidden` acks, the key echo and the crash trigger.
//!
//! The child never reads the console (it would be `EPERM`) and never prints a
//! marker: the shell owns every serial line. A child that cannot start reports
//! `E` + errno to its parent and exits **0**, so a refused start can never be
//! mistaken for a crash (`TABSHELL_OPEN_FAILED <errno>`, no tab).

use user_gpui::Rgba;
use user_tabshell as model;
use userlib as sys;

use crate::window::{Pane, content_size, point, rect};

/// Roles whose app draws the "crash" palette and faults on `b`.
fn background(child: model::Child) -> u32 {
    match child {
        model::Child::App => model::APP_BG,
        model::Child::Crash | model::Child::SelfTest => model::CRASH_APP_BG,
    }
}

fn title(child: model::Child) -> &'static str {
    match child {
        model::Child::App => "Demo tab",
        model::Child::Crash => "Crash tab",
        model::Child::SelfTest => "Self-test",
    }
}

fn window_title(child: model::Child) -> &'static str {
    match child {
        model::Child::App => model::Role::App.window_title(),
        model::Child::Crash => model::Role::Crash.window_title(),
        model::Child::SelfTest => "selftest",
    }
}

fn paint(pane: &mut Pane, child: model::Child, last_key: Option<u8>) {
    let bg = background(child);
    let heading = title(child);
    pane.paint(|canvas| {
        canvas.clear(Rgba::from_rgb(bg));
        // A two-pixel accent strip makes the window's top edge unambiguous in
        // a captured scene.
        canvas.fill_rect(
            rect(0, 0, model::CLIENT_W as i32, 2),
            Rgba::from_rgb(model::TEXT_FG),
        );
        canvas.draw_text(
            point(12, 14),
            heading,
            Rgba::from_rgb(model::TEXT_FG),
            Rgba::from_rgb(bg),
            2,
        );
        canvas.draw_text(
            point(12, 44),
            "teclea para eco",
            Rgba::from_rgb(model::TEXT_FG),
            Rgba::from_rgb(bg),
            1,
        );
        if let Some(key) = last_key {
            let bytes = [key];
            let key_text = core::str::from_utf8(&bytes).unwrap_or("?");
            canvas.draw_text(
                point(12, 64),
                "eco:",
                Rgba::from_rgb(model::TEXT_FG),
                Rgba::from_rgb(bg),
                2,
            );
            canvas.draw_text(
                point(76, 64),
                key_text,
                Rgba::from_rgb(model::TEXT_FG),
                Rgba::from_rgb(model::SELECTION_BG),
                2,
            );
        }
    });
}

fn send(parent: u32, msg: model::ChildMsg) {
    let (bytes, len) = model::encode_child(msg);
    let _ = sys::ipc_send(sys::ipc_handle(parent), &bytes[..len]);
}

/// Report a refused start and terminate cleanly: the shell prints
/// `TABSHELL_OPEN_FAILED` and creates no tab.
fn fail_start(parent: u32, errno: i64) -> ! {
    let _ = sys::ipc_close();
    send(parent, model::ChildMsg::Failed(errno));
    // The child table slot is recycled by the parent's `waitpid`; exit code 0
    // so the shell's open path can never classify this as a crash.
    sys::exit(0)
}

/// A failure **after** the tab exists (a re-show or a hide was refused). This
/// is a real crash: exit code 1, with one diagnostic line the lane treats as a
/// halt — the shell closes the tab and survives.
fn fail_runtime(errno: i64) -> ! {
    let mut line = model::Line::new();
    line.text("FATAL: tabshell-app: ").dec(errno);
    sys::write_str(line.finish());
    sys::exit(1)
}

/// A deliberate CPL3 page fault. Address 0 is unmapped in every user address
/// space, so the store traps to the kernel's user-fault hook, which terminates
/// this process with code 1 and resumes the shell (the feature's crash
/// isolation, packet §1.1/§2.2 increment 1).
fn fault_now() -> ! {
    // SAFETY: this *is* the fault. The asm performs one store to the null
    // page through a register, so Rust never forms a null reference and the
    // compiler cannot optimize the trap away. The kernel never resumes the
    // faulting frame; the loop below keeps the `!` return honest if it did.
    unsafe {
        core::arch::asm!("mov byte ptr [rax], 1", in("rax") 0u64, options(nostack));
    }
    loop {
        core::hint::spin_loop();
    }
}

pub fn run(child: model::Child, parent: u32) -> ! {
    let (width, height) = content_size();
    let mut pane = match Pane::open(
        model::CONTENT_X,
        model::CONTENT_Y,
        width,
        height,
        window_title(child),
    ) {
        Ok(pane) => pane,
        Err(errno) => fail_start(parent, errno),
    };
    paint(&mut pane, child, None);
    if let Err(errno) = pane.present() {
        fail_start(parent, errno);
    }
    send(parent, model::ChildMsg::Shown);

    // The boot self-test exists only to exercise the kernel's fault-resume
    // branch in the increment that lands it (§7 F7).
    if child == model::Child::SelfTest {
        fault_now();
    }

    let mut parser = model::AppParser::new();
    let mut buffer = [0u8; model::MSG_MAX];
    let mut last_key = None;
    loop {
        let read = sys::ipc_recv(&mut buffer);
        if read > 0 {
            for &byte in &buffer[..read as usize] {
                match parser.feed(byte) {
                    model::AppFeed::Message(model::AppMsg::Show) => {
                        // Re-present (creating the window if it was hidden);
                        // the ack is sent only after a successful present.
                        paint(&mut pane, child, last_key);
                        if let Err(errno) = pane.present() {
                            fail_runtime(errno);
                        }
                        send(parent, model::ChildMsg::Shown);
                    }
                    model::AppFeed::Message(model::AppMsg::Hide) => {
                        // A hide refusal is a real crash: the shell closes the
                        // tab rather than leave two content windows.
                        if let Err(errno) = pane.hide() {
                            fail_runtime(errno);
                        }
                        send(parent, model::ChildMsg::Hidden);
                    }
                    model::AppFeed::Message(model::AppMsg::Key(byte)) => {
                        if child == model::Child::Crash && byte == b'b' {
                            fault_now();
                        }
                        last_key = Some(byte);
                        paint(&mut pane, child, last_key);
                        if let Err(errno) = pane.present() {
                            fail_runtime(errno);
                        }
                        send(parent, model::ChildMsg::Key(byte));
                    }
                    model::AppFeed::Pending => {}
                    // Unknown opcodes are dropped silently: the app owns no
                    // serial channel and a protocol error is the shell's to
                    // report.
                    model::AppFeed::Unknown(_) => {}
                }
            }
        }
        let _ = sys::yield_now();
    }
}
