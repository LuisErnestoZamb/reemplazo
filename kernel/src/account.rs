//! Signing in to the account service over HTTPS (issue #35).
//!
//! The email and the token travel only inside a TLS connection whose
//! certificate was checked. Neither they nor the reply are logged, and every
//! buffer that held them is wiped before returning.

use aiwire::account::{login_body, parse_session};
use mmpolicy::setup::{EMAIL_MAX, Outcome, TOKEN_MAX};

use crate::netstack::Stack;
use crate::tls::{self, Post, PostEvent, ReadFlow};

pub(crate) const HOST: &str = "api.nidevaina.com";
const PATH: &str = "/login";
/// Its own port, so a socket another client left behind is no obstacle.
const LOCAL_PORT: u16 = 49_190;
/// Both values with every byte escaped, plus the JSON around them.
const BODY_CAP: usize = 2 * (EMAIL_MAX + TOKEN_MAX) + 64;
const REPLY_CAP: usize = 4096;

/// Ask the service whether it accepts this email and token. Takes up to half
/// a minute when the network does not answer.
pub(crate) fn login(stack: &mut Stack, email: &[u8], token: &[u8]) -> Outcome {
    let mut body = [0u8; BODY_CAP];
    let outcome = match login_body(email, token, &mut body) {
        Some(len) => exchange(stack, &body[..len]),
        // The form only takes what fits, so this is unreachable from it.
        None => Outcome::Rejected,
    };
    tls::wipe(&mut body);
    tls::wipe_buffers();
    if matches!(outcome, Outcome::NoServer | Outcome::NoSecureConnection) {
        // The machine may have moved to another network: ask it for an
        // address again on the next attempt.
        stack.lease = None;
    }
    outcome
}

fn exchange(stack: &mut Stack, body: &[u8]) -> Outcome {
    if !stack.has_lease() && !stack.acquire_lease() {
        return Outcome::NoAddress;
    }
    let Some(ip) = stack.resolve(HOST) else {
        return Outcome::NoServer;
    };
    let handle = stack.tcp5_handle;
    let conn = match tls::tls_open_soft(stack, handle, ip, HOST, LOCAL_PORT) {
        Ok(conn) => conn,
        Err(why) => {
            serial_println!("account: {why}");
            return Outcome::NoSecureConnection;
        }
    };
    let post = Post {
        path: PATH,
        content_type: "application/json",
        body,
    };
    let headers = ["Accept: application/json", "User-Agent: reemplazo/0.1"];
    let mut reply = [0u8; REPLY_CAP];
    let mut got = 0;
    let result = tls::tls_post_soft(conn, HOST, post, &headers, REPLY_CAP, |event| {
        if let PostEvent::Body(chunk) = event {
            // `REPLY_CAP` also bounds the exchange, so this fits.
            reply
                .get_mut(got..got + chunk.len())
                .ok_or("reply too long")?
                .copy_from_slice(chunk);
            got += chunk.len();
        }
        Ok(ReadFlow::Continue)
    });
    let outcome = match result {
        Ok((200, _)) => match parse_session(&reply[..got]) {
            Some(session) => {
                crate::session::keep(session.access_token, session.expires_in);
                Outcome::Accepted
            }
            None => Outcome::ServerError(200),
        },
        Ok((400 | 401 | 403 | 422, _)) => Outcome::Rejected,
        Ok((status, _)) => Outcome::ServerError(status),
        Err(why) => {
            serial_println!("account: {why}");
            Outcome::NoSecureConnection
        }
    };
    tls::wipe(&mut reply);
    outcome
}
