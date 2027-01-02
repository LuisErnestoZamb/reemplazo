//! Devices that come and go while the system runs: when a port's device
//! counts as there, and which questions tell what it is.
//!
//! Nothing here waits or touches hardware. The kernel samples its ports, sends
//! one request at a time and brings the answers, so that no step takes long.

use crate::consumer::{self, Candidate, MAX_CANDIDATES};
use crate::{
    BootKeyboard, BootMouse, DEVICE_DESCRIPTOR_LEN, DT_CONFIG, DT_DEVICE, DT_INTERFACE,
    DeviceDescriptor, Error, MAX_CONFIG_TOTAL, find_boot_keyboard, find_boot_mouse, parse_device,
};

/// How long a new device has to stay before it is spoken to: 100 ms
/// (USB 2.0 §7.1.7.3), in the kernel's 10 ms ticks.
pub const SETTLE_TICKS: u64 = 10;
/// How often a device that does not answer is reset and asked again.
pub const TRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortEvent {
    /// A device is there to be identified. Say [`PortWatch::failed`] if that
    /// does not work.
    Arrived,
    /// The device that was there is not any more.
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortState {
    Empty,
    Settling { until: u64 },
    Present,
}

/// Is the device that was in use on a port gone? A changed connection says so
/// even if there is a device: it is another one, or the same without its
/// address. A transfer that fails then is no fault of the device.
pub const fn device_left(connected: bool, changed: bool) -> bool {
    !connected || changed
}

/// One port, looked at now and then.
#[derive(Debug, Clone, Copy)]
pub struct PortWatch {
    state: PortState,
    tries: u8,
}

impl PortWatch {
    /// A port about whose device nothing is known: if there is one, it arrives.
    pub const fn new() -> Self {
        PortWatch {
            state: PortState::Empty,
            tries: 0,
        }
    }

    /// A port whose device is in use already.
    pub const fn in_use() -> Self {
        PortWatch {
            state: PortState::Present,
            tries: 0,
        }
    }

    /// `changed`: the connection changed since the last look, even if there is
    /// a device both times. Then it is another one, or the same without its
    /// address.
    pub fn sample(&mut self, connected: bool, changed: bool, now: u64) -> Option<PortEvent> {
        let settling = PortState::Settling {
            until: now.saturating_add(SETTLE_TICKS),
        };
        match self.state {
            PortState::Present if device_left(connected, changed) => {
                *self = Self::new();
                Some(PortEvent::Left)
            }
            PortState::Present => None,
            _ if !connected => {
                *self = Self::new();
                None
            }
            PortState::Empty => {
                self.state = settling;
                None
            }
            PortState::Settling { .. } if changed => {
                self.state = settling;
                None
            }
            PortState::Settling { until } if now >= until => {
                self.state = PortState::Present;
                Some(PortEvent::Arrived)
            }
            PortState::Settling { .. } => None,
        }
    }

    /// The device that arrived could not be identified. `true`: it arrives
    /// again. `false`: it is left alone until it is unplugged.
    pub fn failed(&mut self) -> bool {
        self.tries = self.tries.saturating_add(1);
        let again = self.tries < TRIES;
        if again {
            self.state = PortState::Empty;
        }
        again
    }
}

impl Default for PortWatch {
    fn default() -> Self {
        Self::new()
    }
}

/// A SETUP packet (USB 2.0 §9.3: bmRequestType, bRequest, wValue, wIndex,
/// wLength, all little-endian).
pub fn setup(bm: u8, request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    let ([v0, v1], [i0, i1]) = (value.to_le_bytes(), index.to_le_bytes());
    let [l0, l1] = length.to_le_bytes();
    [bm, request, v0, v1, i0, i1, l0, l1]
}

/// What the device is good for here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyboard(BootKeyboard),
    Pointer(BootMouse),
    /// Nothing that this system drives.
    Other,
}

/// What a device says that it is. Its texts and serial number are not asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub vendor: u16,
    pub product: u16,
    pub revision: u16,
    /// Of the device, or of its first interface if the device leaves it to them.
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub kind: Kind,
    /// Interfaces that may be a consumer control: media keys.
    pub consumers: [Option<Candidate>; MAX_CANDIDATES],
}

#[derive(Debug, Clone, Copy)]
enum Stage {
    /// The first 8 bytes of the device descriptor, at address 0.
    Head,
    Address,
    Device,
    ConfigHead,
    Config(usize),
}

/// What to do after an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Ask,
    Done(Identity),
}

/// The questions to a device that was just reset, in order.
#[derive(Debug, Clone)]
pub struct Identify {
    stage: Stage,
    new_address: u8,
    head: [u8; 8],
    device: Option<DeviceDescriptor>,
}

