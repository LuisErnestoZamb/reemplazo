//! The steps of the install screen (issue #41): choose a disk, type a word,
//! install. A disk without the wipe marker needs another word first (D-62).
//! No drawing, no hardware and no disk access.

/// What has to be typed before anything is written.
pub const WORD: &str = "BORRAR";
/// What has to be typed before that for a disk without the wipe marker.
pub const MARK_WORD: &str = "MARCAR";
const TYPED: usize = WORD.len();
const _: () = assert!(MARK_WORD.len() == TYPED);

/// What may be done with a disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// It carries the wipe marker.
    Marked,
    /// It does not, and may hold somebody's data.
    Unmarked,
    /// It is never erased.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Choose,
    /// Allow erasing a disk without the marker. Nothing is written yet.
    Mark,
    Confirm,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Up,
    Down,
    Enter,
    Escape,
    Char(char),
    Backspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Restart,
    /// Write on this disk now.
    Install(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The disk may not be erased.
    NotAllowed,
    WrongWord,
    /// Refused before anything was written.
    Refused,
}

pub struct Wizard<'a> {
    disks: &'a [Permission],
    pub selected: usize,
    pub step: Step,
    pub problem: Option<Problem>,
    typed: [u8; TYPED],
    len: usize,
    /// More was typed than the word has.
    overflow: usize,
}

impl<'a> Wizard<'a> {
    pub fn new(disks: &'a [Permission]) -> Self {
        Self {
            disks,
            selected: 0,
            step: Step::Choose,
            problem: None,
            typed: [0; TYPED],
            len: 0,
            overflow: 0,
        }
    }

    pub fn typed(&self) -> &[u8] {
        &self.typed[..self.len]
    }

    pub fn apply(&mut self, input: Input) -> Action {
        self.problem = None;
        match (self.step, input) {
            (Step::Choose, Input::Up) => self.selected = self.selected.saturating_sub(1),
            (Step::Choose, Input::Down) => {
                if self.selected + 1 < self.disks.len() {
                    self.selected += 1;
                }
            }
            (Step::Choose, Input::Enter) => match self.disks.get(self.selected) {
                Some(Permission::Marked) => self.go(Step::Confirm),
                Some(Permission::Unmarked) => self.go(Step::Mark),
                Some(Permission::Never) => self.problem = Some(Problem::NotAllowed),
                None => {}
            },
            (Step::Choose, Input::Escape) | (Step::Done, Input::Enter | Input::Escape) => {
                return Action::Restart;
            }
            (Step::Mark | Step::Confirm, Input::Escape) => self.go(Step::Choose),
            (Step::Mark | Step::Confirm, Input::Char(c)) if c.is_ascii_graphic() => {
                if self.len < self.typed.len() {
                    self.typed[self.len] = c as u8;
                    self.len += 1;
                } else {
                    self.overflow += 1;
                }
            }
            (Step::Mark | Step::Confirm, Input::Backspace) => {
                if self.overflow > 0 {
                    self.overflow -= 1;
                } else {
                    self.len = self.len.saturating_sub(1);
                }
            }
            (Step::Mark, Input::Enter) => {
                if self.typed_is(MARK_WORD) {
                    self.go(Step::Confirm);
                } else {
                    self.go(Step::Mark);
                    self.problem = Some(Problem::WrongWord);
                }
            }
            (Step::Confirm, Input::Enter) => {
                if self.typed_is(WORD) {
                    return Action::Install(self.selected);
                }
                self.go(Step::Confirm);
                self.problem = Some(Problem::WrongWord);
            }
            _ => {}
        }
        Action::Nothing
    }

    pub fn finish(&mut self, installed: bool) {
        self.go(if installed { Step::Done } else { Step::Choose });
        self.problem = (!installed).then_some(Problem::Refused);
    }

