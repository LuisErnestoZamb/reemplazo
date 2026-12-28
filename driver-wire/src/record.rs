//! What the system keeps of an account: the credential, and which list of
//! devices was already sent, so that no boot sends it twice.
//!
//! ```text
//! expires u64 | credential | 0 | version | choice | 12 bytes per device
//! ```
//!
//! The older format ends after the credential, and is still read.

use alloc::vec::Vec;

use aiwire::account::is_credential;

use crate::request::PciId;

const HEADER: usize = 8;
/// A credential has only printable characters, so this ends it.
const END: u8 = 0;
const VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Sent = 1,
    /// Only older systems asked and wrote it. It still holds for that list.
    Declined = 2,
}

/// A record read back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    /// Seconds since 1970, or 0 when nobody said.
    pub expires: u64,
    pub credential: &'a str,
    /// The devices of the last choice, sorted.
    answered: Option<(Choice, &'a [u8])>,
}

fn sorted(devices: &[PciId]) -> Vec<[u8; PciId::BYTES]> {
    let mut all: Vec<_> = devices.iter().map(|id| id.to_bytes()).collect();
    all.sort_unstable();
    all
}

pub fn write(expires: u64, credential: &str, answered: Option<(Choice, &[PciId])>) -> Vec<u8> {
    let devices = answered.map_or(0, |(_, devices)| devices.len());
    // In one piece, so that no copy of the credential is left behind.
    let mut out = Vec::with_capacity(HEADER + credential.len() + 3 + devices * PciId::BYTES);
    out.extend_from_slice(&expires.to_le_bytes());
    out.extend_from_slice(credential.as_bytes());
    if let Some((choice, devices)) = answered {
        out.extend_from_slice(&[END, VERSION, choice as u8]);
        out.extend_from_slice(sorted(devices).as_flattened());
    }
    out
}

/// The record of a credential just granted, with no choice yet. `None` when it
/// would not read back: nobody may be told that such a session was kept.
pub fn granted(expires: u64, credential: &str) -> Option<Vec<u8>> {
    let out = write(expires, credential, None);
    let kept =
        read(&out).is_some_and(|kept| (kept.expires, kept.credential) == (expires, credential));
    kept.then_some(out)
}

/// `None` when there is no usable credential in it. A choice that cannot be
/// read only means that the list is sent again.
pub fn read(bytes: &[u8]) -> Option<Record<'_>> {
    let (expires, rest) = bytes.split_first_chunk::<HEADER>()?;
    let end = rest.iter().position(|&b| b == END).unwrap_or(rest.len());
    let (credential, rest) = rest.split_at(end);
    let credential = core::str::from_utf8(credential).ok()?;
    let answered = match rest {
        [END, VERSION, choice, devices @ ..] if devices.len().is_multiple_of(PciId::BYTES) => {
            match choice {
                1 => Some((Choice::Sent, devices)),
                2 => Some((Choice::Declined, devices)),
                _ => None,
            }
        }
        _ => None,
    };
    is_credential(credential).then_some(Record {
        expires: u64::from_le_bytes(*expires),
        credential,
        answered,
    })
}

impl Record<'_> {
    /// What was chosen for exactly these devices, in any order.
    pub fn choice(&self, devices: &[PciId]) -> Option<Choice> {
        let (choice, stored) = self.answered?;
        (stored == sorted(devices).as_flattened()).then_some(choice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::AUDIO;
    use aiwire::account::{CREDENTIAL_CAP, parse_session};

    const OTHER: PciId = PciId {
        revision: 3,
        ..AUDIO
    };

    #[test]
    fn a_choice_holds_for_its_own_list_only() {
        for choice in [Choice::Sent, Choice::Declined] {
            let bytes = write(7, "abc_-", Some((choice, &[OTHER, AUDIO])));
            let record = read(&bytes).unwrap();
            assert_eq!((record.expires, record.credential), (7, "abc_-"));
            assert_eq!(record.choice(&[AUDIO, OTHER]), Some(choice));
            for changed in [&[AUDIO][..], &[AUDIO, AUDIO], &[AUDIO, OTHER, OTHER], &[]] {
                assert_eq!(record.choice(changed), None);
            }
        }
    }

    #[test]
    fn a_session_saved_by_an_older_system_is_read() {
        let mut old = 1_800_000_000u64.to_le_bytes().to_vec();
        old.extend_from_slice(b"aaa.bbb.");
        let record = read(&old).unwrap();
        assert_eq!(record.credential, "aaa.bbb.");
        assert_eq!(record.choice(&[AUDIO]), None);
        assert_eq!(old, write(1_800_000_000, "aaa.bbb.", None));
    }

    /// What the login takes is what the disk can keep, at the limit too.
    #[test]
    fn every_session_the_login_accepts_reads_back() {
        for len in [
            1,
            43,
            CREDENTIAL_CAP,
            CREDENTIAL_CAP + 1,
            4 * CREDENTIAL_CAP,
        ] {
            let token = "a".repeat(len);
            let reply = alloc::format!(r#"{{"access_token":"{token}","token_type":"Bearer"}}"#);
            let accepted = parse_session(reply.as_bytes()).is_some();
            let kept = granted(7, &token);
            assert_eq!(accepted, len <= CREDENTIAL_CAP);
            assert_eq!(kept.is_some(), accepted, "{len}");
            if let Some(kept) = kept {
                let record = read(&kept).unwrap();
                assert_eq!((record.expires, record.credential), (7, token.as_str()));
            }
        }
        assert!(granted(0, "a\0b").is_none(), "it would read back shorter");
    }

    #[test]
    fn damage_never_yields_a_credential_or_a_choice() {
        let long = "a".repeat(CREDENTIAL_CAP + 1);
        for credential in ["", "a b", "a\r\nX: y", "\u{f1}", &long] {
            assert!(read(&write(0, credential, None)).is_none());
        }
        assert!(read(b"").is_none() && read(b"1234567").is_none());
        assert!(read(b"12345678\xff\xfe").is_none());

        let good = write(0, "abc", Some((Choice::Sent, &[AUDIO])));
        for cut in 0..good.len() {
            let choice = read(&good[..cut]).and_then(|record| record.choice(&[AUDIO]));
            assert_eq!(choice, None, "cut at {cut}");
        }
        for (at, value) in [(12, 2), (13, 0), (13, 3)] {
            let mut bad = good.clone();
            bad[at] = value;
            let record = read(&bad).unwrap();
            assert_eq!((record.credential, record.choice(&[AUDIO])), ("abc", None));
        }
    }
}
