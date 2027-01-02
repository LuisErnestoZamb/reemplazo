//! Consumer-control interfaces (issue #33, phase B): the standard media keys
//! of usage page 0x0C, which need no table per keyboard model.
//!
//! Such an interface has no boot protocol, so its **report descriptor** says
//! where each key is. [`ConsumerKeys::parse`] reads that descriptor once and
//! keeps only the position of the usages that are a [`MediaKey`];
//! [`ConsumerKeys::decode`] then turns each report into actions.
//!
//! Everything in a descriptor is untrusted: every length and count has a
//! bound, and a descriptor that breaks a rule is refused whole.
//!
//! Sources: HID 1.11 §5.4-5.8 and §6.2.2 (items, report layout), HID Usage
//! Tables §15 (Consumer page).

use crate::hotplug::setup;
use crate::special::MediaKey;
use crate::{
    EndpointDescriptor, Error, HidPointer, MAX_REPORT_DESCRIPTOR_LEN, find_hid_interfaces,
    find_plain_hid_endpoint,
};

/// Usage page 0x0C, usage 0x01, as one 32-bit usage.
const CONSUMER_CONTROL: u32 = 0x000C_0001;
/// How many usages have an action.
const KEY_COUNT: usize = 6;
/// The usages that have an action.
const KEYS: [(u32, MediaKey); KEY_COUNT] = [
    (0x000C_006F, MediaKey::BrightnessUp),
    (0x000C_0070, MediaKey::BrightnessDown),
    (0x000C_00B8, MediaKey::Eject),
    (0x000C_00E2, MediaKey::Mute),
    (0x000C_00E9, MediaKey::VolumeUp),
    (0x000C_00EA, MediaKey::VolumeDown),
];

/// A full-speed interrupt packet, report ID included.
const MAX_REPORT_BITS: u32 = 64 * 8;
const MAX_FIELDS: usize = 8;
const MAX_REPORT_IDS: usize = 16;
const MAX_USAGE_RANGES: usize = 64;
const MAX_PUSHES: usize = 4;
const MAX_COLLECTION_DEPTH: u8 = 16;

/// How many interfaces of one device are looked at.
pub const MAX_CANDIDATES: usize = 4;

/// An interface that may be a consumer control. Only its report descriptor
/// tells: [`ConsumerKeys::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub interface_number: u8,
    pub endpoint: EndpointDescriptor,
    /// Never 0 and at most [`MAX_REPORT_DESCRIPTOR_LEN`].
    pub report_descriptor_length: u16,
}

/// The HID interfaces of a configuration that have no boot protocol, a usable
/// endpoint and a report descriptor. A configuration that breaks a rule has
/// none.
pub fn candidates(config: &[u8]) -> [Option<Candidate>; MAX_CANDIDATES] {
    let mut interfaces = [HidPointer {
        interface_number: 0,
        protocol: 0,
        report_descriptor_length: 0,
    }; MAX_CANDIDATES];
    let mut found = [None; MAX_CANDIDATES];
    let count = find_hid_interfaces(config, &mut interfaces).unwrap_or(0);
    for (slot, interface) in found.iter_mut().zip(&interfaces[..count]) {
        if interface.protocol != 0 || interface.report_descriptor_length == 0 {
            continue;
        }
        *slot = find_plain_hid_endpoint(config, interface.interface_number)
            .ok()
            .map(|endpoint| Candidate {
                interface_number: interface.interface_number,
                endpoint,
                report_descriptor_length: interface.report_descriptor_length,
            });
    }
    found
}

/// Asks the [`candidates`] in order which one is a consumer control, one
/// request at a time, for a caller that cannot wait for an answer.
#[derive(Debug, Clone, Copy)]
pub struct Search {
    candidates: [Option<Candidate>; MAX_CANDIDATES],
}

impl Search {
    /// Interfaces whose report descriptor has more than `longest` bytes are
    /// left out.
    pub fn new(mut candidates: [Option<Candidate>; MAX_CANDIDATES], longest: usize) -> Self {
        for slot in &mut candidates {
            *slot = slot.filter(|c| usize::from(c.report_descriptor_length) <= longest);
        }
        Search { candidates }
    }

