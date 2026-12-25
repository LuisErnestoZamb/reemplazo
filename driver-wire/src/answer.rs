//! What the service says about each device (§ 2). It is a hint: nothing in it
//! is signed, and only [`crate::package`] decides what may be installed.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use serde::de::{Deserialize, Deserializer, Error, Visitor};

use crate::request::PciId;
use crate::{PACKAGE_CAP, is_hex, is_name};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status<'a> {
    /// An approved package exists.
    Available(Offer<'a>),
    /// Ask again later.
    Preparing,
    /// Nobody will write it; perhaps with a reason to show.
    Unsupported(Option<String>),
}

/// Where a package is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer<'a> {
    pub name: &'a str,
    pub build: u64,
    pub size: usize,
    /// A path on the service's own host.
    pub url: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Answer<'a> {
    /// One for each device, in the order they were sent.
    pub devices: Vec<Status<'a>>,
    /// Number of the newest revocation list.
    pub revocations: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not the JSON of an answer, or of another version of the protocol.
    Malformed,
    /// It does not speak of the devices that were sent, in their order.
    OtherDevices,
    /// A status this system does not know, or one without what it needs.
    Status,
    /// A package too large, or somewhere else than on the service's host.
    Offer,
}

#[derive(serde::Deserialize)]
struct RawAnswer<'a> {
    schema: u32,
    #[serde(borrow)]
    devices: Vec<RawDevice<'a>>,
    revocations: Option<u64>,
}

#[derive(serde::Deserialize)]
struct RawDevice<'a> {
    status: &'a str,
    vendor_id: Option<&'a str>,
    device_id: Option<&'a str>,
    driver: Option<RawOffer<'a>>,
    reason: Option<Reason>,
}

/// The reason, if the screen can show it. It only informs, so one that cannot
/// be shown never spoils the answer.
struct Reason(Option<String>);

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Shown;
        impl Visitor<'_> for Shown {
            type Value = Reason;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a text")
            }

            fn visit_bytes<E: Error>(self, text: &[u8]) -> Result<Reason, E> {
                let shown = text.len() <= 200 && text.iter().all(|b| matches!(b, b' '..=b'~'));
                let text = core::str::from_utf8(text).ok().filter(|_| shown);
                Ok(Reason(text.map(String::from)))
            }
        }
        // As bytes: half of a `\uXXXX` pair is no text, and must not be an
        // error either.
        from.deserialize_bytes(Shown)
    }
}

#[derive(serde::Deserialize)]
struct RawOffer<'a> {
    name: &'a str,
    build: u64,
    size: usize,
    url: &'a str,
}

/// Parse the body of a 200 to a request for `sent`.
pub fn parse<'a>(body: &'a [u8], sent: &[PciId]) -> Result<Answer<'a>, Refusal> {
    let raw: RawAnswer = serde_json::from_slice(body).map_err(|_| Refusal::Malformed)?;
    if raw.schema != 1 {
        return Err(Refusal::Malformed);
    }
    if raw.devices.len() != sent.len() {
        return Err(Refusal::OtherDevices);
    }
    let devices = raw
        .devices
        .into_iter()
        .zip(sent)
        .map(|(device, sent)| status(device, sent))
        .collect::<Result<_, _>>()?;
    Ok(Answer {
        devices,
        revocations: raw.revocations,
    })
}

fn status<'a>(raw: RawDevice<'a>, sent: &PciId) -> Result<Status<'a>, Refusal> {
    // The ids are optional, but never somebody else's.
    let same = |said: Option<&str>, id: u16| {
        said.is_none_or(|said| is_hex(said, 4) && u16::from_str_radix(said, 16) == Ok(id))
    };
    if !same(raw.vendor_id, sent.vendor) || !same(raw.device_id, sent.device) {
        return Err(Refusal::OtherDevices);
    }
    match raw.status {
        "preparing" => Ok(Status::Preparing),
        "unsupported" => Ok(Status::Unsupported(raw.reason.and_then(|reason| reason.0))),
        "available" => offer(raw.driver.as_ref().ok_or(Refusal::Status)?).map(Status::Available),
        _ => Err(Refusal::Status),
    }
}

