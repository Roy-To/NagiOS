//! Composition-aware text editing boundary for browser chrome.

use core::ops::Range;
use std::borrow::Cow;

pub const MAX_TEXT_BYTES: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextEditError {
    TooLong,
    InvalidSelection,
    CompositionActive,
    NoComposition,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Composition {
    pub text: String,
    pub selection: Range<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaretMove {
    Left,
    Right,
    Start,
    End,
}

/// UTF-8 text input state that keeps IME preedit separate from committed text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEntry {
    text: String,
    selection: Range<usize>,
    /// Whether the caret is the start of a non-empty selection.
    caret_at_start: bool,
    composition: Option<Composition>,
}

impl TextEntry {
    pub fn new<'a>(text: impl Into<Cow<'a, str>>) -> Result<Self, TextEditError> {
        let text = text.into();
        if text.len() > MAX_TEXT_BYTES {
            return Err(TextEditError::TooLong);
        }
        let text = text.into_owned();
        let end = text.len();
        Ok(Self {
            text,
            selection: end..end,
            caret_at_start: false,
            composition: None,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn composition(&self) -> Option<&Composition> {
        self.composition.as_ref()
    }

    pub fn is_composing(&self) -> bool {
        self.composition.is_some()
    }

    pub fn visible_text(&self) -> String {
        let Some(composition) = &self.composition else {
            return self.text.clone();
        };
        let mut visible = String::with_capacity(self.text.len() + composition.text.len());
        visible.push_str(&self.text[..self.selection.start]);
        visible.push_str(&composition.text);
        visible.push_str(&self.text[self.selection.end..]);
        visible
    }

    pub fn set_text<'a>(&mut self, text: impl Into<Cow<'a, str>>) -> Result<(), TextEditError> {
        let text = text.into();
        if text.len() > MAX_TEXT_BYTES {
            return Err(TextEditError::TooLong);
        }
        let text = text.into_owned();
        let end = text.len();
        self.text = text;
        self.selection = end..end;
        self.composition = None;
        Ok(())
    }

    pub fn select(&mut self, range: Range<usize>) -> Result<(), TextEditError> {
        if range.start > range.end
            || range.end > self.text.len()
            || !self.text.is_char_boundary(range.start)
            || !self.text.is_char_boundary(range.end)
        {
            return Err(TextEditError::InvalidSelection);
        }
        self.selection = range;
        self.caret_at_start = false;
        self.composition = None;
        Ok(())
    }

    pub fn select_all(&mut self) {
        self.selection = 0..self.text.len();
        self.caret_at_start = false;
        self.composition = None;
    }

    /// Move the caret by whole characters. `extend` keeps the other end of
    /// the selection; otherwise Left and Right first collapse a selection to
    /// that side.
    pub fn move_caret(&mut self, movement: CaretMove, extend: bool) -> Result<(), TextEditError> {
        if self.is_composing() {
            return Err(TextEditError::CompositionActive);
        }
        let Range { start, end } = self.selection;
        let (caret, anchor) = if self.caret_at_start {
            (start, end)
        } else {
            (end, start)
        };
        let collapse = !extend && start < end;
        let target = match movement {
            CaretMove::Left if collapse => start,
            CaretMove::Right if collapse => end,
            CaretMove::Left => self.text[..caret]
                .char_indices()
                .next_back()
                .map_or(0, |(index, _)| index),
            CaretMove::Right => self.next_boundary(caret),
            CaretMove::Start => 0,
            CaretMove::End => self.text.len(),
        };
        let anchor = if extend { anchor } else { target };
        self.selection = target.min(anchor)..target.max(anchor);
        self.caret_at_start = target < anchor;
        Ok(())
    }

    /// End of the character that starts at `index`.
    fn next_boundary(&self, index: usize) -> usize {
        index + self.text[index..].chars().next().map_or(0, char::len_utf8)
    }

    pub fn insert(&mut self, inserted: &str) -> Result<(), TextEditError> {
        if self.is_composing() {
            return Err(TextEditError::CompositionActive);
        }
        let new_len = self
            .text
            .len()
            .saturating_sub(self.selection.end - self.selection.start)
            .saturating_add(inserted.len());
        if new_len > MAX_TEXT_BYTES {
            return Err(TextEditError::TooLong);
        }
        self.text.replace_range(self.selection.clone(), inserted);
        let cursor = self.selection.start + inserted.len();
        self.selection = cursor..cursor;
        Ok(())
    }

    pub fn delete_backward(&mut self) -> Result<bool, TextEditError> {
        if self.is_composing() {
            return Err(TextEditError::CompositionActive);
        }
        if !self.selection.is_empty() {
            self.text.replace_range(self.selection.clone(), "");
            self.selection.end = self.selection.start;
            return Ok(true);
        }
        if self.selection.start == 0 {
            return Ok(false);
        }
        let previous = self.text[..self.selection.start]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
        self.text.replace_range(previous..self.selection.start, "");
        self.selection = previous..previous;
        Ok(true)
    }

    pub fn delete_forward(&mut self) -> Result<bool, TextEditError> {
        if self.is_composing() {
            return Err(TextEditError::CompositionActive);
        }
        let mut removed = self.selection.clone();
        if removed.is_empty() {
            removed.end = self.next_boundary(removed.end);
        }
        self.text.replace_range(removed.clone(), "");
        self.selection = removed.start..removed.start;
        Ok(!removed.is_empty())
    }

    pub fn update_composition(
        &mut self,
        preedit: &str,
        selection: Range<usize>,
    ) -> Result<(), TextEditError> {
        if preedit.len() > MAX_TEXT_BYTES
            || selection.start > selection.end
            || selection.end > preedit.len()
            || !preedit.is_char_boundary(selection.start)
            || !preedit.is_char_boundary(selection.end)
        {
            return Err(if preedit.len() > MAX_TEXT_BYTES {
                TextEditError::TooLong
            } else {
                TextEditError::InvalidSelection
            });
        }
        self.composition = Some(Composition {
            text: preedit.to_owned(),
            selection,
        });
        Ok(())
    }

    pub fn commit_composition(&mut self, committed: &str) -> Result<(), TextEditError> {
        if self.composition.is_none() {
            return Err(TextEditError::NoComposition);
        }
        let new_len = self
            .text
            .len()
            .saturating_sub(self.selection.end - self.selection.start)
            .saturating_add(committed.len());
        if new_len > MAX_TEXT_BYTES {
            return Err(TextEditError::TooLong);
        }
        self.text.replace_range(self.selection.clone(), committed);
        let cursor = self.selection.start + committed.len();
        self.selection = cursor..cursor;
        self.composition = None;
        Ok(())
    }

    pub fn cancel_composition(&mut self) -> Result<(), TextEditError> {
        if self.composition.take().is_some() {
            Ok(())
        } else {
            Err(TextEditError::NoComposition)
        }
    }
}

impl Default for TextEntry {
    fn default() -> Self {
        Self::new("").expect("empty text is within the text limit")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct BorrowedText<'a> {
        text: &'a str,
        owned_conversions: &'a Cell<usize>,
    }

    impl AsRef<str> for BorrowedText<'_> {
        fn as_ref(&self) -> &str {
            self.text
        }
    }

    impl From<BorrowedText<'_>> for String {
        fn from(value: BorrowedText<'_>) -> Self {
            value
                .owned_conversions
                .set(value.owned_conversions.get() + 1);
            value.text.to_owned()
        }
    }

    impl<'a> From<BorrowedText<'a>> for std::borrow::Cow<'a, str> {
        fn from(value: BorrowedText<'a>) -> Self {
            Self::Borrowed(value.text)
        }
    }

    #[test]
    fn composition_is_visible_but_committed_only_after_commit() {
        let mut entry = TextEntry::new("https://").unwrap();
        entry.update_composition("に", 0..3).unwrap();
        assert_eq!(entry.text(), "https://");
        assert_eq!(entry.visible_text(), "https://に");
        entry.commit_composition("日本語").unwrap();
        assert_eq!(entry.text(), "https://日本語");
        assert!(!entry.is_composing());
    }

    #[test]
    fn cancel_discards_preedit_and_selection_editing_is_utf8_safe() {
        let mut entry = TextEntry::new("nagi日本語").unwrap();
        entry.select(4..13).unwrap();
        assert!(matches!(
            entry.select(5..6),
            Err(TextEditError::InvalidSelection)
        ));
        entry.update_composition("あ", 0..3).unwrap();
        entry.cancel_composition().unwrap();
        entry.insert("OS").unwrap();
        assert_eq!(entry.text(), "nagiOS");
    }

    #[test]
    fn editing_respects_the_bounded_text_capacity() {
        let mut entry = TextEntry::new("x".repeat(MAX_TEXT_BYTES)).unwrap();
        assert_eq!(entry.insert("y"), Err(TextEditError::TooLong));
        assert_eq!(entry.text().len(), MAX_TEXT_BYTES);
    }

    #[test]
    fn constructor_rejects_text_over_the_bound() {
        assert!(matches!(
            TextEntry::new("x".repeat(MAX_TEXT_BYTES + 1)),
            Err(TextEditError::TooLong)
        ));
    }

    #[test]
    fn oversized_borrowed_text_is_rejected_before_owned_conversion() {
        let text = "x".repeat(MAX_TEXT_BYTES + 1);
        let owned_conversions = Cell::new(0);
        assert!(matches!(
            TextEntry::new(BorrowedText {
                text: &text,
                owned_conversions: &owned_conversions,
            }),
            Err(TextEditError::TooLong)
        ));
        assert_eq!(owned_conversions.get(), 0);

        let mut entry = TextEntry::new("existing").unwrap();
        assert_eq!(
            entry.set_text(BorrowedText {
                text: &text,
                owned_conversions: &owned_conversions,
            }),
            Err(TextEditError::TooLong)
        );
        assert_eq!(owned_conversions.get(), 0);
        assert_eq!(entry.text(), "existing");
    }

    #[test]
    fn rejected_ime_commit_preserves_the_preedit_for_recovery() {
        let mut entry = TextEntry::new("x".repeat(MAX_TEXT_BYTES)).unwrap();
        entry.select_all();
        entry.update_composition("日本語", 0..9).unwrap();
        assert_eq!(
            entry.commit_composition(&"y".repeat(MAX_TEXT_BYTES + 1)),
            Err(TextEditError::TooLong)
        );
        assert!(entry.is_composing());
        assert_eq!(entry.text().len(), MAX_TEXT_BYTES);
        entry.commit_composition("日本語").unwrap();
        assert_eq!(entry.text(), "日本語");
        assert!(!entry.is_composing());
    }

    #[test]
    fn rejected_preedit_update_preserves_state_and_accepts_a_valid_followup() {
        let mut entry = TextEntry::new("https://").unwrap();
        entry.select(0..8).unwrap();
        entry.update_composition("に", 0..3).unwrap();

        let error = entry.update_composition("日本語", 1..2).unwrap_err();
        assert_eq!(error, TextEditError::InvalidSelection);

        assert_eq!(entry.text(), "https://");
        assert_eq!(entry.selection(), 0..8);
        assert_eq!(
            entry.composition(),
            Some(&Composition {
                text: "に".to_owned(),
                selection: 0..3,
            })
        );

        entry.update_composition("日本語", 0..9).unwrap();
        assert_eq!(
            entry.composition(),
            Some(&Composition {
                text: "日本語".to_owned(),
                selection: 0..9,
            })
        );
        assert!(entry.is_composing());
    }

    #[test]
    fn normal_edits_are_rejected_during_composition_and_recover_after_cancel() {
        let mut entry = TextEntry::new("nagi").unwrap();
        entry.select(1..3).unwrap();
        entry.update_composition("日本語", 0..9).unwrap();

        assert_eq!(entry.insert("X"), Err(TextEditError::CompositionActive));
        assert_eq!(
            entry.delete_backward(),
            Err(TextEditError::CompositionActive)
        );
        assert_eq!(entry.text(), "nagi");
        assert_eq!(entry.selection(), 1..3);
        assert_eq!(
            entry.composition(),
            Some(&Composition {
                text: "日本語".to_owned(),
                selection: 0..9,
            })
        );

        entry.cancel_composition().unwrap();
        entry.insert("OS").unwrap();
        assert_eq!(entry.text(), "nOSi");
        assert!(!entry.is_composing());
    }

    #[test]
    fn utf8_ime_commit_at_capacity_preserves_surrounding_text_and_cursor() {
        let prefix = "a".repeat(2000);
        let suffix = "b".repeat(2093);
        let mut entry = TextEntry::new(format!("{prefix}あ{suffix}")).unwrap();
        assert_eq!(entry.text().len(), MAX_TEXT_BYTES);

        entry.select(2000..2003).unwrap();
        entry.update_composition("か", 0..3).unwrap();
        assert!(entry.is_composing());

        entry.commit_composition("か").unwrap();

        let expected = format!("{prefix}か{suffix}");
        assert_eq!(entry.text().len(), MAX_TEXT_BYTES);
        assert_eq!(entry.text(), expected.as_str());
        assert_eq!(entry.selection(), 2003..2003);
        assert!(entry.text().is_char_boundary(entry.selection().start));
        assert!(!entry.is_composing());
    }

    #[test]
    fn split_byte_selection_is_rejected_during_composition_then_clears_preedit() {
        let mut entry = TextEntry::new("nagi日本語").unwrap();
        entry.select(0..13).unwrap();
        entry.update_composition("か", 0..3).unwrap();
        assert!(entry.is_composing());

        let visible_before = entry.visible_text();
        let text_before = entry.text().to_owned();
        let selection_before = entry.selection();
        let composition_before = entry.composition().cloned().unwrap();

        // Byte 5 sits inside 日 (bytes 4..7), so this outer selection is not
        // on a UTF-8 character boundary.
        assert_eq!(entry.select(5..6), Err(TextEditError::InvalidSelection));

        assert_eq!(entry.visible_text(), visible_before);
        assert_eq!(entry.text(), text_before);
        assert_eq!(entry.selection(), selection_before);
        assert_eq!(entry.composition(), Some(&composition_before));

        entry.select(0..4).unwrap();
        assert_eq!(entry.text(), "nagi日本語");
        assert_eq!(entry.selection(), 0..4);
        assert!(!entry.is_composing());
    }
}