    fn typed_is(&self, word: &str) -> bool {
        self.overflow == 0 && self.typed() == word.as_bytes()
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.len = 0;
        self.overflow = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::Permission::{Marked, Never, Unmarked};
    use super::*;

    fn type_in(wizard: &mut Wizard, text: &str) {
        for c in text.chars() {
            assert_eq!(wizard.apply(Input::Char(c)), Action::Nothing);
        }
    }

    #[test]
    fn only_the_whole_word_installs_and_on_the_chosen_disk() {
        let mut w = Wizard::new(&[Never, Marked]);
        w.apply(Input::Down);
        w.apply(Input::Down); // stays on the last one
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        for wrong in ["", "si", "BORRA", "borrar", "BORRARR"] {
            type_in(&mut w, wrong);
            assert_eq!(w.apply(Input::Enter), Action::Nothing, "{wrong}");
            assert_eq!(w.problem, Some(Problem::WrongWord));
        }
        type_in(&mut w, "BORRARX");
        w.apply(Input::Backspace);
        assert_eq!(w.apply(Input::Enter), Action::Install(1));
    }

    #[test]
    fn a_disk_that_may_not_be_erased_never_reaches_the_word() {
        let mut w = Wizard::new(&[Never, Marked]);
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        assert_eq!(
            (w.step, w.problem),
            (Step::Choose, Some(Problem::NotAllowed))
        );
        type_in(&mut w, WORD);
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        assert_eq!(w.step, Step::Choose);
    }

    #[test]
    fn an_unmarked_disk_needs_both_words_in_order() {
        let mut w = Wizard::new(&[Unmarked]);
        w.apply(Input::Enter);
        for wrong in ["", WORD, "marcar", "MARCARR"] {
            type_in(&mut w, wrong);
            assert_eq!(w.apply(Input::Enter), Action::Nothing, "{wrong}");
            assert_eq!((w.step, w.problem), (Step::Mark, Some(Problem::WrongWord)));
        }
        type_in(&mut w, MARK_WORD);
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        assert_eq!((w.step, w.typed()), (Step::Confirm, &b""[..]));
        type_in(&mut w, MARK_WORD);
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        type_in(&mut w, WORD);
        assert_eq!(w.apply(Input::Enter), Action::Install(0));
    }

    #[test]
    fn leaving_an_unmarked_disk_takes_the_permission_back() {
        let mut w = Wizard::new(&[Unmarked, Unmarked]);
        w.apply(Input::Enter);
        type_in(&mut w, MARK_WORD);
        w.apply(Input::Enter);
        assert_eq!(w.step, Step::Confirm);
        w.apply(Input::Escape);
        w.apply(Input::Enter);
        assert_eq!((w.selected, w.step), (0, Step::Mark));
        // The same after the installer refused the disk.
        type_in(&mut w, MARK_WORD);
        w.apply(Input::Enter);
        w.finish(false);
        w.apply(Input::Enter);
        assert_eq!((w.selected, w.step), (0, Step::Mark));
        // And for another disk.
        w.apply(Input::Escape);
        w.apply(Input::Down);
        w.apply(Input::Enter);
        assert_eq!((w.selected, w.step), (1, Step::Mark));
        type_in(&mut w, WORD);
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        assert_eq!(w.step, Step::Mark);
    }

    #[test]
    fn going_back_forgets_the_word() {
        let mut w = Wizard::new(&[Marked]);
        w.apply(Input::Enter);
        type_in(&mut w, WORD);
        assert_eq!(w.apply(Input::Escape), Action::Nothing);
        w.apply(Input::Enter);
        assert_eq!(w.apply(Input::Enter), Action::Nothing);
        assert_eq!(w.problem, Some(Problem::WrongWord));
    }

    #[test]
    fn without_disks_only_leaving_works() {
        let mut w = Wizard::new(&[]);
        for input in [Input::Up, Input::Down, Input::Enter] {
            assert_eq!(w.apply(input), Action::Nothing);
        }
        assert_eq!(w.step, Step::Choose);
        assert_eq!(w.apply(Input::Escape), Action::Restart);
    }

    #[test]
    fn the_end_restarts_and_a_refusal_goes_back() {
        let mut w = Wizard::new(&[Marked]);
        w.finish(false);
        assert_eq!((w.step, w.problem), (Step::Choose, Some(Problem::Refused)));
        w.finish(true);
        assert_eq!(w.apply(Input::Char('x')), Action::Nothing);
        assert_eq!(w.apply(Input::Enter), Action::Restart);
    }
}