fn offer<'a>(raw: &RawOffer<'a>) -> Result<Offer<'a>, Refusal> {
    // It goes into a request line: a path below the service's own, and nothing
    // that could end the line or climb out.
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.');
    let path = raw
        .url
        .strip_prefix("/drivers/packages/")
        .is_some_and(|rest| {
            !rest.is_empty() && rest.len() <= 200 && rest.bytes().all(safe) && !rest.contains("..")
        });
    if !path || !is_name(raw.name) || !(1..=PACKAGE_CAP).contains(&raw.size) {
        return Err(Refusal::Offer);
    }
    Ok(Offer {
        name: raw.name,
        build: raw.build,
        size: raw.size,
        url: raw.url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::AUDIO;
    use alloc::string::String;

    const OFFER: &str = r#"{"status":"available","channel":"stable","driver":{"name":"hda","build":7,"size":183296,"url":"/drivers/packages/hda/7/x86_64/1"}}"#;

    fn answer(devices: &str) -> String {
        alloc::format!(r#"{{"schema":1,"devices":[{devices}]}}"#)
    }

    fn refused(devices: &str) -> Refusal {
        parse(answer(devices).as_bytes(), &[AUDIO]).unwrap_err()
    }

    #[test]
    fn every_status_is_understood_in_order() {
        let text = alloc::format!(
            r#"{{"schema":1,"devices":[{OFFER},{{"vendor_id":"8086","device_id":"27d8","status":"preparing"}},{{"status":"unsupported","reason":"too old"}}],"revocations":12}}"#
        );
        let answer = parse(text.as_bytes(), &[AUDIO; 3]).unwrap();
        assert_eq!(answer.revocations, Some(12));
        assert_eq!(
            answer.devices,
            [
                Status::Available(Offer {
                    name: "hda",
                    build: 7,
                    size: 183_296,
                    url: "/drivers/packages/hda/7/x86_64/1"
                }),
                Status::Preparing,
                Status::Unsupported(Some("too old".into())),
            ]
        );
    }

    #[test]
    fn what_is_not_an_answer_is_refused() {
        for text in [
            "",
            "[]",
            "{}",
            r#"{"schema":2,"devices":[{"status":"preparing"}]}"#,
            r#"{"schema":1,"devices":[{"status":"preparing"}]"#,
            r#"{"schema":1,"devices":[{}]}"#,
        ] {
            assert_eq!(parse(text.as_bytes(), &[AUDIO]), Err(Refusal::Malformed));
        }
    }

    #[test]
    fn an_answer_about_other_devices_is_refused() {
        let preparing = r#"{"status":"preparing"}"#;
        for devices in [
            "",
            &alloc::format!("{preparing},{preparing}"),
            r#"{"vendor_id":"8087","status":"preparing"}"#,
            r#"{"device_id":"27d9","status":"preparing"}"#,
            r#"{"device_id":"+7d8","status":"preparing"}"#,
        ] {
            assert_eq!(refused(devices), Refusal::OtherDevices, "{devices}");
        }
    }

    #[test]
    fn an_unknown_status_or_an_offer_without_a_package_is_refused() {
        assert_eq!(refused(r#"{"status":"ready"}"#), Refusal::Status);
        assert_eq!(refused(r#"{"status":"available"}"#), Refusal::Status);
    }

    #[test]
    fn an_offer_is_a_path_on_the_same_host_and_not_too_large() {
        for (from, to) in [
            ("/drivers/packages/hda", "https://example.org/hda"),
            ("/drivers/packages/hda", "//example.org/hda"),
            ("/drivers/packages/hda", "/drivers/packages/../login"),
            ("/drivers/packages/hda", "/drivers/packages/a b"),
            ("/drivers/packages/hda/7/x86_64/1", "/drivers/packages/"),
            ("183296", "4194305"),
            ("183296", "0"),
            (r#""name":"hda""#, r#""name":"../hda""#),
            (r#""name":"hda""#, r#""name":"""#),
        ] {
            assert_eq!(
                refused(&OFFER.replacen(from, to, 1)),
                Refusal::Offer,
                "{to}"
            );
        }
    }

    #[test]
    fn a_reason_that_cannot_be_shown_is_left_out() {
        let long = "x".repeat(201);
        for (reason, shown) in [
            ("\u{f1}", None),
            (long.as_str(), None),
            (r"two\nlines", None),
            (r"\u00f1", None),
            (r"\u001b[2J", None),
            // Half of a pair, which is no character.
            (r"\ud800", None),
            (r#"no \"free\" manual"#, Some(r#"no "free" manual"#)),
            (r"\u0041 \\ B", Some(r"A \ B")),
        ] {
            let device = alloc::format!(r#"{{"status":"unsupported","reason":"{reason}"}}"#);
            let text = answer(&alloc::format!(r#"{device},{{"status":"preparing"}}"#));
            let answer = parse(text.as_bytes(), &[AUDIO; 2]).expect(reason);
            let shown = Status::Unsupported(shown.map(String::from));
            assert_eq!(answer.devices, [shown, Status::Preparing], "{reason}");
        }
        let null = answer(r#"{"status":"unsupported","reason":null}"#);
        let null = parse(null.as_bytes(), &[AUDIO]).unwrap();
        assert_eq!(null.devices, [Status::Unsupported(None)]);
    }
}
