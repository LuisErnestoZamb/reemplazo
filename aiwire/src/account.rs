//! Wire format of the account service's login (issue #35).
//!
//! `POST /login` takes `{"email":…,"enrollment_code":…}`, which have to belong to the
//! same licence, and answers 200 with `{"access_token":…,"token_type":"Bearer"}`, or
//! an error status. The code works once. The reply is untrusted input.

use serde::Deserialize;

/// Longest credential, which also has to fit in a request's head.
pub const CREDENTIAL_CAP: usize = 1024;

/// Is this safe to put in a request's head, and short enough to be kept?
pub fn is_credential(text: &str) -> bool {
    (1..=CREDENTIAL_CAP).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
}

/// What the service grants. Borrowed from the reply, so no copy of the access
/// token outlives the caller's buffer.
#[derive(Deserialize)]
pub struct Session<'a> {
    pub access_token: &'a str,
    token_type: &'a str,
    /// Seconds. The service grants credentials that do not say.
    pub expires_in: Option<u64>,
}

/// Parse a 200 reply. `None` unless it grants a bearer token that
/// [`is_credential`]. Part of a reply is `None` too.
pub fn parse_session(body: &[u8]) -> Option<Session<'_>> {
    let session: Session = serde_json::from_slice(body).ok()?;
    let usable = is_credential(session.access_token)
        && session.token_type.eq_ignore_ascii_case("bearer")
        && session.expires_in != Some(0);
    usable.then_some(session)
}

/// Write the login request's body into `out`. `None` when it does not fit, or
/// the email or the code has something that JSON would escape.
pub fn login_body(email: &[u8], code: &[u8], out: &mut [u8]) -> Option<usize> {
    let plain = |b: &u8| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\');
    if email.is_empty() || !email.iter().all(plain) {
        return None;
    }
    if code.is_empty() || !code.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    let mut len = 0;
    for part in [
        &b"{\"email\":\""[..],
        email,
        b"\",\"enrollment_code\":\"",
        code,
        b"\"}",
    ] {
        out.get_mut(len..len + part.len())?.copy_from_slice(part);
        len += part.len();
    }
    Some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_with_or_without_an_expiry_is_accepted() {
        let session = parse_session(br#"{"access_token":"aB3-_x","token_type":"Bearer"}"#).unwrap();
        assert_eq!((session.access_token, session.expires_in), ("aB3-_x", None));
        let session = parse_session(
            br#"{"access_token":"aaa.bbb.","token_type":"Bearer","expires_in":3600}"#,
        )
        .unwrap();
        assert_eq!(
            (session.access_token, session.expires_in),
            ("aaa.bbb.", Some(3600))
        );
    }

    #[test]
    fn anything_that_is_not_a_session_is_refused() {
        for body in [
            &b""[..],
            b"{}",
            br#"{"error":"invalid_request","message":"no"}"#,
            br#"{"access_token":"","token_type":"Bearer"}"#,
            br#"{"access_token":"a b","token_type":"Bearer"}"#,
            br#"{"access_token":"a\r\nX: y","token_type":"Bearer"}"#,
            br#"{"access_token":"a","token_type":"mac"}"#,
            br#"{"access_token":"a"}"#,
            br#"{"access_token":"a","token_type":"Bearer","expires_in":0}"#,
            br#"{"access_token":"a","token_type":"Bearer","expires_in":"x"}"#,
        ] {
            assert!(parse_session(body).is_none());
        }
        // The kernel tries it after each piece that arrives.
        let whole = br#"{"access_token":"a","token_type":"Bearer"}"#;
        assert!((0..whole.len()).all(|cut| parse_session(&whole[..cut]).is_none()));
        assert!(parse_session(whole).is_some());
    }

    #[test]
    fn a_token_too_long_to_be_kept_is_refused() {
        let reply = |len: usize| {
            let token = "a".repeat(len);
            alloc::format!(r#"{{"access_token":"{token}","token_type":"Bearer"}}"#)
        };
        assert!(parse_session(reply(CREDENTIAL_CAP).as_bytes()).is_some());
        assert!(parse_session(reply(CREDENTIAL_CAP + 1).as_bytes()).is_none());
    }

    #[test]
    fn the_body_is_the_services_json() {
        let mut out = [0; 64];
        let len = login_body(b"ana+x@example.org", b"ABC234", &mut out).unwrap();
        let want = br#"{"email":"ana+x@example.org","enrollment_code":"ABC234"}"#;
        assert_eq!(&out[..len], want);
    }

    #[test]
    fn a_body_that_does_not_fit_or_needs_an_escape_is_refused() {
        assert!(login_body(b"a@b.c", b"ABC234", &mut [0; 40]).is_none());
        for code in [&b""[..], b"AB\"234", b"ABC 23", b"ABC23\n", b"\xc3\xb1BC23"] {
            assert!(login_body(b"a@b.c", code, &mut [0; 64]).is_none());
        }
        for email in [
            &b""[..],
            b"a\"@b.c",
            b"a\\@b.c",
            b"a @b.c",
            b"a\n@b.c",
            b"\xc3\xb1@b.c",
        ] {
            assert!(login_body(email, b"ABC234", &mut [0; 64]).is_none());
        }
    }
}
