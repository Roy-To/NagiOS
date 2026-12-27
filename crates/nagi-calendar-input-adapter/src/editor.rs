//! Shared form state for Calendar's normal create and edit flows.

use nagi_calendar_core::model::{CalendarId, DurationMode, EventDraft, Schedule};
use nagi_calendar_core::time::{Date, LocalDateTime, ResolveChoice, ZoneId, DAY, SECOND};
use nagi_calendar_core::{Error, Result};
use nagi_ui::interaction::KeyCode;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalendarKey {
    Navigation(KeyCode),
    Backspace,
    Delete,
    Space,
    Text(char),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorAction {
    Continue,
    Cancel,
    Submit,
}

/// Why the form is not an event that can be saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorProblem {
    TitleRequired,
    InvalidDateTime,
    EndNotAfterStart,
    /// A part of the event that has no field here.
    Other,
}

/// A problem, the field to correct, and the error `draft` reports for it.
struct Rejection {
    problem: EditorProblem,
    field: Option<usize>,
    error: Error,
}

pub struct CalendarEditor {
    original: EventDraft,
    fields: [String; 5],
    focused: usize,
    editable_times: bool,
    /// From the start to the end, where the end follows an edited start: see
    /// [`Self::with_end_following_start`]. `None` once the user edits the end.
    kept_length: Option<i64>,
    /// Where the focused field is edited, in bytes. At its end unless
    /// `moves_caret`.
    caret: usize,
    moves_caret: bool,
    signs_in_title: bool,
}

impl CalendarEditor {
    pub fn new(calendar: CalendarId, date: Date) -> Result<Self> {
        let start = LocalDateTime::new(date, 9, 0, 0, 0)?;
        let end = LocalDateTime::new(date, 10, 0, 0, 0)?;
        Ok(Self::edit(EventDraft::new(
            calendar,
            "",
            Schedule::Zoned {
                start,
                end,
                zone: ZoneId::new("Asia/Tokyo")?,
                start_choice: ResolveChoice::Earlier,
                end_choice: ResolveChoice::Earlier,
                duration_mode: DurationMode::Wall,
            },
        )))
    }

    pub fn edit(original: EventDraft) -> Self {
        let mut fields = std::array::from_fn(|_| String::new());
        fields[0] = original.title.clone();
        let editable_times = match &original.schedule {
            Schedule::Zoned {
                start, end, zone, ..
            } if zone.as_str() == "Asia/Tokyo" && original.recurrence.is_none() => {
                fields[1] = date_digits(start.date());
                fields[2] = time_digits(*start);
                fields[3] = date_digits(end.date());
                fields[4] = time_digits(*end);
                [start, end]
                    .iter()
                    .all(|time| time.naive_micros() % (60 * SECOND) == 0)
            }
            _ => false,
        };
        Self {
            original,
            caret: fields[0].len(),
            fields,
            focused: 0,
            editable_times,
            kept_length: None,
            moves_caret: false,
            signs_in_title: false,
        }
    }

    /// Lets the end move with an edited start, so that the event keeps its
    /// length, until the user edits the end. Off unless a screen asks for it.
    #[must_use]
    pub fn with_end_following_start(mut self) -> Self {
        if let Schedule::Zoned { start, end, .. } = &self.original.schedule {
            self.kept_length = Some(end.naive_micros() - start.naive_micros());
        }
        self
    }

    /// Lets Left, Right, Home and End move the caret, and Delete remove what is
    /// after it. Off unless a screen asks for it, since the screen has to draw
    /// the caret.
    #[must_use]
    pub fn with_moving_caret(mut self) -> Self {
        self.moves_caret = true;
        self
    }

    /// Lets the title take the printable ASCII signs, not only letters, digits
    /// and spaces. Off unless a screen asks for it.
    #[must_use]
    pub fn with_signs_in_title(mut self) -> Self {
        self.signs_in_title = true;
        self
    }

    /// Where the focused field is edited, in bytes, if the caret can move.
    pub fn caret(&self) -> Option<usize> {
        self.moves_caret.then_some(self.caret)
    }

    pub fn fields(&self) -> &[String; 5] {
        &self.fields
    }

