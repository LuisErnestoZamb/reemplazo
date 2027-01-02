//! Ports and unknown devices, as the kernel meets them after the boot.

use usbwire::Error;
use usbwire::hotplug::{
    Identify, Identity, Kind, Next, PortEvent, PortWatch, SETTLE_TICKS, TRIES, device_left,
    hid_setup,
};

fn device(class: u8) -> Vec<u8> {
    vec![
        18, 1, 0x00, 0x02, class, 0, 0, 8, 0x27, 0x06, 0x01, 0x00, 0x34, 0x12, 0, 0, 0, 1,
    ]
}

/// One interface with an interrupt-IN endpoint, as QEMU's keyboard and mouse.
fn config(class: u8, subclass: u8, protocol: u8) -> Vec<u8> {
    vec![
        9, 2, 34, 0, 1, 1, 0, 0xA0, 50, // configuration
        9, 4, 0, 0, 1, class, subclass, protocol, 0, // interface
        9, 0x21, 0x11, 0x01, 0, 1, 0x22, 52, 0, // HID
        7, 5, 0x81, 3, 4, 0, 10, // endpoint
    ]
}

/// Answer every question from the two descriptors.
fn identify(device: &[u8], config: &[u8]) -> Result<Identity, Error> {
    let mut identify = Identify::new(5);
    for _ in 0..8 {
        let (setup, length) = identify.request();
        assert_eq!(usize::from(setup[6]) | usize::from(setup[7]) << 8, length);
        let source = match (setup[1], setup[3]) {
            (6, 1) => device,
            (6, 2) => config,
            (5, _) => {
                assert_eq!((setup[2], identify.address()), (5, 0));
                &[]
            }
            other => panic!("unexpected request {other:?}"),
        };
        match identify.answer(&source[..length.min(source.len())])? {
            Next::Ask => {}
            Next::Done(identity) => {
                assert_eq!(identify.address(), 5);
                return Ok(identity);
            }
        }
    }
    panic!("it never ends");
}

#[test]
fn a_device_arrives_once_it_stays() {
    let mut port = PortWatch::new();
    assert_eq!(port.sample(false, false, 0), None);
    assert_eq!(port.sample(true, true, 1), None);
    // It bounces: the wait starts again.
    assert_eq!(port.sample(true, true, 5), None);
    assert_eq!(port.sample(true, false, 1 + SETTLE_TICKS), None);
    assert_eq!(
        port.sample(true, false, 5 + SETTLE_TICKS),
        Some(PortEvent::Arrived)
    );
    assert_eq!(port.sample(true, false, 100), None);
    assert_eq!(port.sample(false, true, 101), Some(PortEvent::Left));
    assert_eq!(port.sample(false, false, 102), None);
}

#[test]
fn one_that_goes_before_it_settles_never_was_there() {
    let mut port = PortWatch::new();
    assert_eq!(port.sample(true, true, 1), None);
    assert_eq!(port.sample(false, true, 2), None);
    assert_eq!(port.sample(true, true, 1 + SETTLE_TICKS), None);
}

#[test]
fn a_swap_between_two_looks_is_seen() {
    let mut port = PortWatch::in_use();
    assert_eq!(port.sample(true, false, 1), None);
    assert_eq!(port.sample(true, true, 2), Some(PortEvent::Left));
    assert_eq!(port.sample(true, false, 3), None);
    assert_eq!(
        port.sample(true, false, 3 + SETTLE_TICKS),
        Some(PortEvent::Arrived)
    );
}

#[test]
fn a_device_that_does_not_answer_is_left_alone_until_it_is_unplugged() {
    let mut port = PortWatch::new();
    let mut now = 0;
    let mut arrivals = |port: &mut PortWatch| {
        let mut count = 0;
        for _ in 0..200 {
            now += 1;
            if port.sample(true, false, now) == Some(PortEvent::Arrived) {
                count += 1;
                port.failed();
            }
        }
        count
    };
    assert_eq!(arrivals(&mut port), TRIES);
    assert_eq!(port.sample(false, true, 1000), Some(PortEvent::Left));
    assert_eq!(arrivals(&mut port), TRIES);
}

