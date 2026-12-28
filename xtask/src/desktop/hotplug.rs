//! USB devices plugged in and out while the desktop runs (drivers#15).

use super::drive::Desk;
use super::*;

pub(super) const LABEL: &str = "desktop-usb";
/// How often a mouse is plugged in and out.
const ROUNDS: usize = 20;

/// A machine without a PS/2 controller, like the MacBook, so that only USB can
/// bring what the lane types and points at. It has a second USB controller,
/// whose ports the boot does not look at: it has its keyboard already. Something
/// is on one of them from the start.
pub(super) fn only_usb(args: &mut Vec<String>) -> Result<(), String> {
    let mut keyboards = args.iter_mut().filter(|arg| *arg == "usb-kbd");
    let (Some(keyboard), None) = (keyboards.next(), keyboards.next()) else {
        return Err("QEMU's command line has not one usb-kbd".into());
    };
    *keyboard = "usb-kbd,bus=usb-bus.0,port=1,id=first".into();
    if args.iter().any(|arg| arg == "-M" || arg == "-machine") {
        return Err("QEMU's command line names a machine already".into());
    }
    for (option, value) in [
        ("-M", "pc,i8042=off"),
        ("-device", "piix3-usb-uhci,id=second"),
        ("-device", "usb-tablet,bus=second.0,port=1,id=early"),
    ] {
        args.extend([option.into(), value.into()]);
    }
    Ok(())
}

fn monitor(desk: &mut Desk<'_>, command: &str) -> Result<(), String> {
    let reply = desk
        .hmp
        .command(command)
        .map_err(|e| format!("{command}: {e}"))?;
    match reply.to_lowercase().contains("error") {
        true => Err(format!("{command}: {reply}")),
        false => Ok(()),
    }
}

/// Plug it in, and wait until the kernel says what it is, and `what` it does
/// with it. The line's start, which names the port, comes back.
fn plug(desk: &mut Desk<'_>, device: &str, what: &str) -> Result<String, String> {
    let mark = desk.mark();
    monitor(desk, &format!("device_add {device}"))?;
    connected(desk, mark, what)
}

fn connected(desk: &mut Desk<'_>, mark: usize, what: &str) -> Result<String, String> {
    let deadline = Instant::now() + KEY_STEP_TIMEOUT;
    loop {
        let now = desk.mark();
        for line in &desk.observer.lines[mark..now] {
            if line.contains(": not identified") {
                return Err(line.clone());
            }
            if let Some((port, said)) = line.trim_end().split_once(": connected ") {
                return match said.ends_with(what) {
                    true => Ok(port.into()),
                    false => Err(format!("{line:?} does not say {what:?}")),
                };
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("nothing was connected, {what:?} was expected"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn unplug(desk: &mut Desk<'_>, id: &str, port: &str) -> Result<(), String> {
    let mark = desk.mark();
    monitor(desk, &format!("device_del {id}"))?;
    desk.line(mark, &format!("{port}: disconnected")).map(drop)
}

pub(super) fn interactions(desk: &mut Desk<'_>) -> Result<(), String> {
    const MOUSE: &str = "usb-mouse,bus=second.0,port=2,id=mouse";
    const KEYBOARD: &str = "usb-kbd,bus=second.0,port=1,id=keyboard";

    // It was there before the desktop, and no driver takes it.
    let early = connected(desk, 0, "no driver")?;
    unplug(desk, "early", &early)?;

    // The first pointer of this machine, on the controller that sleeps.
    let port = plug(desk, MOUSE, "pointer in use")?;
    if port == early {
        return Err(format!("both ports are {port:?}"));
    }
    desk.home()?;
    pointer::leaves_no_trail(desk)?;
    // One pointer at a time.
    let other = "usb-mouse,bus=usb-bus.0,port=2,id=other";
    let place = plug(desk, other, "not used, there is a pointer already")?;
    unplug(desk, "other", &place)?;

    // The keyboard of the boot goes while Shift is down, and another one comes
    // elsewhere. If Shift stayed down, the letters would be capitals.
    desk.open_digit(TESTAPP)?;
    desk.park()?;
    desk.testapp("usb-testapp", NOTES_LINE, Some(""))?;
    monitor(desk, "sendkey shift 2000")?;
    std::thread::sleep(Duration::from_millis(500));
    let mark = desk.mark();
    monitor(desk, "device_del first")?;
    let gone = desk.line(mark, "usb: ")?;
    if !gone.ends_with(": disconnected") {
        return Err(format!("the keyboard is unplugged, and the kernel: {gone}"));
    }
    std::thread::sleep(Duration::from_secs(2));
    let place = plug(desk, KEYBOARD, "keyboard in use")?;
    for key in ["u", "s", "b", "4", "2"] {
        desk.key(key)?;
    }
    desk.testapp("usb-typed", &format!("usb42{NOTES_LINE}"), Some(""))?;
    // One keyboard at a time, and the same one comes back.
    let spare = "usb-kbd,bus=usb-bus.0,port=1,id=spare";
    let spare_place = plug(desk, spare, "not used, there is a keyboard already")?;
    unplug(desk, "spare", &spare_place)?;
    unplug(desk, "keyboard", &place)?;
    plug(desk, KEYBOARD, "keyboard in use")?;
    desk.key("x")?;
    desk.testapp("usb-again", &format!("usb42x{NOTES_LINE}"), Some(""))?;
    let before = desk.close_tab(0)?;

    // Again and again, and no memory is lost.
    for _ in 0..ROUNDS {
        unplug(desk, "mouse", &port)?;
        plug(desk, MOUSE, "pointer in use")?;
    }
    desk.open_digit(TESTAPP)?;
    let after = desk.close_tab(0)?;
    if after.free != before.free {
        return Err(format!(
            "{} frames are free after plugging, and {} before",
            after.free, before.free
        ));
    }
    println!("{LABEL}: devices come, work and go; {ROUNDS} times without losing memory");
    desk.observer.check_latency(LABEL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_has_one_keyboard_and_no_ps2() {
        let mut args = vec!["-device".to_string(), "usb-kbd".into()];
        only_usb(&mut args).unwrap();
        assert!(args.contains(&"pc,i8042=off".to_string()));
        assert!(!args.contains(&"usb-kbd".to_string()));
        assert!(only_usb(&mut args).is_err());
    }
}
