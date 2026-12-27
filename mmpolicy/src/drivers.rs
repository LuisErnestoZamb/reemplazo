//! What the Drivers program shows about the drivers that the system asks for
//! (issue #44), and the record in which the kernel tells it: system call 82.

/// Where a device's driver is on its way here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// Nobody asked for one: the list was not sent.
    NotAsked = 0,
    Searching = 1,
    Preparing = 2,
    Downloading = 3,
    Checking = 4,
    /// Checked, but the disk did not store it yet. The system tries again, and
    /// so does a yes of the person.
    Waiting = 5,
    /// On the disk, and checked in this boot. Whether it runs is in the answer of
    /// `driver_info`.
    Stored = 6,
    /// Not used, for the record's reason.
    Refused = 7,
    /// The service says that nobody will write it.
    Unsupported = 8,
    /// The person said no to this build.
    Declined = 9,
}

/// Why a driver is not used, or why the search does not go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    None = 0,
    /// The service did not answer; it is asked again later.
    NoAnswer = 1,
    /// The credential is not good any more: only a new sign-in helps.
    SignIn = 2,
    /// The service does not take the request, or says something else.
    Service = 3,
    /// This system has no key to check any driver with.
    NoKey = 4,
    /// The disk has no partition for drivers.
    NoPlace = 5,
    /// The partition is full.
    NoRoom = 6,
    /// The disk did not read or write.
    Disk = 7,
    /// The file is not as long as the service said.
    Size = 8,
    /// There are revoked drivers that this system does not know of.
    Revocations = 9,
    /// It is another driver than the one offered.
    Other = 10,
    /// Not a package, or one that does not add up.
    Format = 11,
    /// Signed with a key this system does not know, or that was revoked.
    Key = 12,
    Signature = 13,
    /// For another architecture or another version of the system.
    System = 14,
    /// Not for this device.
    Device = 15,
    Revoked = 16,
    /// It failed on this machine before.
    SetAside = 17,
    /// Not newer than the one already here.
    Old = 18,
    /// The module is not the one that was signed.
    Damaged = 19,
}

const STATES: [State; 10] = [
    State::NotAsked,
    State::Searching,
    State::Preparing,
    State::Downloading,
    State::Checking,
    State::Waiting,
    State::Stored,
    State::Refused,
    State::Unsupported,
    State::Declined,
];

pub(crate) const REASONS: [Reason; 20] = [
    Reason::None,
    Reason::NoAnswer,
    Reason::SignIn,
    Reason::Service,
    Reason::NoKey,
    Reason::NoPlace,
    Reason::NoRoom,
    Reason::Disk,
    Reason::Size,
    Reason::Revocations,
    Reason::Other,
    Reason::Format,
    Reason::Key,
    Reason::Signature,
    Reason::System,
    Reason::Device,
    Reason::Revoked,
    Reason::SetAside,
    Reason::Old,
    Reason::Damaged,
];

/// Most devices the kernel tells about.
pub const MAX_RECORDS: usize = 32;
pub const RECORD_BYTES: usize = 120;
pub const NAME_CAP: usize = 32;
pub const NOTE_CAP: usize = 64;
const NAME_AT: usize = 24;
const NOTE_AT: usize = NAME_AT + NAME_CAP;
const _: () = assert!(NOTE_AT + NOTE_CAP == RECORD_BYTES);

/// One device. Neither text has anything but printable ASCII.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    /// Bus, device and function, as in `driver_info`.
    pub location: [u8; 3],
    pub state: State,
    pub reason: Reason,
    /// Nobody has seen this driver work on the real device.
    pub experimental: bool,
    /// Of the download.
    pub percent: u8,
    pub build: u64,
    /// Another number whenever this record is about something else. System call
    /// 83 sends it back, so that an answer is about what was on the screen.
    pub revision: u64,
    /// The driver's name, empty while there is none.
    pub name: &'a str,
    /// The service's own words for [`State::Unsupported`].
    pub note: &'a str,
}

/// `text` cut to `cap`, or nothing of one that is not printable.
fn put(text: &str, out: &mut [u8]) -> u8 {
    if !text.bytes().all(|b| matches!(b, b' '..=b'~')) {
        return 0;
    }
    let len = text.len().min(out.len());
    out[..len].copy_from_slice(&text.as_bytes()[..len]);
    len as u8
}

fn take(bytes: &[u8], len: u8) -> Option<&str> {
    let text = core::str::from_utf8(bytes.get(..usize::from(len))?).ok()?;
    text.bytes()
        .all(|b| matches!(b, b' '..=b'~'))
        .then_some(text)
}