#[test]
fn keyboards_and_mice_are_told_from_the_rest() {
    let keyboard = identify(&device(0), &config(3, 1, 1)).unwrap();
    assert!(matches!(keyboard.kind, Kind::Keyboard(_)));
    assert_eq!(
        (keyboard.vendor, keyboard.product, keyboard.revision),
        (0x0627, 1, 0x1234)
    );
    let mouse = identify(&device(0), &config(3, 1, 2)).unwrap();
    let Kind::Pointer(boot) = mouse.kind else {
        panic!("{mouse:?}");
    };
    assert_eq!((boot.endpoint.address, boot.config_value), (0x81, 1));
    let disk = identify(&device(0), &config(8, 6, 0x50)).unwrap();
    assert_eq!(
        (disk.class, disk.subclass, disk.protocol, disk.kind),
        (8, 6, 0x50, Kind::Other)
    );
    // The device's own class wins over its interfaces'.
    assert_eq!(identify(&device(9), &config(8, 6, 0)).unwrap().class, 9);
}

/// A keyboard of another brand: its media keys are on a second interface.
#[test]
fn a_keyboard_that_comes_later_tells_where_its_media_keys_may_be() {
    let plain = identify(&device(0), &config(3, 1, 1)).unwrap();
    assert_eq!(plain.consumers, [None; 4]);

    let mut both = config(3, 1, 1);
    both.extend([9, 4, 1, 0, 1, 3, 0, 0, 0]);
    both.extend([9, 0x21, 0x11, 0x01, 0, 1, 0x22, 25, 0]);
    both.extend([7, 5, 0x82, 3, 4, 0, 10]);
    (both[2], both[4]) = (both.len() as u8, 2);
    let keyboard = identify(&device(0), &both).unwrap();
    assert!(matches!(keyboard.kind, Kind::Keyboard(boot) if boot.interface_number == 0));
    let found: Vec<_> = keyboard.consumers.into_iter().flatten().collect();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].interface_number, found[0].endpoint.address),
        (1, 0x82)
    );
    assert_eq!(found[0].report_descriptor_length, 25);
}

#[test]
fn a_long_configuration_is_not_read_and_still_names_the_device() {
    let mut long = config(14, 1, 0);
    long[2..4].copy_from_slice(&700u16.to_le_bytes());
    let camera = identify(&device(0xEF), &long).unwrap();
    assert_eq!((camera.class, camera.kind), (0xEF, Kind::Other));
}

#[test]
fn answers_that_do_not_add_up_are_refused() {
    let good = config(3, 1, 1);
    assert_eq!(identify(&device(0)[..7], &good), Err(Error::Truncated));
    assert_eq!(identify(&device(0)[..17], &good), Err(Error::Truncated));
    assert_eq!(identify(&device(0), &good[..33]), Err(Error::Truncated));
    for (at, value) in [(0, 17), (1, 2), (7, 9), (17, 0)] {
        let mut bad = device(0);
        bad[at] = value;
        assert_eq!(identify(&bad, &good), Err(Error::Malformed), "byte {at}");
    }
    for (at, value) in [(0, 8), (1, 4), (2, 8)] {
        let mut bad = good.clone();
        bad[at] = value;
        assert_eq!(
            identify(&device(0), &bad),
            Err(Error::Malformed),
            "byte {at}"
        );
    }
    // The second answer is not the device of the first one.
    let mut identify = Identify::new(3);
    identify.answer(&device(0)[..8]).unwrap();
    identify.answer(&[]).unwrap();
    assert_eq!(identify.answer(&device(9)), Err(Error::Malformed));
}

#[test]
fn any_configuration_ends_without_a_panic() {
    // Every byte of the interfaces' part, with every value that matters.
    for at in 9..34 {
        for value in [0, 1, 2, 4, 5, 0x21, 0x80, 0xFF] {
            let mut odd = config(3, 1, 1);
            odd[at] = value;
            let _ = identify(&device(0), &odd);
        }
    }
}

#[test]
fn the_three_requests_of_a_boot_device() {
    assert_eq!(
        hid_setup(1, 2),
        [
            [0x00, 0x09, 1, 0, 0, 0, 0, 0],
            [0x21, 0x0B, 0, 0, 2, 0, 0, 0],
            [0x21, 0x0A, 0, 0, 2, 0, 0, 0],
        ]
    );
}

/// The kernel asks this about a failed transfer, and `sample` about the port:
/// a failure is forgiven only if the next look says that the device left.
#[test]
fn a_failure_is_forgiven_only_when_the_device_left() {
    assert!(
        !device_left(true, false),
        "a device that is there is at fault"
    );
    for (connected, changed) in [(true, false), (true, true), (false, false), (false, true)] {
        let left = PortWatch::in_use().sample(connected, changed, 1) == Some(PortEvent::Left);
        assert_eq!(device_left(connected, changed), left);
    }
}
