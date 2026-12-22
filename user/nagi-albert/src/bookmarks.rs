//! Browser bookmarks with stable identities and duplicate URL updates.

use crate::address_bar::{normalize_address, AddressError};

pub const MAX_BOOKMARKS: usize = 500;
pub const MAX_BOOKMARK_TITLE_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BookmarkId(pub u64);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bookmark {
    pub id: BookmarkId,
    pub url: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BookmarkError {
    InvalidAddress(AddressError),
    NotFound,
    CapacityReached,
    IdsExhausted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BookmarkStore {
    entries: Vec<Bookmark>,
    next_id: u64,
}

impl BookmarkStore {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
        }
    }

    pub fn entries(&self) -> &[Bookmark] {
        &self.entries
    }

    pub fn add_or_update(
        &mut self,
        input_url: &str,
        title: &str,
        now: u64,
    ) -> Result<BookmarkId, BookmarkError> {
        let url = normalize_address(input_url).map_err(BookmarkError::InvalidAddress)?;
        if let Some(existing) = self.entries.iter_mut().find(|item| item.url == url) {
            existing.title = super::history::bounded_text(title, MAX_BOOKMARK_TITLE_BYTES);
            // Ticks start over with each boot; the time never moves back.
            existing.updated_at = existing.updated_at.max(now);
            return Ok(existing.id);
        }
        if self.is_full() {
            return Err(BookmarkError::CapacityReached);
        }
        let id = BookmarkId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(BookmarkError::IdsExhausted)?;
        self.entries.push(Bookmark {
            id,
            url,
            title: super::history::bounded_text(title, MAX_BOOKMARK_TITLE_BYTES),
            created_at: now,
            updated_at: now,
        });
        Ok(id)
    }

    pub fn remove(&mut self, id: BookmarkId) -> Result<Bookmark, BookmarkError> {
        let index = self
            .entries
            .iter()
            .position(|item| item.id == id)
            .ok_or(BookmarkError::NotFound)?;
        Ok(self.entries.remove(index))
    }

    pub fn get(&self, id: BookmarkId) -> Option<&Bookmark> {
        self.entries.iter().find(|item| item.id == id)
    }

    /// The bookmark of a page, whichever way its address is written.
    pub fn find(&self, input_url: &str) -> Result<Option<BookmarkId>, BookmarkError> {
        let url = normalize_address(input_url).map_err(BookmarkError::InvalidAddress)?;
        let saved = self.entries.iter().find(|item| item.url == url);
        Ok(saved.map(|bookmark| bookmark.id))
    }

    pub fn is_full(&self) -> bool {
        self.entries.len() >= MAX_BOOKMARKS
    }

    pub fn open_url(&self, id: BookmarkId) -> Result<&str, BookmarkError> {
        self.get(id)
            .map(|bookmark| bookmark.url.as_str())
            .ok_or(BookmarkError::NotFound)
    }

    pub(crate) fn from_entries(entries: Vec<Bookmark>) -> Result<Self, BookmarkError> {
        if entries.len() > MAX_BOOKMARKS {
            return Err(BookmarkError::CapacityReached);
        }
        let mut next_id = 1;
        for bookmark in &entries {
            next_id = next_id.max(bookmark.id.0.saturating_add(1));
        }
        Ok(Self { entries, next_id })
    }
}