    /// The next question, and how many bytes to read for it. `None`: there is
    /// no interface left.
    pub fn request(&self) -> Option<([u8; 8], usize)> {
        let candidate = self.candidates.iter().flatten().next()?;
        let length = candidate.report_descriptor_length;
        // GET_DESCRIPTOR(report) goes to the interface (HID 1.11 §7.1.1).
        let interface = u16::from(candidate.interface_number);
        let request = setup(0x81, 0x06, 0x2200, interface, length);
        Some((request, usize::from(length)))
    }

    /// The device's answer to [`Search::request`], as long as it was: the
    /// consumer control and where its reports come from, or the interface that
    /// is none and why. `None` when nothing was asked.
    pub fn answer(
        &mut self,
        data: &[u8],
    ) -> Option<Result<(ConsumerKeys, EndpointDescriptor), (u8, Error)>> {
        let candidate = self.candidates.iter_mut().find_map(Option::take)?;
        let keys = if data.len() == usize::from(candidate.report_descriptor_length) {
            ConsumerKeys::parse(data)
        } else {
            Err(Error::Truncated)
        };
        Some(
            keys.map(|keys| (keys, candidate.endpoint))
                .map_err(|why| (candidate.interface_number, why)),
        )
    }
}

/// One input field with at least one media key.
#[derive(Clone, Copy)]
struct Field {
    report_id: u8,
    /// Position of the first element, after the report ID byte.
    offset: u32,
    /// Bits per element.
    size: u32,
    count: u32,
    /// One bit per key; otherwise each element holds the value of one key.
    variable: bool,
    /// For each of [`KEYS`]: its element (variable) or its value (array).
    at: [Option<u32>; KEY_COUNT],
    /// Bit `k`: `KEYS[k]` was down in the last report.
    held: u8,
}

impl Field {
    /// Which of [`KEYS`] are down. The caller checked the payload's length.
    fn down(&self, payload: &[u8]) -> u8 {
        let mut down = 0;
        for (k, at) in self.at.iter().enumerate() {
            let Some(at) = *at else { continue };
            let pressed = if self.variable {
                bits(payload, self.offset + at, 1) == 1
            } else {
                (0..self.count).any(|i| bits(payload, self.offset + i * self.size, self.size) == at)
            };
            down |= u8::from(pressed) << k;
        }
        down
    }
}

/// Read `size` (at most 32) bits, least significant first (HID 1.11 §5.8).
/// Bits past the end read as zero.
fn bits(payload: &[u8], offset: u32, size: u32) -> u32 {
    (0..size).fold(0, |value, i| {
        let bit = offset + i;
        let byte = payload.get((bit / 8) as usize).copied().unwrap_or(0);
        value | u32::from(byte >> (bit % 8) & 1) << i
    })
}

/// The media keys of one consumer-control interface, and which are held.
pub struct ConsumerKeys {
    fields: [Option<Field>; MAX_FIELDS],
    /// Reports start with an ID byte.
    has_ids: bool,
}

impl ConsumerKeys {
    /// Read a report descriptor.
    ///
    /// Only fields inside a Consumer Control application collection count. A
    /// valid descriptor without any known media key there is
    /// [`Error::NoMediaKeys`].
    pub fn parse(desc: &[u8]) -> Result<Self, Error> {
        if desc.is_empty() || desc.len() > usize::from(MAX_REPORT_DESCRIPTOR_LEN) {
            return Err(Error::Malformed);
        }
        let mut parser = Parser::new();
        let mut rest = desc;
        while let Some((&prefix, tail)) = rest.split_first() {
            if prefix == 0xFE {
                return Err(Error::Malformed); // long item: none is defined
            }
            let len = [0, 1, 2, 4][usize::from(prefix & 3)];
            if tail.len() < len {
                return Err(Error::Truncated);
            }
            let (data, next) = tail.split_at(len);
            parser.item(prefix & 0xFC, data)?;
            rest = next;
        }
        if parser.depth != 0 {
            return Err(Error::Malformed); // a collection never ends
        }
        if parser.keys.fields[0].is_none() {
            return Err(Error::NoMediaKeys);
        }
        Ok(parser.keys)
    }

