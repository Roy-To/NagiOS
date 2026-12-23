//! The input line and the in-memory command history. History is never saved:
//! nothing here can be serialized or written out (design D-4).

use std::collections::VecDeque;

use crate::parse::MAX_INPUT_BYTES;

pub const MAX_HISTORY: usize = 100;

#[derive(Debug, Default)]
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

    /// Inserts a printable ASCII character. Other text, including Japanese,
    /// waits for the shared input method path (design D-6).
    pub fn insert(&mut self, ch: char) -> bool {
        if !(ch.is_ascii_graphic() || ch == ' ')
            || self.text.len() + ch.len_utf8() > MAX_INPUT_BYTES
        {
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

    /// Replaces the line, keeping at most [`MAX_INPUT_BYTES`].
    pub fn set(&mut self, text: &str) {
        let mut end = text.len().min(MAX_INPUT_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text = text[..end].to_owned();
        self.cursor = self.text.len();
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }
}

#[derive(Debug, Default)]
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

    /// Records a submitted line, skipping empty lines and a repeat of the last.
    pub fn record(&mut self, line: &str) {
        self.position = None;
        if line.trim().is_empty() || self.entries.back().is_some_and(|last| last == line) {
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

    /// Moves to an older entry. `current` is kept as the draft on first use.
    pub fn older(&mut self, current: &str) -> Option<String> {
        let next = match self.position {
            None if self.entries.is_empty() => return None,
            None => {
                self.draft = current.to_owned();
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
