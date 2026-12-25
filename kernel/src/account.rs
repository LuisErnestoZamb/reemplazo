//! The account service over HTTPS: signing in and sending the list of devices
//! without a driver (issue #35), and getting their drivers (issue #44).
//!
//! The code and the credential travel only inside a TLS connection whose
//! certificate was checked. Neither they nor a reply are logged, and every
//! buffer that held them is wiped before returning.

use alloc::{format, vec, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

use aiwire::account::{login_body, parse_session};
use driver_wire::answer::{self, Status};
use driver_wire::request::{self, PciId};
use driver_wire::retry;
use mmpolicy::setup::{EMAIL_MAX, Outcome};
use smoltcp::wire::Ipv4Address;

use crate::clock;
use crate::netstack::Stack;
use crate::tls::{self, Post, PostEvent, ReadFlow};

pub(crate) const HOST: &str = "api.nidevaina.com";
/// Its own port, so a socket another client left behind is no obstacle.
const LOCAL_PORT: u16 = 49_190;
/// Room for an answer about every device of a request.
const REPLY_CAP: usize = 16 * 1024;

/// The one root the service's certificate must end in: GTS Root R4 (DER), as
/// shipped in macOS's system roots.
/// sha256 = 71cca5391f9e794b04802530b363e121da8a3043bb26662fea4dca7fc951a4bd
#[cfg(not(feature = "lane-account"))]
pub(crate) const ROOT_CA: &[u8] = include_bytes!("gts_root_r4.der");
/// A lane's own root, made for one run. Everything else is checked the same.
#[cfg(feature = "lane-account")]
pub(crate) const ROOT_CA: &[u8] = include_bytes!(env!("REEMPLAZO_LANE_ROOT"));

/// The keys that sign drivers. There is no release key yet, so a system for
/// people takes no driver, and does not even download one.
#[cfg(not(feature = "lane-account"))]
pub(crate) const DRIVER_KEYS: &[driver_wire::package::Key] = &[];
/// A lane's own key, made for one run.
#[cfg(feature = "lane-account")]
pub(crate) const DRIVER_KEYS: &[driver_wire::package::Key] = &[driver_wire::package::Key {
    id: 1,
    public: *include_bytes!(env!("REEMPLAZO_LANE_DRIVER_KEY")),
}];

/// Said when the console opens. `iso-user` looks for it in the image, and
/// refuses one that has it.
#[cfg(feature = "lane-account")]
pub(crate) const LANE_MARK: &str = "account: LANE SERVER, not an image for people";

#[cfg(not(feature = "lane-account"))]
fn address(stack: &mut Stack) -> Option<Ipv4Address> {
    stack.resolve(HOST)
}

/// The computer that runs QEMU, where the lane's server listens.
#[cfg(feature = "lane-account")]
fn address(_: &mut Stack) -> Option<Ipv4Address> {
    Some(Ipv4Address::new(10, 0, 2, 2))
}

/// Exchange the email and the code of a licence for a credential, which is on the disk when this returns.
/// Takes up to half a minute when the network does not answer.
pub(crate) fn login(stack: &mut Stack, email: &[u8], code: &[u8]) -> Outcome {
    let mut body = [0u8; EMAIL_MAX + 64];
    let Some(len) = login_body(email, code, &mut body) else {
        // The form only gives addresses and whole codes, so this is unreachable from it.
        return Outcome::Rejected;
    };
    // The code is spent by now, so the credential is saved as soon as it is
    // complete, before the connection is even closed.
    let result = post(stack, "/login", &[], &body[..len], |reply, _| {
        let session = parse_session(reply)?;
        crate::session::keep(session.access_token, session.expires_in)
    });
    tls::wipe(&mut body);
    match result {
        Ok(()) => Outcome::Accepted,
        Err(outcome) => {
            renew_address(stack, outcome);
            outcome.of_a_login()
        }
    }
}

/// Before this time ([`clock::now_ms`]) the service does not want to be asked
/// again: what it said to the last list this boot sent.
static NOT_BEFORE_MS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn not_before_ms() -> u64 {
    NOT_BEFORE_MS.load(Ordering::Relaxed)
}

/// Send the list with the saved credential, from the console.
pub(crate) fn send_list(stack: &mut Stack, credential: &str, devices: &[PciId]) -> Outcome {
    let result = ask(stack, credential, devices);
    match result {
        Ok((_, wait_s)) => {
            let wait_ms = u64::from(wait_s.unwrap_or(retry::DEFAULT_S)) * 1000;
            NOT_BEFORE_MS.store(clock::now_ms() + wait_ms, Ordering::Relaxed);
            Outcome::Accepted
        }
        Err(outcome) => {
            renew_address(stack, outcome);
            outcome
        }
    }
}

/// Ask for the drivers of `devices`. The answer is one that `answer::parse`
/// takes, with the seconds of its `Retry-After`.
pub(crate) fn ask(
    stack: &mut Stack,
    credential: &str,
    devices: &[PciId],
) -> Result<(Vec<u8>, Option<u32>), Outcome> {
    let mut body = vec![0u8; request::BODY_CAP];
    let Some(len) = request::body(devices, env!("CARGO_PKG_VERSION"), &mut body) else {
        // The console only sends what fits, so this is unreachable from it.
        return Err(Outcome::ServerError(400));
    };
    let mut bearer = bearer(credential);
    let result = match core::str::from_utf8(&bearer) {
        Ok(header) => {
            let headers = [header];
            post(
                stack,
                "/drivers",
                &headers,
                &body[..len],
                |reply, wait_s| {
                    let answer = answer::parse(reply, devices).ok()?;
                    let count =
                        |is: fn(&Status) -> bool| answer.devices.iter().filter(|s| is(s)).count();
                    serial_println!(
                        "account: {} devices sent, {} preparing, {} available",
                        devices.len(),
                        count(|status| matches!(status, Status::Preparing)),
                        count(|status| matches!(status, Status::Available(_)))
                    );
                    Some((reply.to_vec(), wait_s))
                },
            )
        }
        Err(_) => Err(Outcome::Rejected),
    };
    tls::wipe(&mut bearer);
    result
}

fn bearer(credential: &str) -> Vec<u8> {
    format!("Authorization: Bearer {credential}").into_bytes()
}

/// GET a package from the service's own host. `range` is a header line. `on`
/// sees the head, whatever its status, and then the body, of at most `cap`
/// bytes. Returns the status once the answer ended as it should.
pub(crate) fn fetch(
    stack: &mut Stack,
    credential: &str,
    path: &str,
    range: Option<&str>,
    cap: usize,
    on: impl FnMut(PostEvent<'_>) -> Result<ReadFlow, &'static str>,
) -> Result<u16, Outcome> {
    let conn = connect(stack)?;
    let mut bearer = bearer(credential);
    let result = match core::str::from_utf8(&bearer) {
        Ok(header) => {
            let mut headers = vec!["User-Agent: reemplazo/0.1", header];
            headers.extend(range);
            tls::tls_get_soft(conn, HOST, path, &headers, cap, on)
        }
        Err(_) => Err("not a credential"),
    };
    tls::wipe(&mut bearer);
    tls::wipe_buffers();
    result.map(|(status, _)| status).map_err(|why| {
        serial_println!("account: {why}");
        Outcome::NoAnswer
    })
}

/// One POST. `take` gets the body of a 200 as it grows, and the seconds of its
/// `Retry-After`, until it is enough.
fn post<R>(
    stack: &mut Stack,
    path: &str,
    more_headers: &[&str],
    body: &[u8],
    take: impl FnMut(&[u8], Option<u32>) -> Option<R>,
) -> Result<R, Outcome> {
    // Never grows, so no copy of the credential is left behind.
    let mut reply = Vec::with_capacity(REPLY_CAP);
    let result = exchange(stack, path, more_headers, body, &mut reply, take);
    tls::wipe(&mut reply);
    tls::wipe_buffers();
    result
}

/// The machine may have moved to another network: ask it for an address again
/// on the next attempt.
fn renew_address(stack: &mut Stack, outcome: Outcome) {
    if matches!(
        outcome,
        Outcome::NoServer | Outcome::NoSecureConnection | Outcome::NoAnswer
    ) {
        stack.lease = None;
    }
}

/// A secure connection to the service.
fn connect(stack: &mut Stack) -> Result<tls::Connection<'_>, Outcome> {
    if !stack.has_lease() && !stack.acquire_lease() {
        return Err(Outcome::NoAddress);
    }
    let ip = address(stack).ok_or(Outcome::NoServer)?;
    // No program uses this one, so it is free also while they run.
    let handle = stack.tcp2_handle;
    tls::tls_open_soft(stack, handle, ip, HOST, LOCAL_PORT).map_err(|why| {
        serial_println!("account: {why}");
        Outcome::NoSecureConnection
    })
}

fn exchange<R>(
    stack: &mut Stack,
    path: &str,
    more_headers: &[&str],
    body: &[u8],
    reply: &mut Vec<u8>,
    mut take: impl FnMut(&[u8], Option<u32>) -> Option<R>,
) -> Result<R, Outcome> {
    let conn = connect(stack)?;
    let post = Post {
        path,
        content_type: "application/json",
        body,
    };
    let mut headers = vec!["Accept: application/json", "User-Agent: reemplazo/0.1"];
    headers.extend_from_slice(more_headers);
    let mut wait_s = None;
    let mut taken = None;
    let result = tls::tls_post_soft(conn, HOST, post, &headers, REPLY_CAP, |event| {
        match event {
            PostEvent::Head {
                status,
                retry_after,
                ..
            } => {
                wait_s = retry_after.and_then(retry::seconds);
                if status != 200 {
                    return Ok(ReadFlow::Stop);
                }
            }
            PostEvent::Body(chunk) => {
                // `REPLY_CAP` also bounds the exchange, so this fits.
                if chunk.len() > reply.capacity() - reply.len() {
                    return Err("reply too long");
                }
                reply.extend_from_slice(chunk);
                taken = take(reply, wait_s);
                if taken.is_some() {
                    return Ok(ReadFlow::Stop);
                }
            }
        }
        Ok(ReadFlow::Continue)
    });
    // Whatever broke afterwards does not matter once the reply was taken.
    if let Some(taken) = taken {
        return Ok(taken);
    }
    Err(match (result, wait_s) {
        (Ok((401, _)), _) => Outcome::Rejected,
        (Ok((429, _)), wait_s) => Outcome::TooMany(wait_s.unwrap_or(retry::DEFAULT_S)),
        (Ok((500..=599, _)), Some(wait_s)) => Outcome::Unavailable(wait_s),
        (Ok((status, _)), _) => Outcome::ServerError(status),
        (Err(why), _) => {
            serial_println!("account: {why}");
            Outcome::NoAnswer
        }
    })
}