    /// Read one report and return the actions newly asked for. A held key
    /// acts once.
    ///
    /// A report too short for its fields is refused and changes nothing. A
    /// report whose ID has no media key gives no action.
    pub fn decode(&mut self, report: &[u8]) -> Result<[Option<MediaKey>; KEY_COUNT], Error> {
        let (&first, tail) = report.split_first().ok_or(Error::Truncated)?;
        let (id, payload) = if self.has_ids {
            (first, tail)
        } else {
            (0, report)
        };
        let ours = |field: &&mut Field| field.report_id == id;
        let short = |field: &mut Field| {
            (field.offset + field.size * field.count).div_ceil(8) as usize > payload.len()
        };
        if self.fields.iter_mut().flatten().filter(ours).any(short) {
            return Err(Error::Truncated);
        }
        let mut actions = [None; KEY_COUNT];
        for field in self.fields.iter_mut().flatten().filter(ours) {
            let down = field.down(payload);
            for (k, (_, key)) in KEYS.iter().enumerate() {
                if down & !field.held & (1 << k) != 0 {
                    actions[k] = Some(*key);
                }
            }
            field.held = down;
        }
        Ok(actions)
    }
}

/// The global items a field needs (HID 1.11 §6.2.2.7).
#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    /// Sign-extended, as the specification says.
    logical_min: i32,
    /// Not sign-extended: many descriptors write 255 as one byte. Used only
    /// with a minimum that is not negative.
    logical_max: u32,
    size: u32,
    count: u32,
    report_id: u8,
}

/// A usage as written: a short one takes its page at the main item.
#[derive(Clone, Copy)]
struct Usage {
    value: u32,
    has_page: bool,
}

impl Usage {
    fn full(self, page: u32) -> u32 {
        if self.has_page {
            self.value
        } else {
            page << 16 | self.value
        }
    }
}

struct Parser {
    keys: ConsumerKeys,
    globals: Globals,
    pushed: [Globals; MAX_PUSHES],
    push_count: usize,
    /// Local items, cleared by every main item.
    usages: [Option<(Usage, Usage)>; MAX_USAGE_RANGES],
    usage_count: usize,
    usage_min: Option<Usage>,
    usage_max: Option<Usage>,
    depth: u8,
    /// Depth outside the open Consumer Control collection.
    consumer_from: Option<u8>,
    /// Input bits so far, for each report ID.
    lengths: [(u8, u32); MAX_REPORT_IDS],
    length_count: usize,
}

impl Parser {
    fn new() -> Self {
        Parser {
            keys: ConsumerKeys {
                fields: [None; MAX_FIELDS],
                has_ids: false,
            },
            globals: Globals::default(),
            pushed: [Globals::default(); MAX_PUSHES],
            push_count: 0,
            usages: [None; MAX_USAGE_RANGES],
            usage_count: 0,
            usage_min: None,
            usage_max: None,
            depth: 0,
            consumer_from: None,
            lengths: [(0, 0); MAX_REPORT_IDS],
            length_count: 0,
        }
    }

    /// One short item; `tag` is its prefix without the size bits.
    fn item(&mut self, tag: u8, data: &[u8]) -> Result<(), Error> {
        let value = data.iter().rev().fold(0u32, |v, b| v << 8 | u32::from(*b));
        let usage = Usage {
            value,
            has_page: data.len() == 4,
        };
        match tag {
            // Main items.
            0x80 => self.input(value)?,
            0x90 | 0xB0 => {} // Output, Feature: not in input reports
            0xA0 => self.open_collection(value)?,
            0xC0 => {
                self.depth = self.depth.checked_sub(1).ok_or(Error::Malformed)?;
                if self.consumer_from == Some(self.depth) {
                    self.consumer_from = None;
                }
            }
            // Global items.
            0x04 if value <= 0xFFFF => self.globals.page = value,
            0x14 => {
                self.globals.logical_min = match data.len() {
                    1 => i32::from(value as u8 as i8),
                    2 => i32::from(value as u16 as i16),
                    _ => value as i32,
                }
            }
            0x24 => self.globals.logical_max = value,
            0x34 | 0x44 | 0x54 | 0x64 => {} // physical range, unit
            0x74 => self.globals.size = value,
            0x84 => self.set_report_id(value)?,
            0x94 => self.globals.count = value,
            0xA4 => {
                *self
                    .pushed
                    .get_mut(self.push_count)
                    .ok_or(Error::Malformed)? = self.globals;
                self.push_count += 1;
            }
            0xB4 => {
                self.push_count = self.push_count.checked_sub(1).ok_or(Error::Malformed)?;
                self.globals = self.pushed[self.push_count];
            }
            // Local items.
            0x08 => self.add_usages(usage, usage)?,
            0x18 if self.usage_min.is_none() => self.usage_min = Some(usage),
            0x28 if self.usage_max.is_none() => self.usage_max = Some(usage),
            0x38 | 0x48 | 0x58 | 0x78 | 0x88 | 0x98 => {} // designators, strings
            // Delimiters (alternative usages), reserved items, or a second
            // usage minimum or maximum without its pair.
            _ => return Err(Error::Malformed),
        }
        if tag & 0x0C == 0 {
            self.end_main_item()?;
        } else if let (Some(min), Some(max)) = (self.usage_min, self.usage_max) {
            self.usage_min = None;
            self.usage_max = None;
            self.add_usages(min, max)?;
        }
        Ok(())
    }