impl<'a> Record<'a> {
    /// ```text
    /// location 3 | state | reason | experimental | percent | name length
    /// | build u64 | revision u64 | name 32 | note 64
    /// ```
    /// The note's length is where its zeros start.
    pub fn encode(&self) -> [u8; RECORD_BYTES] {
        let mut out = [0; RECORD_BYTES];
        out[..3].copy_from_slice(&self.location);
        out[3] = self.state as u8;
        out[4] = self.reason as u8;
        out[5] = u8::from(self.experimental);
        out[6] = self.percent;
        out[7] = put(self.name, &mut out[NAME_AT..NOTE_AT]);
        out[8..16].copy_from_slice(&self.build.to_le_bytes());
        out[16..NAME_AT].copy_from_slice(&self.revision.to_le_bytes());
        put(self.note, &mut out[NOTE_AT..]);
        out
    }

    pub fn decode(bytes: &'a [u8; RECORD_BYTES]) -> Option<Self> {
        let [
            bus,
            device,
            function,
            state,
            reason,
            experimental,
            percent,
            name_len,
            ..,
        ] = *bytes;
        let (head, note) = bytes.split_at(NOTE_AT);
        let note_len = note.iter().position(|&b| b == 0).unwrap_or(NOTE_CAP);
        Some(Record {
            location: [bus, device, function],
            state: *STATES.get(usize::from(state))?,
            reason: *REASONS.get(usize::from(reason))?,
            experimental: experimental != 0,
            percent,
            build: u64::from_le_bytes(*head[8..].first_chunk()?),
            revision: u64::from_le_bytes(*head[16..].first_chunk()?),
            name: take(&head[NAME_AT..], name_len)?,
            note: take(note, note_len as u8)?,
        })
    }
}

/// Where the search for a device's driver starts, and where it goes back to
/// when the person wants to be asked again. `agreed`: they sent the list.
pub fn search(agreed: bool, network: bool) -> (State, Reason) {
    match (agreed, network) {
        (false, _) => (State::NotAsked, Reason::None),
        (true, false) => (State::Searching, Reason::NoAnswer),
        (true, true) => (State::Searching, Reason::None),
    }
}

/// A device's place on the bus as system call 83 takes it.
pub fn location_word([bus, device, function]: [u8; 3]) -> u64 {
    u64::from(bus) << 16 | u64::from(device) << 8 | u64::from(function)
}

/// Is `pid` the desktop? It is the program that runs and that nobody started. One
/// that ended has no record of who started it either.
pub fn is_desktop(pid: u32, has_parent: bool, alive: bool) -> bool {
    pid != 0 && !has_parent && alive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_and_reason_reads_back_as_itself() {
        for (at, state) in STATES.into_iter().enumerate() {
            assert_eq!(state as usize, at);
        }
        for (at, reason) in REASONS.into_iter().enumerate() {
            assert_eq!(reason as usize, at);
        }
        for state in STATES {
            for reason in REASONS {
                let record = Record {
                    location: [1, 0x1F, 7],
                    state,
                    reason,
                    experimental: state == State::Waiting,
                    percent: 42,
                    build: u64::MAX - 1,
                    revision: 1 << 40 | 3,
                    name: "hda",
                    note: "too old",
                };
                assert_eq!(Record::decode(&record.encode()), Some(record));
            }
        }
    }

    #[test]
    fn long_and_strange_texts_do_no_harm() {
        let long = "x".repeat(200);
        let record = Record {
            location: [0; 3],
            state: State::Unsupported,
            reason: Reason::None,
            experimental: false,
            percent: 0,
            build: 0,
            revision: 0,
            name: &long,
            note: &long,
        };
        let bytes = record.encode();
        let read = Record::decode(&bytes).unwrap();
        assert_eq!((read.name.len(), read.note.len()), (NAME_CAP, NOTE_CAP));
        let bytes = Record {
            note: "a\nb",
            name: "\u{e9}",
            ..record
        }
        .encode();
        let read = Record::decode(&bytes).unwrap();
        assert_eq!((read.name, read.note), ("", ""));
        // A kernel of another version may say what this one does not know.
        for (at, value) in [(3, 10), (4, 20), (7, 33), (24, 7)] {
            let mut bytes = record.encode();
            bytes[at] = value;
            assert_eq!(Record::decode(&bytes), None, "{at}");
        }
    }

    /// Without a list or a network nothing searches, and the row says so.
    #[test]
    fn only_a_search_that_goes_on_says_that_it_searches() {
        assert_eq!(search(true, true), (State::Searching, Reason::None));
        assert_eq!(search(true, false), (State::Searching, Reason::NoAnswer));
        for network in [false, true] {
            assert_eq!(search(false, network), (State::NotAsked, Reason::None));
        }
    }

    /// A program that started its own copy of Drivers and ended does not leave it
    /// with the desktop's rights.
    #[test]
    fn only_a_live_program_that_nobody_started_is_the_desktop() {
        assert!(is_desktop(1, false, true));
        assert!(!is_desktop(1, false, false));
        assert!(!is_desktop(1, true, true));
        assert!(!is_desktop(0, false, true));
    }

    #[test]
    fn a_location_is_one_word() {
        assert_eq!(location_word([1, 2, 3]), 0x01_0203);
    }
}
