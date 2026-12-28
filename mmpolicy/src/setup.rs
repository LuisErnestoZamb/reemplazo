//! The account console's two screens (issues #34 and #35): the form that takes
//! the email and the enrollment code, and the list of devices, which goes without a
//! question. This is what they decide alone: no drawing, no hardware and no network.

/// RFC 5321's limit for an address.
pub const EMAIL_MAX: usize = 254;

/// The email being typed, wiped when it is cleared or dropped.
pub struct Email {
    bytes: [u8; EMAIL_MAX],
    len: usize,
}

impl Email {
    pub const fn new() -> Self {
        Email {
            bytes: [0; EMAIL_MAX],
            len: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// `false` when no address has this character, or there is no room.
    fn push(&mut self, c: char) -> bool {
        if !c.is_ascii() || !email_byte(c as u8) || self.len == EMAIL_MAX {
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

    /// Catches typing mistakes only: the service decides whether it exists.
    fn is_plausible(&self) -> bool {
        let mut parts = self.as_bytes().split(|&b| b == b'@');
        let (Some(user), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        !user.is_empty()
            && domain.contains(&b'.')
            && domain.split(|&b| b == b'.').all(|label| !label.is_empty())
    }
}

impl Default for Email {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Email {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// What RFC 5322 allows in an address without quotes. None of it needs an
/// escape in JSON.
pub const fn email_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'@' | b'.'
                | b'!'
                | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'/'
                | b'='
                | b'?'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
        )
}

/// The part of `bytes` that fits in `width` columns: its end, where the typing
/// happens.
pub fn tail(bytes: &[u8], width: usize) -> &[u8] {
    &bytes[bytes.len().saturating_sub(width)..]
}

/// Characters in an enrollment code.
pub const CODE_LEN: usize = 6;

/// The character as a code has it, or `None` when no code has it. `I`, `O`, `0`
/// and `1` are left out because they are easy to confuse.
pub const fn code_char(c: char) -> Option<u8> {
    let c = c.to_ascii_uppercase();
    match c {
        'A'..='H' | 'J'..='N' | 'P'..='Z' | '2'..='9' => Some(c as u8),
        _ => None,
    }
}

/// The code being typed, wiped when it is cleared or dropped.
pub struct Code {
    bytes: [u8; CODE_LEN],
    len: usize,
}

impl Code {
    pub const fn new() -> Self {
        Code {
            bytes: [0; CODE_LEN],
            len: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn is_full(&self) -> bool {
        self.len == CODE_LEN
    }

    /// `false` when no code has this character. One too many is ignored.
    fn push(&mut self, c: char) -> bool {
        let Some(byte) = code_char(c) else {
            return false;
        };
        if !self.is_full() {
            self.bytes[self.len] = byte;
            self.len += 1;
        }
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

impl Default for Code {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// How a request to the service ended, for signing in and for the list alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    /// The service answered and refused the email, the code or the credential.
    Rejected,
    /// Too many attempts: not again before these seconds.
    TooMany(u32),
    /// The service is not working, and says for how many seconds.
    Unavailable(u32),
    /// There is no network card in use.
    NoCard,
    /// The network gave this machine no address.
    NoAddress,
    /// The service's name did not resolve.
    NoServer,
    /// No connection with a valid certificate. Nothing was sent.
    NoSecureConnection,
    /// The connection broke after sending: the service may have acted on it.
    NoAnswer,
    /// The service took the code and gave no session that can be used: the code
    /// may be spent.
    NoSession,
    /// Any other HTTP status, or an answer that makes no sense.
    ServerError(u16),
    /// The person did not want to wait, and nothing was sent.
    Cancelled,
}

impl Outcome {
    /// What it means for a code that works once.
    pub fn of_a_login(self) -> Self {
        match self {
            Outcome::ServerError(400) => Outcome::Rejected,
            Outcome::ServerError(200..=299) => Outcome::NoSession,
            _ => self,
        }
    }

    /// What it was when the person pressed Escape meanwhile. The key may come
    /// after the answer, or after a code that works once was sent.
    pub fn or_cancelled(self, cancelled: bool) -> Self {
        match self {
            Outcome::NoAddress | Outcome::NoServer | Outcome::NoSecureConnection if cancelled => {
                Outcome::Cancelled
            }
            _ => self,
        }
    }
}

/// The wait the service asked for.
#[derive(Clone, Copy)]
struct Wait {
    until_ms: u64,
}

impl Wait {
    const NONE: Wait = Wait { until_ms: 0 };

    fn after(outcome: Outcome, now_ms: u64) -> Self {
        match outcome {
            Outcome::TooMany(seconds) | Outcome::Unavailable(seconds) => Wait {
                until_ms: now_ms.saturating_add(u64::from(seconds) * 1000),
            },
            _ => Wait::NONE,
        }
    }

    /// Whole seconds still to wait, if any.
    fn left(self, now_ms: u64) -> Option<u32> {
        let left = self.until_ms.saturating_sub(now_ms).div_ceil(1000);
        (left > 0).then(|| u32::try_from(left).unwrap_or(u32::MAX))
    }
}

/// The key that tries again what failed, as Enter does.
pub const fn is_retry(c: char) -> bool {
    matches!(c, 'r' | 'R')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Char(char),
    Backspace,
    Enter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Email,
    Code,
    /// Both are complete and the service has not accepted it yet.
    Ready,
    /// The service accepted it.
    Done,
}

/// Why the form did not go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// No address has the character just typed, or it is too long.
    EmailCharacter,
    /// Enter on something that is not an address.
    Email,
    /// No code has the character just typed.
    Character,
    /// Enter before the six characters.
    Short,
    SignIn(Outcome),
    /// The service asked to wait these seconds more.
    Wait(u32),
}

pub struct Form {
    pub email: Email,
    pub code: Code,
    pub step: Step,
    pub problem: Option<Problem>,
    wait: Wait,
}

impl Form {
    pub const fn new() -> Self {
        Form {
            email: Email::new(),
            code: Code::new(),
            step: Step::Email,
            problem: None,
            wait: Wait::NONE,
        }
    }

    /// Apply one key. `true` asks the caller to sign in and report back
    /// through [`Form::finish`].
    ///
    /// Enter accepts the email, sends both after the code, and repeats a sign-in
    /// that failed on the way, as R does. Backspace goes back to correct the code, and from
    /// an empty code to the email.
    pub fn apply(&mut self, input: Input, now_ms: u64) -> bool {
        let input = match (self.step, input) {
            // Nothing is typed here, so it is not a letter of the code.
            (Step::Ready, Input::Char(c)) if is_retry(c) => Input::Enter,
            _ => input,
        };
        let problem = self.problem.take();
        match (self.step, input) {
            (Step::Email, Input::Char(c)) => {
                if !self.email.push(c) {
                    self.problem = Some(Problem::EmailCharacter);
                }
            }
            (Step::Email, Input::Backspace) => self.email.pop(),
            (Step::Email, Input::Enter) if self.email.is_plausible() => self.step = Step::Code,
            (Step::Email, Input::Enter) => self.problem = Some(Problem::Email),
            (Step::Code, Input::Backspace) if self.code.as_bytes().is_empty() => {
                self.step = Step::Email;
            }
            (Step::Code, Input::Char(c)) => {
                if !self.code.push(c) {
                    self.problem = Some(Problem::Character);
                }
            }
            (Step::Code, Input::Backspace) => self.code.pop(),
            (Step::Code, Input::Enter) if !self.code.is_full() => {
                self.problem = Some(Problem::Short);
            }
            (Step::Code | Step::Ready, Input::Enter) => {
                if let Some(seconds) = self.wait.left(now_ms) {
                    self.problem = Some(Problem::Wait(seconds));
                    return false;
                }
                self.step = Step::Ready;
                return true;
            }
            (Step::Ready, Input::Backspace) => self.step = Step::Code,
            // Nothing to do with it: what the screen says still holds.
            (Step::Ready | Step::Done, _) => self.problem = problem,
        }
        false
    }

    /// Forget what was typed.
    pub fn wipe(&mut self) {
        self.email.wipe();
        self.code.wipe();
    }

    /// Record how the sign-in ended. The code is kept only when trying the same
    /// one again makes sense, and the email until the service accepts it.
    pub fn finish(&mut self, outcome: Outcome, now_ms: u64) {
        self.wait = Wait::after(outcome, now_ms);
        match outcome {
            Outcome::Accepted => {
                self.wipe();
                self.step = Step::Done;
            }
            Outcome::Rejected | Outcome::NoSession => {
                self.code.wipe();
                self.step = Step::Code;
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

/// What the console shows next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    SignIn,
    List,
    /// Nothing more to ask.
    Leave,
}

impl Screen {
    pub fn first(has_session: bool, is_list_new: bool) -> Self {
        if has_session {
            Self::after_sign_in(true, is_list_new)
        } else {
            Screen::SignIn
        }
    }

    /// Who leaves the sign-in without a new session goes on with the old one,
    /// and is not asked about the list: it could not be sent, and a no meant
    /// for the sign-in would be remembered as one to the list.
    pub fn after_sign_in(signed_in: bool, is_list_new: bool) -> Self {
        if signed_in && is_list_new {
            Screen::List
        } else {
            Screen::Leave
        }
    }

    pub fn after_list(sign_in_again: bool) -> Self {
        if sign_in_again {
            Screen::SignIn
        } else {
            Screen::Leave
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListInput {
    /// R or Enter.
    Retry,
    Escape,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStep {
    /// On its way, from the first moment: nobody is asked.
    Sending,
    /// It did not get there; it can be tried again.
    Failed(Outcome),
    /// The service does not know the saved credential any more.
    SignInAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListAction {
    Nothing,
    /// Send it and report back through [`List::finish`].
    Send,
    /// Go on. Another boot sends it if this one did not.
    Leave,
    SignIn,
}

/// Sending the list of devices without a driver, which starts by itself. Once it
/// arrived nothing waits for a key. If it does not arrive, there is one to try
/// again and one to go on without it.
pub struct List {
    pub step: ListStep,
    /// Seconds the person still has to wait to try again, if they tried.
    pub wait_s: Option<u32>,
    wait: Wait,
}

impl List {
    pub const fn new() -> Self {
        List {
            step: ListStep::Sending,
            wait_s: None,
            wait: Wait::NONE,
        }
    }

    pub fn apply(&mut self, input: ListInput, now_ms: u64) -> ListAction {
        self.wait_s = None;
        match (self.step, input) {
            (ListStep::Failed(_), ListInput::Retry) => {
                self.wait_s = self.wait.left(now_ms);
                if self.wait_s.is_some() {
                    ListAction::Nothing
                } else {
                    self.step = ListStep::Sending;
                    ListAction::Send
                }
            }
            (ListStep::SignInAgain, ListInput::Retry) => ListAction::SignIn,
            (ListStep::Failed(_) | ListStep::SignInAgain, ListInput::Escape) => ListAction::Leave,
            _ => ListAction::Nothing,
        }
    }

    /// Record how it went. The answer is what to do without waiting for a key.
    pub fn finish(&mut self, outcome: Outcome, now_ms: u64) -> ListAction {
        self.wait = Wait::after(outcome, now_ms);
        self.step = match outcome {
            Outcome::Accepted => return ListAction::Leave,
            Outcome::Rejected => ListStep::SignInAgain,
            _ => ListStep::Failed(outcome),
        };
        ListAction::Nothing
    }
}

impl Default for List {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(form: &mut Form, text: &str) {
        for c in text.chars() {
            assert!(!form.apply(Input::Char(c), 0));
        }
    }

    const EMAIL: &str = "ana+x@example.org";

    /// The form with the email accepted.
    fn at_the_code() -> Form {
        let mut form = Form::new();
        typed(&mut form, EMAIL);
        assert!(!form.apply(Input::Enter, 0), "an email alone is not sent");
        assert_eq!((form.step, form.problem), (Step::Code, None));
        form
    }

    fn ready(code: &str) -> Form {
        let mut form = at_the_code();
        typed(&mut form, code);
        assert!(form.apply(Input::Enter, 0));
        form
    }

    #[test]
    fn a_code_is_typed_in_any_case_and_signs_in() {
        let mut form = at_the_code();
        typed(&mut form, "ab2z");
        typed(&mut form, "9K");
        assert_eq!(form.code.as_bytes(), b"AB2Z9K");
        typed(&mut form, "7");
        assert_eq!(form.code.as_bytes(), b"AB2Z9K", "a seventh does not fit");
        assert!(form.apply(Input::Enter, 0));
        assert_eq!((form.step, form.problem), (Step::Ready, None));
        form.finish(Outcome::Accepted, 0);
        assert_eq!((form.step, form.problem), (Step::Done, None));
        assert_eq!(form.code.bytes, [0; CODE_LEN]);
        assert_eq!(form.email.bytes, [0; EMAIL_MAX]);
        assert!(!form.apply(Input::Enter, 0));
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
            assert!(!form.apply(Input::Enter, 0));
            assert_eq!(form.step, Step::Email, "{bad}");
            assert_eq!(form.problem, Some(Problem::Email), "{bad}");
        }
    }

    #[test]
    fn an_address_takes_no_character_that_json_escapes_and_never_overflows() {
        let mut form = Form::new();
        for c in " \"\\<>(),:;[]\u{f1}\u{7}\u{7f}\u{140}".chars() {
            form.apply(Input::Char(c), 0);
            assert_eq!(form.problem, Some(Problem::EmailCharacter), "{c:?}");
            assert_eq!(form.email.as_bytes(), b"");
        }
        typed(&mut form, &"a".repeat(EMAIL_MAX));
        assert_eq!(form.problem, None);
        typed(&mut form, "b");
        assert_eq!(form.problem, Some(Problem::EmailCharacter));
        assert_eq!(form.email.as_bytes(), [b'a'; EMAIL_MAX]);
    }

    #[test]
    fn the_email_is_kept_and_backspace_goes_back_to_it() {
        let mut form = ready("ABC234");
        form.finish(Outcome::Rejected, 0);
        assert_eq!(form.email.as_bytes(), EMAIL.as_bytes());
        typed(&mut form, "A");
        form.apply(Input::Backspace, 0);
        assert_eq!(form.step, Step::Code);
        form.apply(Input::Backspace, 0);
        assert_eq!(form.step, Step::Email);
        form.apply(Input::Backspace, 0);
        assert_eq!(form.email.as_bytes(), b"ana+x@example.or");
    }

    #[test]
    fn a_long_line_shows_its_end() {
        assert_eq!(tail(b"abcdef", 4), b"cdef");
        assert_eq!(tail(b"ab", 4), b"ab");
    }

    #[test]
    fn characters_no_code_has_are_refused_as_they_are_typed() {
        let mut form = at_the_code();
        typed(&mut form, "A");
        for c in "IOio01 -@\u{f1}\u{df}\u{131}\u{7}".chars() {
            form.apply(Input::Char(c), 0);
            assert_eq!(form.problem, Some(Problem::Character), "{c:?}");
            assert_eq!(form.code.as_bytes(), b"A");
        }
        typed(&mut form, "b");
        assert_eq!(form.problem, None);
        let taken = (0..=char::MAX as u32)
            .filter_map(char::from_u32)
            .filter_map(code_char)
            .fold(0u64, |set, b| set | 1 << (b - b'0'));
        assert_eq!(taken.count_ones(), 32);
    }

    #[test]
    fn a_short_code_is_not_sent() {
        let mut form = at_the_code();
        assert!(!form.apply(Input::Enter, 0));
        assert_eq!(form.problem, Some(Problem::Short));
        typed(&mut form, "ABCDE");
        assert!(!form.apply(Input::Enter, 0));
        form.apply(Input::Backspace, 0);
        assert_eq!(form.code.bytes, *b"ABCD\0\0");
    }

    #[test]
    fn the_code_is_kept_only_to_try_it_again() {
        let mut form = ready("ABC234");
        for outcome in [
            Outcome::NoServer,
            Outcome::NoAnswer,
            Outcome::ServerError(500),
            Outcome::Cancelled,
        ] {
            form.finish(outcome, 0);
            assert_eq!(form.problem, Some(Problem::SignIn(outcome)));
            // A stray key does not hide the reason.
            assert!(!form.apply(Input::Char('x'), 0));
            assert_eq!(form.problem, Some(Problem::SignIn(outcome)));
            assert_eq!(form.code.as_bytes(), b"ABC234");
            assert!(form.apply(Input::Enter, 0), "Enter tries again");
        }
        form.finish(Outcome::NoServer, 0);
        assert!(!form.apply(Input::Backspace, 0));
        assert_eq!(
            (form.step, form.code.as_bytes()),
            (Step::Code, &b"ABC234"[..])
        );
        assert!(form.apply(Input::Enter, 0));
        form.finish(Outcome::Rejected, 0);
        assert_eq!(form.step, Step::Code);
        assert_eq!(form.code.bytes, [0; CODE_LEN]);
    }

    #[test]
    fn r_tries_a_failed_sign_in_again_and_is_a_letter_of_a_code() {
        let mut form = ready("RRR234");
        assert_eq!(form.code.as_bytes(), b"RRR234");
        for key in ['r', 'R'] {
            form.finish(Outcome::NoAnswer, 0);
            assert!(form.apply(Input::Char(key), 0));
            assert_eq!((form.step, form.problem), (Step::Ready, None));
            assert_eq!(form.code.as_bytes(), b"RRR234");
        }
        // Not before the service allows it.
        form.finish(Outcome::TooMany(60), 0);
        assert!(!form.apply(Input::Char('r'), 59_000));
        assert_eq!(form.problem, Some(Problem::Wait(1)));
        // A refused code is not worth another try: this starts the next one.
        form.finish(Outcome::Rejected, 0);
        assert!(!form.apply(Input::Char('r'), 0));
        assert_eq!(form.code.as_bytes(), b"R");
    }

    #[test]
    fn too_many_attempts_wait_as_long_as_the_service_says() {
        let mut form = ready("ABC234");
        form.finish(Outcome::TooMany(60), 5_000);
        assert!(!form.apply(Input::Enter, 5_000));
        assert_eq!(form.problem, Some(Problem::Wait(60)));
        // Correcting the code does not get around it.
        form.apply(Input::Backspace, 6_000);
        assert!(!form.apply(Input::Enter, 64_999));
        assert_eq!(form.problem, Some(Problem::Wait(1)));
        assert!(form.apply(Input::Enter, 65_000));
        form.finish(Outcome::Unavailable(30), 65_000);
        assert!(!form.apply(Input::Enter, 94_999));
        form.finish(Outcome::TooMany(u32::MAX), u64::MAX - 1);
        assert!(!form.apply(Input::Enter, u64::MAX - 1));
    }

    #[test]
    fn escape_never_hides_that_the_code_may_be_spent() {
        for sent in [
            Outcome::Accepted,
            Outcome::Rejected,
            Outcome::NoAnswer,
            Outcome::TooMany(60),
            Outcome::Unavailable(60),
            Outcome::ServerError(500),
        ] {
            assert_eq!(sent.or_cancelled(true), sent);
        }
        for before in [
            Outcome::NoAddress,
            Outcome::NoServer,
            Outcome::NoSecureConnection,
        ] {
            assert_eq!(before.or_cancelled(true), Outcome::Cancelled);
            assert_eq!(before.or_cancelled(false), before);
        }
    }

    #[test]
    fn a_code_taken_without_a_session_may_be_spent() {
        for status in [200, 201, 204, 299] {
            let outcome = Outcome::ServerError(status).of_a_login();
            assert_eq!(outcome, Outcome::NoSession, "{status}");
        }
        assert_eq!(Outcome::ServerError(400).of_a_login(), Outcome::Rejected);
        for other in [
            Outcome::ServerError(300),
            Outcome::ServerError(500),
            Outcome::NoAnswer,
        ] {
            assert_eq!(other.of_a_login(), other);
        }
        let mut form = ready("ABC234");
        form.finish(Outcome::NoSession, 0);
        assert_eq!((form.step, form.code.bytes), (Step::Code, [0; CODE_LEN]));
        assert_eq!(form.problem, Some(Problem::SignIn(Outcome::NoSession)));
    }

    #[test]
    fn leaving_the_sign_in_after_a_401_leaves_the_list_unsent() {
        assert_eq!(Screen::first(false, true), Screen::SignIn);
        assert_eq!(Screen::first(true, true), Screen::List);
        assert_eq!(Screen::first(true, false), Screen::Leave);

        let mut list = List::new();
        list.finish(Outcome::Rejected, 0);
        assert_eq!(list.apply(ListInput::Retry, 0), ListAction::SignIn);
        assert_eq!(Screen::after_list(true), Screen::SignIn);
        // Escape there: the list is not tried once more with the same session.
        assert_eq!(Screen::after_sign_in(false, true), Screen::Leave);
        // With a new session it can be sent.
        assert_eq!(Screen::after_sign_in(true, true), Screen::List);
        assert_eq!(Screen::after_sign_in(true, false), Screen::Leave);
        assert_eq!(Screen::after_list(false), Screen::Leave);
    }

    #[test]
    fn the_list_goes_without_a_question() {
        let mut list = List::new();
        assert_eq!(list.step, ListStep::Sending);
        // No key is an answer while it is on its way.
        for input in [ListInput::Retry, ListInput::Escape, ListInput::Other] {
            assert_eq!(list.apply(input, 0), ListAction::Nothing);
        }
        // Nor to go on once it arrived.
        assert_eq!(list.finish(Outcome::Accepted, 0), ListAction::Leave);
    }

    #[test]
    fn nothing_about_the_list_keeps_anybody_out() {
        for outcome in [
            Outcome::Rejected,
            Outcome::TooMany(60),
            Outcome::Unavailable(60),
            Outcome::NoCard,
            Outcome::NoAddress,
            Outcome::NoServer,
            Outcome::NoSecureConnection,
            Outcome::NoAnswer,
            Outcome::ServerError(400),
            Outcome::Cancelled,
        ] {
            let mut list = List::new();
            assert_eq!(list.finish(outcome, 0), ListAction::Nothing);
            assert_eq!(list.apply(ListInput::Other, 0), ListAction::Nothing);
            assert_eq!(list.apply(ListInput::Escape, 0), ListAction::Leave);
        }
    }

    #[test]
    fn a_failed_list_is_tried_again_and_not_before_the_wait() {
        let mut list = List::new();
        list.finish(Outcome::NoAnswer, 0);
        assert_eq!(list.apply(ListInput::Retry, 0), ListAction::Send);
        assert_eq!(list.step, ListStep::Sending);
        list.finish(Outcome::TooMany(60), 0);
        assert_eq!(list.apply(ListInput::Retry, 59_001), ListAction::Nothing);
        assert_eq!(list.wait_s, Some(1));
        assert_eq!(list.apply(ListInput::Retry, 60_000), ListAction::Send);
        assert_eq!(list.wait_s, None);
        list.finish(Outcome::Rejected, 0);
        assert_eq!(list.apply(ListInput::Retry, 0), ListAction::SignIn);
    }
}