    fn end_main_item(&mut self) -> Result<(), Error> {
        if self.usage_min.is_some() || self.usage_max.is_some() {
            return Err(Error::Malformed); // half a range
        }
        self.usage_count = 0;
        Ok(())
    }

    fn add_usages(&mut self, min: Usage, max: Usage) -> Result<(), Error> {
        if min.has_page != max.has_page
            || min.value > max.value
            || min.value >> 16 != max.value >> 16
        {
            return Err(Error::Malformed);
        }
        let slot = self.usages.get_mut(self.usage_count);
        *slot.ok_or(Error::Malformed)? = Some((min, max));
        self.usage_count += 1;
        Ok(())
    }

    /// Position of a usage in the local list.
    fn index_of(&self, wanted: u32) -> Option<u32> {
        let mut before = 0u32;
        for (min, max) in self.usages[..self.usage_count].iter().flatten() {
            let (min, max) = (min.full(self.globals.page), max.full(self.globals.page));
            if (min..=max).contains(&wanted) {
                return Some(before + (wanted - min));
            }
            // A range stays in one page: at most 64 × 65536 in all.
            before += max - min + 1;
        }
        None
    }

    fn set_report_id(&mut self, value: u32) -> Result<(), Error> {
        // Every report has an ID or none has; 0 is reserved.
        let unnumbered = !self.keys.has_ids && self.length_count > 0;
        if !(1..=255).contains(&value) || unnumbered {
            return Err(Error::Malformed);
        }
        self.globals.report_id = value as u8;
        self.keys.has_ids = true;
        Ok(())
    }

    fn open_collection(&mut self, kind: u32) -> Result<(), Error> {
        if self.depth == MAX_COLLECTION_DEPTH {
            return Err(Error::Malformed);
        }
        let application = kind == 1;
        if application && self.consumer_from.is_none() && self.index_of(CONSUMER_CONTROL) == Some(0)
        {
            self.consumer_from = Some(self.depth);
        }
        self.depth += 1;
        Ok(())
    }

    fn input(&mut self, flags: u32) -> Result<(), Error> {
        let g = self.globals;
        let total = g.size.checked_mul(g.count).ok_or(Error::Malformed)?;
        if total == 0 || self.depth == 0 {
            return Err(Error::Malformed);
        }
        let offset = self.reserve(total)?;
        let constant = flags & 1 != 0;
        let variable = flags & 2 != 0;
        // A variable of several bits is a level, not a key.
        if constant || self.consumer_from.is_none() || (variable && g.size != 1) {
            return Ok(());
        }
        let mut at = [None; KEY_COUNT];
        if variable {
            for (slot, (usage, _)) in at.iter_mut().zip(KEYS) {
                *slot = self.index_of(usage).filter(|i| *i < g.count);
            }
        } else {
            let min = u32::try_from(g.logical_min).map_err(|_| Error::Malformed)?;
            if g.size > 32 || g.logical_max < min {
                return Err(Error::Malformed);
            }
            for (slot, (usage, _)) in at.iter_mut().zip(KEYS) {
                *slot = self
                    .index_of(usage)
                    .and_then(|i| min.checked_add(i))
                    .filter(|v| *v <= g.logical_max);
            }
        }
        if at.iter().all(Option::is_none) {
            return Ok(());
        }
        let slot = self.keys.fields.iter_mut().find(|f| f.is_none());
        *slot.ok_or(Error::Malformed)? = Some(Field {
            report_id: g.report_id,
            offset,
            size: g.size,
            count: g.count,
            variable,
            at,
            held: 0,
        });
        Ok(())
    }

