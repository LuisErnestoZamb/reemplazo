//! The account form of the temporary setup console (issue #34).
//!
//! On a machine whose screen cannot show the desktop, a text console asks for
//! an email address and a token. This is the form alone: no drawing, no
//! hardware and no network.

/// RFC 5321's limit for an address.
pub const EMAIL_MAX: usize = 254;
/// Room for a long signed token.
pub const TOKEN_MAX: usize = 1024;

/// A line of printable ASCII, wiped when it is cleared or dropped.
pub struct Line<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Line<N> {
    pub const fn new() -> Self {
        Line {
            bytes: [0; N],
            len: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// Append a character. `false` when it does not belong in an address or a
    /// token (spaces included), or the line is full.
    fn push(&mut self, c: char) -> bool {
        if !c.is_ascii_graphic() || self.len == N {
            return false;
        }
        self.bytes[self.len] = c as u8;
        self.len += 1;
        true
    }

    fn pop(&mut self) {
        if self.len > 0 {
            self.len -= 1;
            self.bytes[self.len] = 0;
        }
    }

    pub fn wipe(&mut self) {
        self.bytes.fill(0);
        self.len = 0;
        // Keep the compiler from dropping the stores as dead.
        core::hint::black_box(&self.bytes);
    }
}

impl<const N: usize> Default for Line<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Drop for Line<N> {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Email,
    Token,
    /// Both are filled in and the service has not answered yet.
    Ready,
    /// The service accepted them.
    Done,
}

/// How an attempt to sign in ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    /// The service answered and refused the email or the token.
    Rejected,
    /// There is no network card in use.
    NoCard,
    /// The network gave this machine no address.
    NoAddress,
    /// The service's name did not resolve.
    NoServer,
    /// No connection with a valid certificate, or it broke.
    NoSecureConnection,
    /// Any other HTTP status.
    ServerError(u16),
    /// The person did not want to wait for the answer.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Char(char),
    Backspace,
    Enter,
}

/// Why Enter did not move on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Email,
    EmptyToken,
    SignIn(Outcome),
}

pub struct Form {
    pub email: Line<EMAIL_MAX>,
    pub token: Line<TOKEN_MAX>,
    pub step: Step,
    pub problem: Option<Problem>,
}

impl Form {
    pub const fn new() -> Self {
        Form {
            email: Line::new(),
            token: Line::new(),
            step: Step::Email,
            problem: None,
        }
    }

    /// Apply one key. `true` asks the caller to sign in and report back
    /// through [`Form::finish`].
    ///
    /// Enter accepts the current field, repeats a sign-in that failed on the
    /// way, and starts over after a good one. Backspace goes back a field when
    /// there is nothing to erase.
    pub fn apply(&mut self, input: Input) -> bool {
        let problem = self.problem.take();
        match (self.step, input) {
            (Step::Email, Input::Char(c)) => {
                self.email.push(c);
            }
            (Step::Token, Input::Char(c)) => {
                self.token.push(c);
            }
            (Step::Email, Input::Backspace) => self.email.pop(),
            (Step::Token, Input::Backspace) if self.token.len == 0 => self.step = Step::Email,
            (Step::Token, Input::Backspace) => self.token.pop(),
            (Step::Email, Input::Enter) if plausible_email(self.email.as_bytes()) => {
                self.step = Step::Token;
            }
            (Step::Email, Input::Enter) => self.problem = Some(Problem::Email),
            (Step::Token, Input::Enter) if self.token.len > 0 => {
                self.step = Step::Ready;
                return true;
            }
            (Step::Token, Input::Enter) => self.problem = Some(Problem::EmptyToken),
            (Step::Ready, Input::Enter) => return true,
            (Step::Ready, Input::Backspace) => self.step = Step::Token,
            (Step::Done, Input::Enter) => self.step = Step::Email,
            // Nothing to do with it: what the screen says still holds.
            (Step::Ready | Step::Done, _) => self.problem = problem,
        }
        false
    }

    /// Record how the sign-in ended. The token is kept only when trying the
    /// same one again makes sense.
    pub fn finish(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Accepted => {
                self.token.wipe();
                self.step = Step::Done;
            }
            Outcome::Rejected => {
                self.token.wipe();
                self.step = Step::Token;
                self.problem = Some(Problem::SignIn(outcome));
            }
            _ => self.problem = Some(Problem::SignIn(outcome)),
        }
    }
}

impl Default for Form {
    fn default() -> Self {
        Self::new()
    }
}

