//! Interprets input belonging to one trusted Files confirmation frame.

use libnagi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};

#[derive(Clone, Copy)]
pub(super) enum QueuedInput {
    Idle,
    Pending,
    SyncLost,
}

pub(super) fn discard_queued_input(mut read: impl FnMut() -> QueuedInput) -> bool {
    for _ in 0..128 {
        match read() {
            QueuedInput::Idle => return true,
            QueuedInput::Pending => {}
            QueuedInput::SyncLost => return false,
        }
    }
    false
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Choice {
    #[default]
    Deny,
    Confirm,
    /// Refuse and save the refusal. Only Home's search prompts offer it.
    #[cfg_attr(not(feature = "linux-home-app"), allow(dead_code))]
    AlwaysDeny,
    Previous,
    Next,
}

pub(super) struct ConfirmationPages {
    page: usize,
    count: usize,
    single: &'static [Choice],
}

impl ConfirmationPages {
    pub(super) const ROWS: usize = 8;

    pub(super) fn new(rows: usize) -> Self {
        Self {
            page: 0,
            count: rows.div_ceil(Self::ROWS).max(1),
            single: &[Choice::Deny, Choice::Confirm],
        }
    }

    /// One page that offers exactly `choices`.
    #[cfg_attr(not(feature = "linux-home-app"), allow(dead_code))]
    pub(super) fn single(choices: &'static [Choice]) -> Self {
        Self {
            page: 0,
            count: 1,
            single: choices,
        }
    }

    pub(super) fn visible_rows<'a, T>(&self, rows: &'a [T]) -> &'a [T] {
        let start = self.page * Self::ROWS;
        &rows[start..(start + Self::ROWS).min(rows.len())]
    }

    pub(super) fn progress(&self) -> Option<(usize, usize)> {
        (self.count > 1).then_some((self.page + 1, self.count))
    }

    pub(super) fn choices(&self) -> &'static [Choice] {
        use Choice::{Confirm, Deny, Next, Previous};
        match (self.page > 0, self.page + 1 < self.count) {
            (false, false) => self.single,
            (false, true) => &[Deny, Next],
            (true, true) => &[Deny, Previous, Next],
            (true, false) => &[Deny, Previous, Confirm],
        }
    }

    pub(super) fn choose(&mut self, choice: Choice) -> InputResult {
        if !self.choices().contains(&choice) {
            return InputResult::Ignore;
        }
        match choice {
            Choice::Previous => self.page -= 1,
            Choice::Next => self.page += 1,
            Choice::Deny | Choice::Confirm | Choice::AlwaysDeny => {
                return InputResult::Answer(choice)
            }
        }
        InputResult::Redraw
    }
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

    pub(super) fn key(&mut self, code: u16, value: i32, choices: &[Choice]) -> InputResult {
        match (code, value) {
            (INPUT_KEY_ESCAPE, 1) => InputResult::Answer(Choice::Deny),
            (INPUT_KEY_TAB, 1) => {
                self.key_press = None;
                self.pointer_press = None;
                self.focused = choices
                    .iter()
                    .skip_while(|choice| **choice != self.focused)
                    .nth(1)
                    .copied()
                    .unwrap_or_default();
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

    const SINGLE_PAGE: &[Choice] = &[Choice::Deny, Choice::Confirm];

    #[test]
    fn modal_discards_pending_inputs_and_rejects_sync_loss_or_a_full_queue() {
        use QueuedInput::{Idle, Pending, SyncLost};

        let mut pending_then_idle = [Pending, Pending, Idle, SyncLost].into_iter();
        assert!(discard_queued_input(|| pending_then_idle.next().unwrap()));
        assert!(matches!(pending_then_idle.next(), Some(SyncLost)));

        let mut lost = [Pending, SyncLost, Idle].into_iter();
        assert!(!discard_queued_input(|| lost.next().unwrap()));
        assert!(matches!(lost.next(), Some(Idle)));

        let mut reads = 0;
        assert!(!discard_queued_input(|| {
            reads += 1;
            Pending
        }));
        assert_eq!(reads, 128);
    }

    #[test]
    fn confirmation_requires_reaching_the_last_page_in_order() {
        let rows: Vec<_> = (0..19).collect();
        let mut pages = ConfirmationPages::new(rows.len());
        let mut seen = Vec::new();
        let mut input = ConfirmationInput::default();

        for page in 1..=3 {
            assert_eq!(pages.progress(), Some((page, 3)));
            seen.extend_from_slice(pages.visible_rows(&rows));
            if page < 3 {
                assert_eq!(pages.choose(Choice::Confirm), InputResult::Ignore);
                assert_eq!(
                    input.key(INPUT_KEY_TAB, 1, pages.choices()),
                    InputResult::Redraw
                );
                assert_ne!(input.focused(), Choice::Confirm);
                assert_eq!(pages.choose(Choice::Next), InputResult::Redraw);
                input = ConfirmationInput::default();
            }
        }
        assert_eq!(seen, rows);

        assert_eq!(pages.choose(Choice::Next), InputResult::Ignore);
        assert_eq!(
            pages.choose(Choice::Confirm),
            InputResult::Answer(Choice::Confirm)
        );
        assert_eq!(pages.choose(Choice::Previous), InputResult::Redraw);
        assert_eq!(pages.choose(Choice::Confirm), InputResult::Ignore);
        assert_eq!(
            pages.choose(Choice::Deny),
            InputResult::Answer(Choice::Deny)
        );
    }

    #[test]
    fn a_saved_refusal_is_offered_only_where_the_prompt_lists_it() {
        use Choice::{AlwaysDeny, Confirm, Deny};

        let mut plain = ConfirmationPages::new(0);
        assert_eq!(plain.choices(), &[Deny, Confirm]);
        assert_eq!(plain.choose(AlwaysDeny), InputResult::Ignore);

        let mut notice = ConfirmationPages::single(&[Deny]);
        assert_eq!(notice.choose(Confirm), InputResult::Ignore);
        assert_eq!(notice.choose(AlwaysDeny), InputResult::Ignore);

        let mut home = ConfirmationPages::single(&[Deny, Confirm, AlwaysDeny]);
        let mut input = ConfirmationInput::default();
        // Cancel keeps the initial focus, and Escape never saves anything.
        assert_eq!(input.focused(), Deny);
        for focused in [Confirm, AlwaysDeny, Deny, Confirm, AlwaysDeny] {
            input.key(INPUT_KEY_TAB, 1, home.choices());
            assert_eq!(input.focused(), focused);
        }
        assert_eq!(
            input.key(INPUT_KEY_ESCAPE, 1, home.choices()),
            InputResult::Answer(Deny)
        );
        input.key(INPUT_KEY_ENTER, 1, home.choices());
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0, home.choices()),
            InputResult::Answer(AlwaysDeny)
        );
        assert_eq!(home.choose(AlwaysDeny), InputResult::Answer(AlwaysDeny));
    }

    #[test]
    fn keyboard_defaults_to_denial_and_needs_a_fresh_press_and_release() {
        let mut input = ConfirmationInput::default();

        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0, SINGLE_PAGE),
            InputResult::Ignore
        );
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 1, SINGLE_PAGE),
            InputResult::Ignore
        );
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0, SINGLE_PAGE),
            InputResult::Answer(Choice::Deny)
        );

        input.key(INPUT_KEY_ENTER, 1, SINGLE_PAGE);
        assert_eq!(
            input.key(INPUT_KEY_TAB, 1, SINGLE_PAGE),
            InputResult::Redraw
        );
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0, SINGLE_PAGE),
            InputResult::Ignore
        );
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 2, SINGLE_PAGE),
            InputResult::Ignore
        );
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 1, SINGLE_PAGE),
            InputResult::Ignore
        );
        assert_eq!(
            input.key(INPUT_KEY_ENTER, 0, SINGLE_PAGE),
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
        input.key(INPUT_KEY_TAB, 1, SINGLE_PAGE);
        assert_eq!(input.pointer(false, allow), InputResult::Ignore);
        assert_eq!(input.pointer(true, allow), InputResult::Ignore);
        assert_eq!(
            input.pointer(false, allow),
            InputResult::Answer(Choice::Confirm)
        );
    }
}