    /// Take `bits` of the current report; returns where they start.
    fn reserve(&mut self, bits: u32) -> Result<u32, Error> {
        let id = self.globals.report_id;
        if self.keys.has_ids && id == 0 {
            return Err(Error::Malformed); // a Pop went back to no ID
        }
        let known = self.lengths[..self.length_count]
            .iter()
            .position(|(known, _)| *known == id);
        let i = match known {
            Some(i) => i,
            None => {
                *self
                    .lengths
                    .get_mut(self.length_count)
                    .ok_or(Error::Malformed)? = (id, 0);
                self.length_count += 1;
                self.length_count - 1
            }
        };
        let offset = self.lengths[i].1;
        let limit = MAX_REPORT_BITS - if self.keys.has_ids { 8 } else { 0 };
        let end = offset.checked_add(bits).filter(|end| *end <= limit);
        self.lengths[i].1 = end.ok_or(Error::Malformed)?;
        Ok(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// One eject bit and seven of padding. Written for this test from what
    /// issue #33 says of the Apple keyboard, not captured from it.
    const EJECT: &[u8] = &[
        0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, // Consumer Control
        0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x09, 0xB8, 0x81, 0x02, // eject
        0x95, 0x07, 0x81, 0x01, 0xC0, // padding
    ];

    /// The common shape on other keyboards: one 16-bit usage, report ID 3.
    const ARRAY: &[u8] = &[
        0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x03, // ID 3
        0x15, 0x00, 0x26, 0x3C, 0x02, 0x19, 0x00, 0x2A, 0x3C, 0x02, // 0..=0x23C
        0x75, 0x10, 0x95, 0x01, 0x81, 0x00, 0xC0,
    ];

    /// The shape issue #33 gives for `05ac:021b`: keyboard, trackpad,
    /// consumer control. `(protocol, packet size, report descriptor length)`
    /// for each interface; the lengths are made up.
    const APPLE: [(u8, u8, u8); 3] = [(1, 10, 75), (2, 64, 52), (0, 1, 23)];

    fn configuration(interfaces: &[(u8, u8, u8)]) -> Vec<u8> {
        let mut config = std::vec![9, 2, 0, 0, interfaces.len() as u8, 1, 0, 0xA0, 50];
        for (n, (protocol, packet, report)) in interfaces.iter().enumerate() {
            let n = n as u8;
            config.extend([9, 4, n, 0, 1, 3, u8::from(*protocol != 0), *protocol, 0]);
            config.extend([9, 0x21, 0x11, 1, 0, 1, 0x22, *report, 0]);
            config.extend([7, 5, 0x81 + n, 3, *packet, 0, 10]);
        }
        config[2] = config.len() as u8;
        config
    }

    #[test]
    fn only_the_interface_without_boot_protocol_is_a_candidate() {
        let config = configuration(&APPLE);
        let found: Vec<_> = candidates(&config).into_iter().flatten().collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].interface_number, 2);
        assert_eq!(found[0].endpoint.address, 0x83);
        assert_eq!(found[0].endpoint.max_packet_size, 1);
        assert_eq!(found[0].report_descriptor_length, 23);
        // Asking for one that has a boot protocol finds nothing.
        for n in [0, 1, 3] {
            assert_eq!(
                find_plain_hid_endpoint(&config, n),
                Err(Error::NoInterruptIn)
            );
        }
        // A keyboard alone, as QEMU's.
        assert_eq!(
            candidates(&configuration(&APPLE[..1])),
            [None; MAX_CANDIDATES]
        );
    }

    #[test]
    fn a_broken_interface_is_no_candidate() {
        let good = configuration(&APPLE);
        let last = good.len() - 25; // the third interface
        for (at, value) in [
            (last + 3, 1),       // another alternate setting
            (last + 4, 2),       // an endpoint that is not there
            (last + 5, 0xFF),    // not HID
            (last + 9 + 7, 0),   // no report descriptor
            (last + 18 + 2, 3),  // OUT
            (last + 18 + 3, 2),  // bulk
            (last + 18 + 4, 0),  // empty packets
            (last + 18 + 4, 65), // larger than full speed allows
            (last + 18 + 6, 0),  // no interval
        ] {
            let mut config = good.clone();
            config[at] = value;
            assert_eq!(candidates(&config), [None; MAX_CANDIDATES], "{at} {value}");
        }
        for cut in 0..good.len() {
            assert_eq!(candidates(&good[..cut]), [None; MAX_CANDIDATES]);
        }
    }

