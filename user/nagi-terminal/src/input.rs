//! The input line and the in-memory command history. History is never saved:
//! nothing here can be serialized or written out (design D-4).

use std::collections::VecDeque;

use crate::parse::MAX_INPUT_BYTES;

pub const MAX_HISTORY: usize = 100;

/// Printable ASCII. Other text, including Japanese, waits for the shared input
/// method path (design D-6).
pub fn is_accepted(ch: char) -> bool {
    ch.is_ascii_graphic() || ch == ' '
}

/// A line that the keyboard path could have produced.
pub fn is_accepted_line(text: &str) -> bool {
    text.len() <= MAX_INPUT_BYTES && text.chars().all(is_accepted)
}

#[derive(Default)]
pub struct InputLine {
    text: String,
    /// Byte index, always on a character boundary.
    cursor: usize,
}

impl InputLine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Inserts a character if [`is_accepted`] and the line has room.
    pub fn insert(&mut self, ch: char) -> bool {
        if !is_accepted(ch) || self.text.len() + ch.len_utf8() > MAX_INPUT_BYTES {
            return false;
        }
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        true
    }

    /// Removes the character before the cursor.
    pub fn backspace(&mut self) {
        if let Some(ch) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= ch.len_utf8();
            self.text.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        if let Some(ch) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= ch.len_utf8();
        }
    }

    pub fn right(&mut self) {
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            self.cursor += ch.len_utf8();
        }
    }

    /// Replaces the line if [`is_accepted_line`]; otherwise leaves it unchanged.
    pub fn set(&mut self, text: &str) -> bool {
        if !is_accepted_line(text) {
            return false;
        }
        self.text = text.to_owned();
        self.cursor = self.text.len();
        true
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }
}

/// Shows only the length, so typed text never reaches a log (design §5.4).
impl std::fmt::Debug for InputLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputLine")
            .field("len", &self.text.len())
            .field("cursor", &self.cursor)
            .finish()
    }
}

#[derive(Default)]
pub struct History {
    entries: VecDeque<String>,
    /// Index into `entries` while browsing with Up/Down.
    position: Option<usize>,
    /// The unfinished line that was being typed before browsing started.
    draft: String,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a submitted line and drops any unsent draft. Empty lines, a
    /// repeat of the last line and lines the keyboard could not have produced
    /// are not kept.
    pub fn record(&mut self, line: &str) {
        self.stop_browsing();
        if line.trim().is_empty()
            || !is_accepted_line(line)
            || self.entries.back().is_some_and(|last| last == line)
        {
            return;
        }
        if self.entries.len() == MAX_HISTORY {
            self.entries.pop_front();
        }
        self.entries.push_back(line.to_owned());
    }

    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// Moves to an older entry. On first use, keeps a valid `current` as the draft.
    pub fn older(&mut self, current: &str) -> Option<String> {
        let next = match self.position {
            None if self.entries.is_empty() => return None,
            None => {
                self.draft.clear();
                if is_accepted_line(current) {
                    self.draft.push_str(current);
                }
                self.entries.len() - 1
            }
            Some(0) => return None,
            Some(n) => n - 1,
        };
        self.position = Some(next);
        Some(self.entries[next].clone())
    }

    /// Ends Up/Down browsing, dropping the saved draft.
    pub fn stop_browsing(&mut self) {
        self.position = None;
        self.draft.clear();
    }

    /// Moves to a newer entry, ending with the draft.
    pub fn newer(&mut self) -> Option<String> {
        let position = self.position?;
        if position + 1 < self.entries.len() {
            self.position = Some(position + 1);
            Some(self.entries[position + 1].clone())
        } else {
            self.position = None;
            Some(std::mem::take(&mut self.draft))
        }
    }
}

/// Shows only the number of entries, so typed text never reaches a log.
impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("entries", &self.entries.len())
            .finish()
    }
}
