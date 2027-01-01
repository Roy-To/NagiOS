//! The development Home question screen. Prompts and replies live only here.

use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use nagi_home_owner_channel::{LocalAiOperation, LocalAiResult, MAX_LOCAL_AI_PROMPT_BYTES};
use nagi_ui::interaction::KeyCode;

use super::keys::Press;
use crate::surface::{draw_local_ai, SearchImage};
use crate::{Locale, LocalizationCatalog};

const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Question {
    prompt: String,
    state: State,
    answer: Option<String>,
    status: Option<&'static str>,
    first_line: usize,
}

#[derive(Default)]
enum State {
    #[default]
    Ready,
    Starting {
        cancelled: bool,
    },
    Running {
        attempt: NonZeroU64,
        poll_at: Instant,
        cancelled: bool,
    },
}

pub(super) enum Edit {
    Keep,
    Close,
    Send(LocalAiOperation),
}

impl Question {
    /// A fixed question for the Japanese development boot when no IME is available.
    pub(super) fn japanese_example() -> Self {
        Self {
            prompt: "2たす3はいくつですか？".to_owned(),
            ..Self::default()
        }
    }

    pub(super) fn edit(&mut self, press: Press) -> Edit {
        match (&mut self.state, press) {
            (State::Ready, Press::Navigation(KeyCode::Escape)) => return Edit::Close,
            (
                State::Starting { cancelled } | State::Running { cancelled, .. },
                Press::Navigation(KeyCode::Escape),
            ) => {
                *cancelled = true;
                self.status = Some("ask.stopped");
            }
            (State::Ready, Press::Text(ch))
                if self.prompt.len() + ch.len_utf8() <= MAX_LOCAL_AI_PROMPT_BYTES =>
            {
                self.prompt.push(ch);
                self.clear_answer();
            }
            (State::Ready, Press::Backspace | Press::Delete) => {
                self.prompt.pop();
                self.clear_answer();
            }
            (State::Ready, Press::Navigation(KeyCode::Enter)) => {
                if self.prompt.trim().is_empty() {
                    self.status = Some("ask.invalid");
                    return Edit::Keep;
                }
                self.clear_answer();
                self.state = State::Starting { cancelled: false };
                self.status = Some("ask.loading");
                return Edit::Send(LocalAiOperation::Start {
                    prompt: self.prompt.clone(),
                });
            }
            (State::Ready, Press::Navigation(KeyCode::ArrowUp)) => {
                self.first_line = self.first_line.saturating_sub(1);
            }
            (State::Ready, Press::Navigation(KeyCode::ArrowDown)) if self.answer.is_some() => {
                self.first_line += 1;
            }
            _ => {}
        }
        Edit::Keep
    }

    pub(super) fn next_poll(&self) -> Option<Instant> {
        let State::Running {
            poll_at, cancelled, ..
        } = self.state
        else {
            return None;
        };
        Some(if cancelled { Instant::now() } else { poll_at })
    }

    pub(super) fn follow_up(&self) -> Option<LocalAiOperation> {
        let State::Running {
            attempt,
            poll_at,
            cancelled,
        } = self.state
        else {
            return None;
        };
        if cancelled {
            Some(LocalAiOperation::Cancel { attempt })
        } else if Instant::now() >= poll_at {
            Some(LocalAiOperation::Poll { attempt })
        } else {
            None
        }
    }

    pub(super) fn receive(&mut self, result: LocalAiResult) {
        let cancelled = matches!(
            self.state,
            State::Starting { cancelled: true }
                | State::Running {
                    cancelled: true,
                    ..
                }
        );
        self.state = State::Ready;
        self.status = match result {
            LocalAiResult::Accepted { attempt } | LocalAiResult::Pending { attempt } => {
                self.state = State::Running {
                    attempt,
                    poll_at: Instant::now() + POLL_INTERVAL,
                    cancelled,
                };
                Some(if cancelled {
                    "ask.stopped"
                } else {
                    "ask.generating"
                })
            }
            _ if cancelled => Some("ask.stopped"),
            LocalAiResult::Answer { text, .. } => {
                self.answer = Some(text);
                None
            }
            LocalAiResult::Cancelled { .. } => Some("ask.stopped"),
            LocalAiResult::Unavailable => Some("ask.unavailable"),
            LocalAiResult::Busy => Some("ask.busy"),
            LocalAiResult::Failed { .. } => Some("ask.failed"),
        };
    }

    fn clear_answer(&mut self) {
        self.answer = None;
        self.first_line = 0;
        self.status = None;
    }

    pub(super) fn draw(&mut self, size: (u16, u16), locale: Locale) -> SearchImage {
        let text = |key| LocalizationCatalog.resolve(key, locale);
        let title = text("ask.title");
        let question = text("ask.question");
        let keys = text(if matches!(self.state, State::Ready) {
            "ask.key_edit"
        } else {
            "ask.key_stop"
        });
        let status = self.status.map(text);
        let body = self.answer.as_deref().or(status.as_deref()).unwrap_or("");
        draw_local_ai(
            size,
            &title,
            &question,
            &self.prompt,
            body,
            &keys,
            &mut self.first_line,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_before_admission_drops_an_answer_even_if_poll_races_cancel() {
        let mut screen = Question::default();
        screen.edit(Press::Text('Q'));
        assert!(matches!(
            screen.edit(Press::Navigation(KeyCode::Enter)),
            Edit::Send(LocalAiOperation::Start { prompt }) if prompt == "Q"
        ));
        screen.edit(Press::Navigation(KeyCode::Escape));
        let attempt = NonZeroU64::MIN;
        screen.receive(LocalAiResult::Accepted { attempt });
        assert_eq!(
            screen.follow_up(),
            Some(LocalAiOperation::Cancel { attempt })
        );
        screen.receive(LocalAiResult::Answer {
            attempt,
            text: "late".into(),
        });
        assert!(screen.answer.is_none());
        assert_eq!(screen.status, Some("ask.stopped"));
    }

    #[test]
    fn question_and_answer_are_separate_and_the_prompt_is_bounded() {
        let mut screen = Question::default();
        for _ in 0..MAX_LOCAL_AI_PROMPT_BYTES {
            screen.edit(Press::Text('日'));
        }
        assert_eq!(screen.prompt.len(), MAX_LOCAL_AI_PROMPT_BYTES / 3 * 3);
        assert!(matches!(
            screen.edit(Press::Navigation(KeyCode::Enter)),
            Edit::Send(_)
        ));
        screen.receive(LocalAiResult::Accepted {
            attempt: NonZeroU64::MIN,
        });
        screen.receive(LocalAiResult::Answer {
            attempt: NonZeroU64::MIN,
            text: "Answer".into(),
        });
        assert_eq!(screen.answer.as_deref(), Some("Answer"));
        screen.edit(Press::Text('X'));
        assert!(screen.answer.is_none());
    }
}