    fn candidate(interface_number: u8, length: usize) -> Option<Candidate> {
        Some(Candidate {
            interface_number,
            endpoint: EndpointDescriptor {
                address: 0x80 | interface_number,
                attributes: 3,
                max_packet_size: 8,
                interval: 10,
            },
            report_descriptor_length: length as u16,
        })
    }

    #[test]
    fn a_search_asks_each_interface_until_one_has_media_keys() {
        // Vendor page: valid, and not a consumer control.
        let vendor = [0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xC0];
        let all = [
            candidate(1, vendor.len()),
            None,
            candidate(2, 300), // longer than the caller can read
            candidate(3, ARRAY.len()),
        ];
        let mut search = Search::new(all, 256);
        let (request, length) = search.request().unwrap();
        assert_eq!((request, length), ([0x81, 6, 0, 0x22, 1, 0, 8, 0], 8));
        assert!(matches!(
            search.answer(&vendor),
            Some(Err((1, Error::NoMediaKeys)))
        ));
        let (request, length) = search.request().unwrap();
        assert_eq!((request[4], length), (3, ARRAY.len()));
        let Some(Ok((mut keys, endpoint))) = search.answer(ARRAY) else {
            panic!("the third interface is a consumer control");
        };
        assert_eq!(endpoint.address, 0x83);
        assert_eq!(step(&mut keys, &[3, 0x6F, 0]), [MediaKey::BrightnessUp]);
        assert_eq!(search.request(), None);
        assert!(search.answer(ARRAY).is_none());
    }

    #[test]
    fn a_search_refuses_an_answer_of_another_length() {
        for data in [&EJECT[..EJECT.len() - 1], &[], ARRAY] {
            let mut search = Search::new([candidate(1, EJECT.len()), None, None, None], 256);
            assert!(matches!(
                search.answer(data),
                Some(Err((1, Error::Truncated)))
            ));
            assert_eq!(search.request(), None);
        }
    }

    fn wrap(body: &[u8]) -> Vec<u8> {
        let mut desc = EJECT[..6].to_vec();
        desc.extend_from_slice(body);
        desc.push(0xC0);
        desc
    }

    fn refusal(desc: &[u8]) -> Option<Error> {
        ConsumerKeys::parse(desc).err()
    }

    fn step(keys: &mut ConsumerKeys, report: &[u8]) -> Vec<MediaKey> {
        keys.decode(report).unwrap().into_iter().flatten().collect()
    }

    #[test]
    fn eject_bit_acts_once_per_press() {
        let mut keys = ConsumerKeys::parse(EJECT).unwrap();
        assert_eq!(step(&mut keys, &[0]), []);
        assert_eq!(step(&mut keys, &[1]), [MediaKey::Eject]);
        assert_eq!(step(&mut keys, &[1]), []);
        assert_eq!(step(&mut keys, &[0xFE]), []); // padding is not a key
        assert_eq!(step(&mut keys, &[1]), [MediaKey::Eject]);
    }

    #[test]
    fn array_gives_every_standard_code_its_action() {
        for (usage, action) in [
            (0x6F, MediaKey::BrightnessUp),
            (0x70, MediaKey::BrightnessDown),
            (0xB8, MediaKey::Eject),
            (0xE2, MediaKey::Mute),
            (0xE9, MediaKey::VolumeUp),
            (0xEA, MediaKey::VolumeDown),
        ] {
            let mut keys = ConsumerKeys::parse(ARRAY).unwrap();
            assert_eq!(step(&mut keys, &[3, usage, 0]), [action]);
            assert_eq!(step(&mut keys, &[3, usage, 0]), []);
        }
        let mut keys = ConsumerKeys::parse(ARRAY).unwrap();
        assert_eq!(step(&mut keys, &[3, 0xCD, 0]), []); // play: no action
        assert_eq!(step(&mut keys, &[3, 0xE9, 1]), []); // 0x1E9 is not 0xE9
        assert_eq!(step(&mut keys, &[4, 0xE9, 0]), []); // another report
    }

