//! Wire format of the account service's login (issue #35).
//!
//! `POST /login` takes `{"email":…,"token":…}` and answers 200 with
//! `{"access_token":…,"token_type":"Bearer","expires_in":…}`, or an error
//! status. The reply is untrusted input.

use serde::Deserialize;

/// What the service grants. Borrowed from the reply, so no copy of the access
/// token outlives the caller's buffer.
#[derive(Deserialize)]
pub struct Session<'a> {
    pub access_token: &'a str,
    token_type: &'a str,
    /// Seconds.
    pub expires_in: u64,
}

/// Parse a 200 reply. `None` unless it grants a bearer token that is safe to
/// put in a header.
pub fn parse_session(body: &[u8]) -> Option<Session<'_>> {
    let session: Session = serde_json::from_slice(body).ok()?;
    let usable = !session.access_token.is_empty()
        && session.access_token.bytes().all(|b| b.is_ascii_graphic())
        && session.token_type.eq_ignore_ascii_case("bearer")
        && session.expires_in > 0;
    usable.then_some(session)
}

/// Write the login request's body into `out`. No heap copy of the token is
/// made. `None` when it does not fit, or a value is not printable ASCII.
pub fn login_body(email: &[u8], token: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut len = 0;
    let mut put = |bytes: &[u8]| {
        out.get_mut(len..len + bytes.len())?.copy_from_slice(bytes);
        len += bytes.len();
        Some(())
    };
    for (label, value) in [
        (&b"{\"email\":\""[..], email),
        (&b"\",\"token\":\""[..], token),
    ] {
        put(label)?;
        for &byte in value {
            match byte {
                b'"' | b'\\' => put(&[b'\\', byte])?,
                b' '..=b'~' => put(&[byte])?,
                _ => return None,
            }
        }
    }
    put(b"\"}")?;
    Some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_services_own_reply_is_accepted() {
        let session = parse_session(
            br#"{"access_token":"aaa.bbb.","token_type":"Bearer","expires_in":3600}"#,
        )
        .unwrap();
        assert_eq!(
            (session.access_token, session.expires_in),
            ("aaa.bbb.", 3600)
        );
    }

    #[test]
    fn anything_that_is_not_a_session_is_refused() {
        for body in [
            &b""[..],
            b"{}",
            br#"{"error":"invalid_request","message":"no"}"#,
            br#"{"access_token":"","token_type":"Bearer","expires_in":3600}"#,
            br#"{"access_token":"a b","token_type":"Bearer","expires_in":3600}"#,
            br#"{"access_token":"a\r\nX: y","token_type":"Bearer","expires_in":3600}"#,
            br#"{"access_token":"a","token_type":"mac","expires_in":3600}"#,
            br#"{"access_token":"a","token_type":"Bearer","expires_in":0}"#,
            br#"{"access_token":"a","token_type":"Bearer","expires_in":3600"#,
        ] {
            assert!(parse_session(body).is_none());
        }
    }

    #[test]
    fn the_body_is_json_whatever_the_token_holds() {
        let token = br#"a"b\c{}"#;
        let mut out = [0; 128];
        let len = login_body(b"ana@example.com", token, &mut out).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out[..len]).unwrap();
        assert_eq!(value["email"], "ana@example.com");
        assert_eq!(value["token"], core::str::from_utf8(token).unwrap());
    }

    #[test]
    fn a_body_that_does_not_fit_or_is_not_ascii_is_refused() {
        assert!(login_body(b"a@b.c", b"t", &mut [0; 20]).is_none());
        assert!(login_body(b"a@b.c", b"t\n", &mut [0; 128]).is_none());
        assert!(login_body("ñ@b.c".as_bytes(), b"t", &mut [0; 128]).is_none());
    }
}
