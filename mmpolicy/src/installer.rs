//! The steps of the install screen (issue #41): choose a disk, type a word,
//! install. No drawing, no hardware and no disk access.

/// What has to be typed before anything is written.
pub const WORD: &str = "BORRAR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Choose,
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
    /// Which disks may be erased.
    allowed: &'a [bool],
    pub selected: usize,
    pub step: Step,
    pub problem: Option<Problem>,
    typed: [u8; WORD.len()],
    len: usize,
    /// More was typed than the word has.
    overflow: usize,
}

impl<'a> Wizard<'a> {
    pub fn new(allowed: &'a [bool]) -> Self {
        Self {
            allowed,
            selected: 0,
            step: Step::Choose,
            problem: None,
            typed: [0; WORD.len()],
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
                if self.selected + 1 < self.allowed.len() {
                    self.selected += 1;
                }
            }
            (Step::Choose, Input::Enter) => match self.allowed.get(self.selected) {
                Some(true) => self.go(Step::Confirm),
                Some(false) => self.problem = Some(Problem::NotAllowed),
                None => {}
            },
            (Step::Choose, Input::Escape) | (Step::Done, Input::Enter | Input::Escape) => {
                return Action::Restart;
            }
            (Step::Confirm, Input::Escape) => self.go(Step::Choose),
            (Step::Confirm, Input::Char(c)) if c.is_ascii_graphic() => {
                if self.len < self.typed.len() {
                    self.typed[self.len] = c as u8;
                    self.len += 1;
                } else {
                    self.overflow += 1;
                }
            }
            (Step::Confirm, Input::Backspace) => {
                if self.overflow > 0 {
                    self.overflow -= 1;
                } else {
                    self.len = self.len.saturating_sub(1);
                }
            }
            (Step::Confirm, Input::Enter) => {
                if self.overflow == 0 && self.typed() == WORD.as_bytes() {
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

    fn go(&mut self, step: Step) {
        self.step = step;
        self.len = 0;
        self.overflow = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_in(wizard: &mut Wizard, text: &str) {
        for c in text.chars() {
            assert_eq!(wizard.apply(Input::Char(c)), Action::Nothing);
        }
    }

    #[test]
    fn only_the_whole_word_installs_and_on_the_chosen_disk() {
        let mut w = Wizard::new(&[false, true]);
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
        let mut w = Wizard::new(&[false, true]);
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
    fn going_back_forgets_the_word() {
        let mut w = Wizard::new(&[true]);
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
        let mut w = Wizard::new(&[true]);
        w.finish(false);
        assert_eq!((w.step, w.problem), (Step::Choose, Some(Problem::Refused)));
        w.finish(true);
        assert_eq!(w.apply(Input::Char('x')), Action::Nothing);
        assert_eq!(w.apply(Input::Enter), Action::Restart);
    }
}