    pub fn focused(&self) -> usize {
        self.focused
    }

    pub fn field_count(&self) -> usize {
        if self.editable_times {
            5
        } else {
            1
        }
    }

    pub fn handle(&mut self, key: CalendarKey) -> EditorAction {
        use CalendarKey::{Backspace, Delete, Navigation, Space, Text};
        let count = self.field_count();
        match key {
            Navigation(KeyCode::Escape) => return EditorAction::Cancel,
            Navigation(KeyCode::Enter) => return EditorAction::Submit,
            Navigation(KeyCode::Tab | KeyCode::ArrowDown) => self.focus((self.focused + 1) % count),
            Navigation(KeyCode::ArrowUp) => self.focus((self.focused + count - 1) % count),
            Backspace => {
                if let Some(before) = self.before_caret() {
                    self.caret = before;
                    self.remove_after_caret();
                }
            }
            Space => {
                if self.focused == 0 && self.fields[0].chars().count() < 64 {
                    self.insert(' ');
                }
            }
            Text(ch) => {
                let field = &self.fields[self.focused];
                let max = match self.focused {
                    0 => 64,
                    1 | 3 => 8,
                    _ => 4,
                };
                let valid = if self.focused == 0 {
                    ch.is_ascii_alphanumeric() || (self.signs_in_title && ch.is_ascii_punctuation())
                } else {
                    ch.is_ascii_digit()
                };
                if valid && field.chars().count() < max {
                    self.insert(ch);
                }
            }
            // Nothing is after a caret that does not move.
            Delete => self.remove_after_caret(),
            Navigation(key) if self.moves_caret => match key {
                KeyCode::ArrowLeft => self.caret = self.before_caret().unwrap_or(0),
                KeyCode::ArrowRight => {
                    let after = self.fields[self.focused][self.caret..].chars().next();
                    self.caret += after.map_or(0, char::len_utf8);
                }
                KeyCode::Home => self.caret = 0,
                KeyCode::End => self.caret = self.fields[self.focused].len(),
                _ => {}
            },
            _ => {}
        }
        EditorAction::Continue
    }

    /// Goes to the end of a field.
    fn focus(&mut self, field: usize) {
        self.focused = field;
        self.caret = self.fields[field].len();
    }

    /// Where the character before the caret starts.
    fn before_caret(&self) -> Option<usize> {
        let before = &self.fields[self.focused][..self.caret];
        before.char_indices().next_back().map(|(start, _)| start)
    }

    fn insert(&mut self, character: char) {
        self.fields[self.focused].insert(self.caret, character);
        self.caret += character.len_utf8();
        self.field_edited();
    }

    fn remove_after_caret(&mut self) {
        let field = &mut self.fields[self.focused];
        if self.caret < field.len() {
            field.remove(self.caret);
            self.field_edited();
        }
    }

    /// Moves the end with an edited start, unless the user has edited the end.
    fn field_edited(&mut self) {
        match self.focused {
            1 | 2 => {}
            3 | 4 => {
                self.kept_length = None;
                return;
            }
            _ => return,
        }
        // While the start is half typed, or where the end would leave the
        // calendar, the end stays as it is.
        let moved = self.kept_length.and_then(|length| {
            let date = parse_date(&self.fields[1]).ok()?;
            let start = parse_time(date, &self.fields[2]).ok()?;
            start.checked_add(length).ok()
        });
        if let Some(end) = moved {
            self.fields[3] = date_digits(end.date());
            self.fields[4] = time_digits(end);
        }
    }

    pub fn draft(&self) -> Result<EventDraft> {
        self.check().map_err(|rejection| rejection.error)
    }

    /// Like [`Self::draft`], but names the first problem and moves the focus to
    /// the field to correct.
    pub fn submit(&mut self) -> core::result::Result<EventDraft, EditorProblem> {
        self.check().map_err(|rejection| {
            if let Some(field) = rejection.field.filter(|field| *field != self.focused) {
                self.focus(field);
            }
            rejection.problem
        })
    }