impl Identify {
    /// `new_address`: 1..=127, of no other device on the bus.
    pub fn new(new_address: u8) -> Self {
        Identify {
            stage: Stage::Head,
            new_address,
            head: [0; 8],
            device: None,
        }
    }

    /// Where the device listens now.
    pub fn address(&self) -> u8 {
        match self.stage {
            Stage::Head | Stage::Address => 0,
            _ => self.new_address,
        }
    }

    /// Of endpoint 0; 8 until the device says otherwise.
    pub fn max_packet(&self) -> u8 {
        match self.stage {
            Stage::Head => 8,
            _ => self.head[7],
        }
    }

    /// The next question, and how many bytes to read for it.
    pub fn request(&self) -> ([u8; 8], usize) {
        let descriptor = |kind: u8, length: usize| {
            let value = u16::from(kind) << 8;
            (setup(0x80, 0x06, value, 0, length as u16), length)
        };
        match self.stage {
            Stage::Head => descriptor(DT_DEVICE, 8),
            Stage::Address => (setup(0x00, 0x05, u16::from(self.new_address), 0, 0), 0),
            Stage::Device => descriptor(DT_DEVICE, DEVICE_DESCRIPTOR_LEN),
            Stage::ConfigHead => descriptor(DT_CONFIG, 9),
            Stage::Config(total) => descriptor(DT_CONFIG, total),
        }
    }

    /// The device's answer to [`Identify::request`], as long as it was.
    pub fn answer(&mut self, data: &[u8]) -> Result<Next, Error> {
        if data.len() < self.request().1 {
            return Err(Error::Truncated);
        }
        match self.stage {
            Stage::Head => {
                let head: [u8; 8] = data[..8].try_into().map_err(|_| Error::Truncated)?;
                let sound = usize::from(head[0]) == DEVICE_DESCRIPTOR_LEN
                    && head[1] == DT_DEVICE
                    && matches!(head[7], 8 | 16 | 32 | 64);
                if !sound {
                    return Err(Error::Malformed);
                }
                self.head = head;
                self.stage = Stage::Address;
            }
            Stage::Address => self.stage = Stage::Device,
            Stage::Device => {
                if data[..8] != self.head {
                    return Err(Error::Malformed);
                }
                self.device = Some(parse_device(data)?);
                self.stage = Stage::ConfigHead;
            }
            Stage::ConfigHead => {
                let total = usize::from(u16::from_le_bytes([data[2], data[3]]));
                if data[0] != 9 || data[1] != DT_CONFIG || total < 9 {
                    return Err(Error::Malformed);
                }
                if total > MAX_CONFIG_TOTAL {
                    // A camera, for example. Its name is enough.
                    return self.done(&[]);
                }
                self.stage = Stage::Config(total);
            }
            Stage::Config(total) => return self.done(&data[..total]),
        }
        Ok(Next::Ask)
    }

    fn done(&self, config: &[u8]) -> Result<Next, Error> {
        let device = self.device.ok_or(Error::Malformed)?;
        let (class, subclass, protocol) = match device.device_class {
            0 => first_interface(config).unwrap_or_default(),
            class => (class, device.device_subclass, device.device_protocol),
        };
        // A configuration that does not add up is never driven.
        let kind = match (find_boot_keyboard(config), find_boot_mouse(config)) {
            (Ok(keyboard), _) => Kind::Keyboard(keyboard),
            (Err(Error::NotBootKeyboard), Ok(mouse)) => Kind::Pointer(mouse),
            _ => Kind::Other,
        };
        Ok(Next::Done(Identity {
            vendor: device.vendor_id,
            product: device.product_id,
            revision: device.bcd_device,
            class,
            subclass,
            protocol,
            kind,
            consumers: consumer::candidates(config),
        }))
    }
}

/// Class, subclass and protocol of the first interface.
fn first_interface(mut config: &[u8]) -> Option<(u8, u8, u8)> {
    while let [len, kind, ..] = *config {
        let descriptor = config.get(..usize::from(len).max(2))?;
        if kind == DT_INTERFACE {
            return Some((
                *descriptor.get(5)?,
                *descriptor.get(6)?,
                *descriptor.get(7)?,
            ));
        }
        config = &config[descriptor.len()..];
    }
    None
}

/// What makes a boot keyboard or mouse send its reports: SET_CONFIGURATION,
/// SET_PROTOCOL to the boot one, SET_IDLE to only when something changes (HID
/// 1.11 §7.2). A mouse may refuse the last.
pub fn hid_setup(config_value: u8, interface: u8) -> [[u8; 8]; 3] {
    let interface = u16::from(interface);
    [
        setup(0x00, 0x09, u16::from(config_value), 0, 0),
        setup(0x21, 0x0B, 0, interface, 0),
        setup(0x21, 0x0A, 0, interface, 0),
    ]
}
