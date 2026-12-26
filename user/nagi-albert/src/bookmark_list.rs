//! The list of saved pages: selection, keys and geometry. A host draws it with
//! [`render_bookmark_list`](crate::chrome_surface::render_bookmark_list), gives
//! it all input while it is open, and passes the outcomes to
//! [`ui::dispatch`](crate::ui::dispatch).

use crate::bookmarks::{Bookmark, BookmarkId, BookmarkStore};
use crate::file_picker::{PickerLayout, PICKER_ROW_HEIGHT};

/// Rows below the list: the address of the selected page, and the keys.
const FOOTER_HEIGHT: u32 = 25;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookmarkListKey {
    Up,
    Down,
    Home,
    End,
    Enter,
    Delete,
    Escape,
}

/// Translate an evdev key press while the list is open.
pub const fn bookmark_list_key(code: u16) -> Option<BookmarkListKey> {
    Some(match code {
        1 => BookmarkListKey::Escape,
        // The keypad has its own Enter key.
        28 | 96 => BookmarkListKey::Enter,
        102 => BookmarkListKey::Home,
        103 => BookmarkListKey::Up,
        107 => BookmarkListKey::End,
        108 => BookmarkListKey::Down,
        111 => BookmarkListKey::Delete,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookmarkListOutcome {
    Ignored,
    Redraw,
    /// Dispatch `OpenBookmark` and close the list.
    Open(BookmarkId),
    /// Dispatch `RemoveBookmark` and draw the list again.
    Remove(BookmarkId),
    Close,
}

/// An open list. The newest bookmark is first and selected.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BookmarkList {
    selected: Option<BookmarkId>,
    /// Delete was pressed once for the selected bookmark.
    confirming: bool,
}

impl BookmarkList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_confirming(&self) -> bool {
        self.confirming
    }

    /// Bookmarks in the order they are listed.
    pub(crate) fn listed(store: &BookmarkStore) -> impl Iterator<Item = &Bookmark> {
        store.entries().iter().rev()
    }

    /// Position of the selected bookmark, or `None` in an empty list. A
    /// bookmark that is gone leaves the first one selected.
    pub fn selected_index(&self, store: &BookmarkStore) -> Option<usize> {
        let index = Self::listed(store).position(|bookmark| Some(bookmark.id) == self.selected);
        index.or((!store.entries().is_empty()).then_some(0))
    }

    pub fn selected<'a>(&self, store: &'a BookmarkStore) -> Option<&'a Bookmark> {
        Self::listed(store).nth(self.selected_index(store)?)
    }

    pub fn handle_key(
        &mut self,
        store: &BookmarkStore,
        key: BookmarkListKey,
    ) -> BookmarkListOutcome {
        if self.confirming && key != BookmarkListKey::Delete {
            // Only a second Delete removes; every other key keeps the page.
            self.confirming = false;
            return BookmarkListOutcome::Redraw;
        }
        if key == BookmarkListKey::Escape {
            return BookmarkListOutcome::Close;
        }
        let Some(index) = self.selected_index(store) else {
            return BookmarkListOutcome::Ignored;
        };
        let last = store.entries().len() - 1;
        let id_at = |index: usize| Self::listed(store).nth(index).map(|bookmark| bookmark.id);
        let target = match key {
            BookmarkListKey::Up => index.saturating_sub(1),
            BookmarkListKey::Down => last.min(index + 1),
            BookmarkListKey::Home => 0,
            BookmarkListKey::End => last,
            BookmarkListKey::Enter => {
                return id_at(index).map_or(BookmarkListOutcome::Ignored, BookmarkListOutcome::Open)
            }
            BookmarkListKey::Delete | BookmarkListKey::Escape => {
                let selected = id_at(index);
                if !self.confirming || selected != self.selected {
                    self.selected = selected;
                    self.confirming = true;
                    return BookmarkListOutcome::Redraw;
                }
                self.confirming = false;
                // Keep the place in the list: the next page, or the last one.
                self.selected = if index < last {
                    id_at(index + 1)
                } else {
                    index.checked_sub(1).and_then(id_at)
                };
                return selected.map_or(BookmarkListOutcome::Ignored, BookmarkListOutcome::Remove);
            }
        };
        self.selected = id_at(target);
        if target == index {
            BookmarkListOutcome::Ignored
        } else {
            BookmarkListOutcome::Redraw
        }
    }

    /// A press at a surface point: a row opens its page, a point outside the
    /// card closes the list.
    pub fn press(
        &mut self,
        store: &BookmarkStore,
        layout: &BookmarkListLayout,
        x: u32,
        y: u32,
    ) -> BookmarkListOutcome {
        if self.confirming {
            self.confirming = false;
            return BookmarkListOutcome::Redraw;
        }
        if !layout.card_contains(x, y) {
            return BookmarkListOutcome::Close;
        }
        layout
            .row_at(y)
            .map(|row| layout.first_row(self.selected_index(store)) + row)
            .and_then(|index| Self::listed(store).nth(index))
            .map_or(BookmarkListOutcome::Ignored, |bookmark| {
                BookmarkListOutcome::Open(bookmark.id)
            })
    }
}