    fn check(&self) -> core::result::Result<EventDraft, Rejection> {
        let reject = |problem, field| {
            move |error| Rejection {
                problem,
                field,
                error,
            }
        };
        let mut draft = self.original.clone();
        if self.fields[0].trim().is_empty() {
            let title = reject(EditorProblem::TitleRequired, Some(0));
            return Err(title(Error::InvalidText));
        }
        draft.title.clone_from(&self.fields[0]);
        if self.editable_times {
            let Schedule::Zoned { start, end, .. } = &mut draft.schedule else {
                unreachable!("editable times require a Zoned schedule");
            };
            for (time, field) in [(&mut *start, 1), (&mut *end, 3)] {
                let invalid = |field| reject(EditorProblem::InvalidDateTime, Some(field));
                let date = parse_date(&self.fields[field]).map_err(invalid(field))?;
                *time = parse_time(date, &self.fields[field + 1]).map_err(invalid(field + 1))?;
            }
            if *end <= *start {
                let field = if end.date() < start.date() { 3 } else { 4 };
                let range = reject(EditorProblem::EndNotAfterStart, Some(field));
                return Err(range(Error::InvalidRange));
            }
        }
        draft
            .validate()
            .map_err(reject(EditorProblem::Other, None))?;
        Ok(draft)
    }
}

fn date_digits(date: Date) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

fn time_digits(local: LocalDateTime) -> String {
    let minutes = local.naive_micros().rem_euclid(DAY) / (60 * SECOND);
    format!("{:02}{:02}", minutes / 60, minutes % 60)
}

fn parse_date(date: &str) -> Result<Date> {
    require_digits(date, 8)?;
    Date::new(
        number(&date[..4])?,
        number(&date[4..6])?,
        number(&date[6..])?,
    )
}

fn parse_time(date: Date, time: &str) -> Result<LocalDateTime> {
    require_digits(time, 4)?;
    LocalDateTime::new(date, number(&time[..2])?, number(&time[2..])?, 0, 0)
}

fn require_digits(input: &str, length: usize) -> Result<()> {
    if input.len() == length && input.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err(Error::InvalidDate)
    }
}

fn number<T: std::str::FromStr>(input: &str) -> Result<T> {
    input.parse().map_err(|_| Error::InvalidDate)
}

#[cfg(test)]
mod tests {
    use super::{CalendarEditor, CalendarKey, EditorAction};
    use nagi_calendar_core::model::CalendarId;
    use nagi_calendar_core::time::Date;

    #[test]
    fn create_editor_accepts_ascii_alphanumerics_only() {
        let calendar = CalendarId::new("cal_editor_test".to_owned()).unwrap();
        let date = Date::new(2026, 12, 8).unwrap();
        let mut editor = CalendarEditor::new(calendar, date).unwrap();
        for character in ['C', 'a', 'l', '2', '0', '2', '6', ' ', '-', '日'] {
            assert_eq!(
                editor.handle(CalendarKey::Text(character)),
                EditorAction::Continue
            );
        }
        assert_eq!(editor.fields()[0], "Cal2026");
        assert_eq!(
            editor.fields()[1..],
            ["20261208", "0900", "20261208", "1000"]
        );
        let draft = editor.draft().unwrap();
        assert_eq!(draft.title, "Cal2026");
        assert_eq!(editor.field_count(), 5);
    }

    #[test]
    fn editor_preserves_non_tokyo_schedules_as_title_only_edits() {
        use nagi_calendar_core::model::{EventDraft, Interval, Schedule};
        use nagi_calendar_core::time::Instant;

        let calendar = CalendarId::new("cal_editor_test".to_owned()).unwrap();
        let schedule = Schedule::Instant(Interval::new(Instant(10), Instant(20)).unwrap());
        let draft = EventDraft::new(calendar, "Existing", schedule.clone());
        let mut editor = CalendarEditor::edit(draft);
        assert_eq!(editor.field_count(), 1);
        assert_eq!(
            editor.handle(CalendarKey::Text('N')),
            EditorAction::Continue
        );
        let updated = editor.draft().unwrap();
        assert_eq!(updated.title, "ExistingN");
        assert_eq!(updated.schedule, schedule);
    }
}