/// Catches typing mistakes only; the server decides whether it exists.
fn plausible_email(address: &[u8]) -> bool {
    let mut parts = address.split(|&b| b == b'@');
    let (Some(user), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !user.is_empty()
        && domain.contains(&b'.')
        && domain.split(|&b| b == b'.').all(|label| !label.is_empty())
}

/// The part of a line `width` columns wide that keeps its end, where the
/// typing happens, in view.
pub fn tail(bytes: &[u8], width: usize) -> &[u8] {
    &bytes[bytes.len().saturating_sub(width)..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(form: &mut Form, text: &str) {
        for c in text.chars() {
            form.apply(Input::Char(c));
        }
    }

    #[test]
    fn email_then_token_then_signed_in() {
        let mut form = Form::new();
        typed(&mut form, "ana@example.org");
        form.apply(Input::Enter);
        assert_eq!(form.step, Step::Token);
        typed(&mut form, "s3cret");
        assert!(form.apply(Input::Enter));
        assert_eq!(form.step, Step::Ready);
        assert_eq!(form.email.as_bytes(), b"ana@example.org");
        assert_eq!(form.token.as_bytes(), b"s3cret");
        form.finish(Outcome::Accepted);
        assert_eq!((form.step, form.problem), (Step::Done, None));
        assert!(form.token.bytes.iter().all(|&b| b == 0));
        // Starting over keeps the address.
        assert!(!form.apply(Input::Enter));
        assert_eq!(form.step, Step::Email);
        assert_eq!(form.email.as_bytes(), b"ana@example.org");
    }

    #[test]
    fn a_failed_sign_in_keeps_the_token_only_to_try_it_again() {
        let mut form = Form::new();
        typed(&mut form, "ana@example.org");
        form.apply(Input::Enter);
        typed(&mut form, "tok");
        assert!(form.apply(Input::Enter));
        form.finish(Outcome::NoServer);
        assert_eq!(form.problem, Some(Problem::SignIn(Outcome::NoServer)));
        assert_eq!(form.token.as_bytes(), b"tok");
        assert!(!form.apply(Input::Char('x')));
        assert_eq!(form.problem, Some(Problem::SignIn(Outcome::NoServer)));
        assert!(form.apply(Input::Enter), "Enter tries again");
        assert_eq!(form.problem, None);
        form.finish(Outcome::ServerError(500));
        assert!(!form.apply(Input::Backspace));
        assert_eq!(
            (form.step, form.token.as_bytes()),
            (Step::Token, &b"tok"[..])
        );
        assert!(form.apply(Input::Enter));
        form.finish(Outcome::Cancelled);
        assert_eq!(form.token.as_bytes(), b"tok");
        assert!(form.apply(Input::Enter), "and so after cancelling");
        form.finish(Outcome::Rejected);
        assert_eq!(form.step, Step::Token);
        assert!(form.token.bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn a_mistyped_address_is_not_accepted() {
        for bad in [
            "",
            "ana",
            "@example.org",
            "ana@",
            "ana@example",
            "ana@.org",
            "ana@example.",
            "a@b@c.org",
            "ana@example..org",
        ] {
            let mut form = Form::new();
            typed(&mut form, bad);
            form.apply(Input::Enter);
            assert_eq!(form.step, Step::Email, "{bad}");
            assert_eq!(form.problem, Some(Problem::Email), "{bad}");
        }
    }

    #[test]
    fn an_empty_token_is_not_accepted_and_backspace_returns_to_the_email() {
        let mut form = Form::new();
        typed(&mut form, "ana@example.org");
        form.apply(Input::Enter);
        form.apply(Input::Enter);
        assert_eq!(form.problem, Some(Problem::EmptyToken));
        typed(&mut form, "x");
        assert_eq!(form.problem, None);
        form.apply(Input::Backspace);
        assert_eq!((form.step, form.token.bytes[0]), (Step::Token, 0));
        form.apply(Input::Backspace);
        assert_eq!(form.step, Step::Email);
    }

    #[test]
    fn a_line_takes_only_printable_ascii_and_never_overflows() {
        let mut line = Line::<3>::new();
        assert!(!line.push(' ') && !line.push('ñ') && !line.push('\u{7}'));
        assert!(line.push('a') && line.push('b') && line.push('c'));
        assert!(!line.push('d'));
        assert_eq!(line.as_bytes(), b"abc");
        line.wipe();
        assert_eq!((line.as_bytes(), line.bytes), (&b""[..], [0; 3]));
        line.pop();
        assert_eq!(line.len, 0);
    }

    #[test]
    fn a_long_line_shows_its_end() {
        assert_eq!(tail(b"abcdef", 4), b"cdef");
        assert_eq!(tail(b"ab", 4), b"ab");
    }
}