/// Geometry of the list, shared by drawing and hit testing. The card is the
/// one of the file picker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BookmarkListLayout {
    pub(crate) card: PickerLayout,
    pub(crate) footer_y: u32,
}

impl BookmarkListLayout {
    /// `None` on a surface too small for one row and the footer.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let card = PickerLayout::new(width, height)?;
        let footer_y = card.card_y + card.card_height - FOOTER_HEIGHT;
        Some(Self { card, footer_y })
    }

    pub(crate) fn visible_rows(&self) -> usize {
        ((self.footer_y - self.card.rows_y) / PICKER_ROW_HEIGHT) as usize
    }

    /// The list scrolls just far enough to show the selected row.
    pub(crate) fn first_row(&self, selected: Option<usize>) -> usize {
        selected.map_or(0, |index| (index + 1).saturating_sub(self.visible_rows()))
    }

    fn card_contains(&self, x: u32, y: u32) -> bool {
        let card = &self.card;
        (card.card_x..card.card_x + card.card_width).contains(&x)
            && (card.card_y..card.card_y + card.card_height).contains(&y)
    }

    fn row_at(&self, y: u32) -> Option<usize> {
        let row = (y.checked_sub(self.card.rows_y)? / PICKER_ROW_HEIGHT) as usize;
        (row < self.visible_rows()).then_some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::BookmarkListKey::{Delete, Down, End, Enter, Escape, Home, Up};
    use super::BookmarkListOutcome::{Close, Ignored, Open, Redraw, Remove};
    use super::*;

    fn store(count: u64) -> BookmarkStore {
        let mut store = BookmarkStore::new();
        for index in 1..=count {
            store
                .add_or_update(&format!("https://{index}.example/"), "", index)
                .unwrap();
        }
        store
    }

    #[test]
    fn keys_select_and_open_from_the_newest_page() {
        let store = store(3);
        let mut list = BookmarkList::new();
        assert_eq!(list.handle_key(&store, Up), Ignored);
        assert_eq!(list.handle_key(&store, Enter), Open(BookmarkId(3)));
        assert_eq!(list.handle_key(&store, Down), Redraw);
        assert_eq!(list.handle_key(&store, Enter), Open(BookmarkId(2)));
        assert_eq!(list.handle_key(&store, End), Redraw);
        assert_eq!(list.handle_key(&store, Down), Ignored);
        assert_eq!(list.handle_key(&store, Enter), Open(BookmarkId(1)));
        assert_eq!(list.handle_key(&store, Home), Redraw);
        assert_eq!(list.selected(&store).unwrap().id, BookmarkId(3));
        assert_eq!(list.handle_key(&store, Escape), Close);
    }

    #[test]
    fn only_a_second_delete_removes_a_page() {
        let mut store = store(3);
        let mut list = BookmarkList::new();
        list.handle_key(&store, Down);
        for key in [Up, Down, Home, End, Enter, Escape] {
            assert_eq!(list.handle_key(&store, Delete), Redraw);
            assert!(list.is_confirming());
            assert_eq!(list.handle_key(&store, key), Redraw, "{key:?}");
            assert!(!list.is_confirming());
            assert_eq!(list.selected(&store).unwrap().id, BookmarkId(2));
        }
        // The selection keeps its place, and moves up from the last row.
        for (removed, next) in [(2, Some(1)), (1, Some(3)), (3, None)] {
            assert_eq!(list.handle_key(&store, Delete), Redraw);
            let outcome = list.handle_key(&store, Delete);
            assert_eq!(outcome, Remove(BookmarkId(removed)));
            store.remove(BookmarkId(removed)).unwrap();
            let selected = list.selected(&store).map(|bookmark| bookmark.id.0);
            assert_eq!(selected, next);
        }
        for key in [Up, Down, Home, End, Enter, Delete] {
            assert_eq!(list.handle_key(&store, key), Ignored, "{key:?}");
        }
        assert_eq!(list.handle_key(&store, Escape), Close);
    }

    #[test]
    fn a_confirmation_does_not_pass_to_another_page() {
        let mut store = store(2);
        let mut list = BookmarkList::new();
        list.handle_key(&store, Delete);
        // The page goes away by other means before the second press.
        store.remove(BookmarkId(2)).unwrap();
        assert_eq!(list.handle_key(&store, Delete), Redraw);
        assert_eq!(list.handle_key(&store, Delete), Remove(BookmarkId(1)));
    }

    #[test]
    fn keys_come_from_the_evdev_codes_of_the_page_list() {
        let codes = [
            (1, Escape),
            (28, Enter),
            (96, Enter),
            (102, Home),
            (103, Up),
            (107, End),
            (108, Down),
            (111, Delete),
        ];
        for code in 0..=255 {
            let expected = codes.iter().find(|(value, _)| *value == code);
            assert_eq!(bookmark_list_key(code), expected.map(|(_, key)| *key));
        }
    }
}