    #[test]
    fn bitmap_order_and_listed_array_values_follow_the_usage_list() {
        let bitmap = wrap(&[
            0x09, 0xCD, 0x09, 0xE2, 0x09, 0xEA, 0x09, 0xE9, // play, mute, down, up
            0x75, 0x01, 0x95, 0x04, 0x81, 0x06, 0x81, 0x01,
        ]);
        let mut keys = ConsumerKeys::parse(&bitmap).unwrap();
        assert_eq!(step(&mut keys, &[0b0001]), []);
        assert_eq!(step(&mut keys, &[0b0010]), [MediaKey::Mute]);
        assert_eq!(
            step(&mut keys, &[0b1110]),
            [MediaKey::VolumeUp, MediaKey::VolumeDown]
        );

        // Two 4-bit slots; value 1 is the first usage of the list.
        let array = wrap(&[
            0x15, 0x01, 0x25, 0x02, 0x09, 0xB8, 0x09, 0xE2, 0x75, 0x04, 0x95, 0x02, 0x81, 0x00,
        ]);
        let mut keys = ConsumerKeys::parse(&array).unwrap();
        assert_eq!(step(&mut keys, &[0x20]), [MediaKey::Mute]);
        assert_eq!(step(&mut keys, &[0x12]), [MediaKey::Eject]);
        assert_eq!(step(&mut keys, &[0x03]), []); // above the maximum
    }

    #[test]
    fn a_usage_outside_the_logical_range_or_count_is_not_a_key() {
        // Array: eject is value 0xB8, above the maximum 0x10.
        let array = wrap(&[
            0x15, 0x00, 0x25, 0x10, 0x19, 0x00, 0x29, 0xFF, 0x75, 0x08, 0x95, 0x01, 0x81, 0x00,
        ]);
        assert_eq!(refusal(&array), Some(Error::NoMediaKeys));
        // Bitmap: two usages, one bit.
        let bitmap = wrap(&[0x09, 0xCD, 0x09, 0xB8, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02]);
        assert_eq!(refusal(&bitmap), Some(Error::NoMediaKeys));
    }

    #[test]
    fn push_pop_and_four_byte_usages() {
        let desc = wrap(&[
            0x75, 0x01, 0x95, 0x01, 0xA4, // push: consumer page, one bit
            0x05, 0x01, 0x0B, 0xB8, 0x00, 0x0C, 0x00, 0x81, 0x02, // 0x000C00B8
            0x09, 0xE2, 0x81, 0x02, // 0xE2 of the desktop page: not mute
            0xB4, 0x09, 0xE2, 0x81, 0x02, // back on the consumer page: mute
        ]);
        let mut keys = ConsumerKeys::parse(&desc).unwrap();
        assert_eq!(step(&mut keys, &[0b010]), []);
        assert_eq!(step(&mut keys, &[0b111]), [MediaKey::Eject, MediaKey::Mute]);
    }

    #[test]
    fn another_collection_moves_the_offset_but_gives_no_keys() {
        let mut desc = std::vec![
            0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, // Keyboard
            0x05, 0x0C, 0x09, 0xE2, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, // mute, not ours
            0x95, 0x07, 0x81, 0x01, 0xC0,
        ];
        assert_eq!(refusal(&desc), Some(Error::NoMediaKeys));
        desc.extend_from_slice(EJECT);
        let mut keys = ConsumerKeys::parse(&desc).unwrap();
        assert_eq!(step(&mut keys, &[1, 0]), []);
        assert_eq!(step(&mut keys, &[0, 1]), [MediaKey::Eject]);
    }

    #[test]
    fn a_short_report_is_refused_and_keeps_the_held_state() {
        let mut keys = ConsumerKeys::parse(ARRAY).unwrap();
        assert_eq!(step(&mut keys, &[3, 0xB8, 0]), [MediaKey::Eject]);
        for short in [&[][..], &[3], &[3, 0]] {
            assert_eq!(keys.decode(short), Err(Error::Truncated));
        }
        assert_eq!(step(&mut keys, &[3, 0xB8, 0]), []);
    }

