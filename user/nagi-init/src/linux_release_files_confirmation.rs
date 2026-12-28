//! Interprets input belonging to one trusted Files confirmation frame.

use libnagi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Choice {
    #[default]
    Deny,
    Confirm,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InputResult {
    Ignore,
    Redraw,
    Answer(Choice),
}

#[derive(Default)]
pub(super) struct ConfirmationInput {
    focused: Choice,
    key_press: Option<Choice>,
    pointer_press: Option<Choice>,
}

impl ConfirmationInput {
    pub(super) fn focused(&self) -> Choice {
        self.focused
    }

    pub(super) fn key(&mut self, code: u16, value: i32) -> InputResult {
        match (code, value) {
            (INPUT_KEY_ESCAPE, 1) => InputResult::Answer(Choice::Deny),
            (INPUT_KEY_TAB, 1) => {
                self.key_press = None;
                self.pointer_press = None;
                self.focused = match self.focused {
                    Choice::Deny => Choice::Confirm,
                    Choice::Confirm => Choice::Deny,
                };
                InputResult::Redraw
            }
            (INPUT_KEY_ENTER, 1) => {
                self.pointer_press = None;
                self.key_press = Some(self.focused);
                InputResult::Ignore
            }
            (INPUT_KEY_ENTER, 0) => self
                .key_press
                .take()
                .map_or(InputResult::Ignore, InputResult::Answer),
            _ => InputResult::Ignore,
        }
    }

    pub(super) fn pointer(&mut self, pressed: bool, hit: Option<Choice>) -> InputResult {
        if pressed {
            self.key_press = None;
            self.pointer_press = hit;
            return InputResult::Ignore;
        }
        self.pointer_press
            .take()
            .filter(|choice| Some(*choice) == hit)
            .map_or(InputResult::Ignore, InputResult::Answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_defaults_to_denial_and_needs_a_fresh_press_and_release() {
        let mut input = ConfirmationInput::default();

        assert_eq!(input.key(INPUT_KEY_ENTER, 0), InputResult::Ignore);
        assert_eq!(input.key(INPUT_KEY_ENTER, 1), InputResult::Ignore);
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0),
            InputResult::Answer(Choice::Deny)
        );

        input.key(INPUT_KEY_ENTER, 1);
        assert_eq!(input.key(INPUT_KEY_TAB, 1), InputResult::Redraw);
        assert_eq!(input.key(INPUT_KEY_ENTER, 0), InputResult::Ignore);
        assert_eq!(input.key(INPUT_KEY_ENTER, 2), InputResult::Ignore);
        assert_eq!(input.key(INPUT_KEY_ENTER, 1), InputResult::Ignore);
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0),
            InputResult::Answer(Choice::Confirm)
        );
    }

    #[test]
    fn pointer_must_press_and_release_the_same_choice_without_switching_input() {
        let mut input = ConfirmationInput::default();
        let allow = Some(Choice::Confirm);

        assert_eq!(input.pointer(false, allow), InputResult::Ignore);
        assert_eq!(input.pointer(true, None), InputResult::Ignore);
        assert_eq!(input.pointer(false, allow), InputResult::Ignore);
        input.pointer(true, Some(Choice::Deny));
        assert_eq!(input.pointer(false, allow), InputResult::Ignore);
        input.pointer(true, allow);
        input.key(INPUT_KEY_TAB, 1);
        assert_eq!(input.pointer(false, allow), InputResult::Ignore);
        assert_eq!(input.pointer(true, allow), InputResult::Ignore);
        assert_eq!(
            input.pointer(false, allow),
            InputResult::Answer(Choice::Confirm)
        );
    }
}