impl Default for BookmarkStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_add_updates_metadata_without_creating_an_entry() {
        let mut bookmarks = BookmarkStore::new();
        let id = bookmarks.add_or_update("EXAMPLE.COM", "First", 10).unwrap();
        let duplicate = bookmarks
            .add_or_update("https://example.com/", "Updated", 20)
            .unwrap();
        assert_eq!(id, duplicate);
        assert_eq!(bookmarks.entries().len(), 1);
        assert_eq!(bookmarks.get(id).unwrap().title, "Updated");
        assert_eq!(bookmarks.get(id).unwrap().created_at, 10);
        assert_eq!(bookmarks.get(id).unwrap().updated_at, 20);
    }

    #[test]
    fn remove_and_open_use_stable_bookmark_identity() {
        let mut bookmarks = BookmarkStore::new();
        let id = bookmarks
            .add_or_update("example.net", "Example", 1)
            .unwrap();
        assert_eq!(bookmarks.open_url(id), Ok("https://example.net/"));
        assert_eq!(bookmarks.remove(id).unwrap().id, id);
        assert_eq!(bookmarks.open_url(id), Err(BookmarkError::NotFound));
    }

    #[test]
    fn readding_a_removed_url_uses_a_fresh_id_without_reusing_the_old_one() {
        let mut bookmarks = BookmarkStore::new();
        let first = bookmarks
            .add_or_update("first.example", "First", 1)
            .unwrap();
        let second = bookmarks
            .add_or_update("second.example", "Second", 2)
            .unwrap();
        assert_ne!(first, second);

        assert_eq!(bookmarks.remove(first).unwrap().id, first);
        assert_eq!(bookmarks.open_url(first), Err(BookmarkError::NotFound));

        let readded = bookmarks
            .add_or_update("first.example", "First again", 3)
            .unwrap();
        assert_ne!(readded, first);
        assert_eq!(bookmarks.open_url(first), Err(BookmarkError::NotFound));
        assert_eq!(bookmarks.open_url(readded), Ok("https://first.example/"));

        assert_eq!(bookmarks.get(second).unwrap().id, second);
        assert_eq!(bookmarks.open_url(second), Ok("https://second.example/"));
        assert_eq!(bookmarks.entries().len(), 2);
    }

    #[test]
    fn full_store_updates_existing_url_but_rejects_a_new_one() {
        let mut bookmarks = BookmarkStore::new();
        for index in 0..MAX_BOOKMARKS {
            bookmarks
                .add_or_update(
                    &format!("https://{index}.example/"),
                    "Original",
                    (index + 1) as u64,
                )
                .unwrap();
        }
        let first_id = bookmarks.entries()[0].id;
        let first_created_at = bookmarks.entries()[0].created_at;

        let updated = bookmarks
            .add_or_update("https://0.example/", "Renamed", 1000)
            .unwrap();
        assert_eq!(updated, first_id);
        assert_eq!(bookmarks.entries().len(), MAX_BOOKMARKS);
        let entry = bookmarks.get(first_id).unwrap();
        assert_eq!(entry.created_at, first_created_at);
        assert_eq!(entry.title, "Renamed");
        assert_eq!(entry.updated_at, 1000);

        let entries_before = bookmarks.entries().to_vec();
        assert_eq!(
            bookmarks.add_or_update("https://overflow.example/", "Overflow", 1001),
            Err(BookmarkError::CapacityReached)
        );
        assert_eq!(bookmarks.entries(), entries_before.as_slice());
    }

    #[test]
    fn title_limit_keeps_utf8_prefix_and_stable_id_on_add_and_update() {
        let mut bookmarks = BookmarkStore::new();

        // 511 ASCII bytes plus a 3-byte Japanese character puts the byte
        // limit inside the character, so the split character must be dropped
        // rather than producing invalid UTF-8.
        let add_title = format!("{}あ", "x".repeat(MAX_BOOKMARK_TITLE_BYTES - 1));
        let id = bookmarks
            .add_or_update("example.jp", &add_title, 10)
            .unwrap();

        let entry = bookmarks.get(id).unwrap();
        assert_eq!(
            entry.title,
            "x".repeat(MAX_BOOKMARK_TITLE_BYTES - 1).as_str()
        );
        assert!(entry.title.len() <= MAX_BOOKMARK_TITLE_BYTES);
        assert_eq!(entry.created_at, 10);
        assert_eq!(entry.updated_at, 10);

        let update_title = format!("{}日", "y".repeat(MAX_BOOKMARK_TITLE_BYTES - 1));
        let updated = bookmarks
            .add_or_update("https://example.jp/", &update_title, 20)
            .unwrap();
        assert_eq!(updated, id);

        let entry = bookmarks.get(id).unwrap();
        assert_eq!(
            entry.title,
            "y".repeat(MAX_BOOKMARK_TITLE_BYTES - 1).as_str()
        );
        assert!(entry.title.len() <= MAX_BOOKMARK_TITLE_BYTES);
        assert_eq!(entry.created_at, 10);
        assert_eq!(entry.updated_at, 20);
        assert_eq!(bookmarks.entries().len(), 1);
    }

    #[test]
    fn updating_middle_url_preserves_order_ids_and_neighbors() {
        let mut bookmarks = BookmarkStore::new();
        let first = bookmarks
            .add_or_update("first.example", "First", 1)
            .unwrap();
        let middle = bookmarks
            .add_or_update("second.example", "Second", 2)
            .unwrap();
        let last = bookmarks
            .add_or_update("third.example", "Third", 3)
            .unwrap();

        let before = bookmarks.entries().to_vec();

        let updated = bookmarks
            .add_or_update("https://second.example/", "Renamed", 40)
            .unwrap();
        assert_eq!(updated, middle);

        let entries = bookmarks.entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].id, first);
        assert_eq!(entries[1].id, middle);
        assert_eq!(entries[2].id, last);

        assert_eq!(entries[0], before[0]);
        assert_eq!(entries[2], before[2]);

        let middle_entry = &entries[1];
        assert_eq!(middle_entry.id, before[1].id);
        assert_eq!(middle_entry.url, before[1].url);
        assert_eq!(middle_entry.created_at, before[1].created_at);
        assert_eq!(middle_entry.title, "Renamed");
        assert_eq!(middle_entry.updated_at, 40);
    }
}