    #[test]
    fn malformed_descriptors_are_refused() {
        let bodies: &[&[u8]] = &[
            &[0xFE, 0x00, 0x00],                               // long item
            &[0xA9, 0x01],                                     // delimiter
            &[0x0C],                                           // reserved type
            &[0xB4],                                           // pop without push
            &[0xA4, 0xA4, 0xA4, 0xA4, 0xA4],                   // too many pushes
            &[0x85, 0x00],                                     // report ID 0
            &[0x09, 0xB8, 0x75, 0x01, 0x81, 0x02],             // no count
            &[0x09, 0xB8, 0x95, 0x01, 0x81, 0x02],             // no size
            &[0x19, 0xB8, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02], // half a range
            &[0x19, 0xB8, 0x29, 0xB7],                         // backwards range
            &[0x75, 0x01, 0x96, 0x01, 0x02, 0x81, 0x01],       // 513 bits
            &[
                0x77, 0xFF, 0xFF, 0xFF, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x81, 0x01,
            ], // size × count overflows
            &[0x75, 0x01, 0x95, 0x01, 0x81, 0x01, 0x85, 0x01], // ID after a field
            &[0xA4, 0x85, 0x01, 0xB4, 0x75, 0x01, 0x95, 0x01, 0x81, 0x01], // pop back to no ID
            &[
                0x15, 0xFF, 0x25, 0x01, 0x09, 0xB8, 0x75, 0x08, 0x95, 0x01, 0x81, 0x00,
            ], // negative array
            &[0xC0],                                           // one end too many
        ];
        for body in bodies {
            assert_eq!(refusal(&wrap(body)), Some(Error::Malformed), "{body:02x?}");
        }
        assert_eq!(refusal(&[]), Some(Error::Malformed));
        assert_eq!(refusal(&EJECT[..EJECT.len() - 1]), Some(Error::Malformed));
        assert_eq!(refusal(&[0x05]), Some(Error::Truncated));
        assert_eq!(refusal(&[0x07, 0, 0, 0]), Some(Error::Truncated));
    }

    #[test]
    fn every_bound_holds_at_its_limit() {
        // Descriptor length: harmless "unit exponent" items as filler.
        let mut long = [0x54].repeat(1024 - EJECT.len());
        long.extend_from_slice(EJECT);
        assert_eq!(refusal(&long), None);
        long.insert(0, 0x54);
        assert_eq!(refusal(&long), Some(Error::Malformed));

        let one_bit = [0x75, 0x01, 0x95, 0x01];
        let body = |item: &[u8], times: usize| {
            let mut body = one_bit.to_vec();
            body.extend(item.repeat(times));
            body
        };
        let field = [0x09, 0xB8, 0x81, 0x02];
        assert_eq!(refusal(&wrap(&body(&field, MAX_FIELDS))), None);
        assert_eq!(
            refusal(&wrap(&body(&field, MAX_FIELDS + 1))),
            Some(Error::Malformed)
        );
        let usages = |n| {
            let mut body = body(&[0x09, 0xB8], n);
            body.extend_from_slice(&[0x81, 0x02]);
            refusal(&wrap(&body))
        };
        assert_eq!(usages(MAX_USAGE_RANGES), None);
        assert_eq!(usages(MAX_USAGE_RANGES + 1), Some(Error::Malformed));

        let ids = |n: u8| {
            let mut body = one_bit.to_vec();
            for id in 1..=n {
                body.extend_from_slice(&[0x85, id, 0x09, if id == 1 { 0xB8 } else { 0 }]);
                body.extend_from_slice(&[0x81, 0x02]);
            }
            refusal(&wrap(&body))
        };
        assert_eq!(ids(MAX_REPORT_IDS as u8), None);
        assert_eq!(ids(MAX_REPORT_IDS as u8 + 1), Some(Error::Malformed));

        let nested = |n: usize| {
            let mut desc = [0xA1, 0x00].repeat(n);
            desc.extend(EJECT);
            desc.extend([0xC0].repeat(n));
            refusal(&desc)
        };
        assert_eq!(nested(usize::from(MAX_COLLECTION_DEPTH) - 1), None);
        assert_eq!(
            nested(usize::from(MAX_COLLECTION_DEPTH)),
            Some(Error::Malformed)
        );
    }

    /// Cut, changed and random descriptors: any answer but a panic.
    #[test]
    fn hostile_descriptors_never_panic() {
        let try_all = |desc: &[u8]| {
            if let Ok(mut keys) = ConsumerKeys::parse(desc) {
                for len in 0..=64 {
                    let _ = keys.decode(&[0xFF; 64][..len]);
                    let _ = keys.decode(&[0x03; 64][..len]);
                }
            }
        };
        for base in [EJECT, ARRAY] {
            for cut in 0..base.len() {
                assert!(ConsumerKeys::parse(&base[..cut]).is_err());
            }
            for i in 0..base.len() {
                for byte in 0..=255 {
                    let mut desc = base.to_vec();
                    desc[i] = byte;
                    try_all(&desc);
                }
            }
        }
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as u8
        };
        for _ in 0..20_000 {
            let body: Vec<u8> = (0..random() % 48).map(|_| random()).collect();
            try_all(&body);
            try_all(&wrap(&body));
        }
    }
}
