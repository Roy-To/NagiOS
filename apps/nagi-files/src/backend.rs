use std::collections::BTreeMap;

use crate::{
    CancellationToken, DurableResourceId, EntryKind, FileEntry, FileName, FilesError, Location,
    ResourceId, TrashEntry,
};

pub const DIRECTORY_PAGE_SIZE: usize = 64;

/// Complete listings keep the provider's order for equal folded names.
pub(crate) fn sort_directory_entries(entries: &mut [FileEntry]) {
    entries.sort_by_cached_key(|entry| {
        (
            entry.kind != EntryKind::Folder,
            entry.name.as_str().to_lowercase(),
        )
    });
}

/// A handle-free position in the stable Files directory ordering.
///
/// This value only selects where a listing continues; it grants no access.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListingCursor {
    pub is_folder: bool,
    pub name: String,
}

impl ListingCursor {
    pub fn from_entry(entry: &FileEntry) -> Self {
        Self {
            is_folder: entry.kind == EntryKind::Folder,
            name: entry.name.as_str().to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListingDirection {
    First,
    After,
    Before,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListingPage {
    pub entries: Vec<FileEntry>,
    pub has_previous: bool,
    pub has_next: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ListingKey {
    kind_order: bool,
    folded_name: String,
    name: String,
}

impl ListingKey {
    fn for_entry(entry: &FileEntry) -> Self {
        Self::new(entry.kind == EntryKind::Folder, entry.name.as_str())
    }

    fn for_cursor(cursor: &ListingCursor) -> Self {
        Self::new(cursor.is_folder, &cursor.name)
    }

    fn new(is_folder: bool, name: &str) -> Self {
        Self {
            kind_order: !is_folder,
            folded_name: name.to_lowercase(),
            name: name.to_owned(),
        }
    }
}

/// Retains at most one requested page plus a sentinel while a provider streams
/// directory entries. Exact names break case-fold ties deterministically.
pub(crate) struct ListingPageBuilder {
    cursor: Option<ListingKey>,
    direction: ListingDirection,
    limit: usize,
    entries: BTreeMap<ListingKey, FileEntry>,
    has_opposite: bool,
}

impl ListingPageBuilder {
    pub(crate) fn new(
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        limit: usize,
    ) -> Self {
        Self {
            cursor: cursor.map(ListingKey::for_cursor),
            direction,
            limit: limit.clamp(1, DIRECTORY_PAGE_SIZE),
            entries: BTreeMap::new(),
            has_opposite: false,
        }
    }

    pub(crate) fn push(&mut self, entry: FileEntry) {
        let key = ListingKey::for_entry(&entry);
        let in_range = match (&self.cursor, self.direction) {
            (None, ListingDirection::First) => true,
            (Some(cursor), ListingDirection::After) => key > *cursor,
            (Some(cursor), ListingDirection::Before) => key < *cursor,
            _ => false,
        };
        if !in_range {
            self.has_opposite |= self.cursor.is_some();
            return;
        }

        self.entries.insert(key, entry);
        let capacity = self.limit.saturating_add(1);
        if self.entries.len() > capacity {
            match self.direction {
                ListingDirection::Before => {
                    self.entries.pop_first();
                }
                ListingDirection::First | ListingDirection::After => {
                    self.entries.pop_last();
                }
            }
        }
    }

    pub(crate) fn finish(mut self) -> ListingPage {
        let has_sentinel = self.entries.len() > self.limit;
        if has_sentinel {
            match self.direction {
                ListingDirection::Before => {
                    self.entries.pop_first();
                }
                ListingDirection::First | ListingDirection::After => {
                    self.entries.pop_last();
                }
            }
        }
        let has_entries = !self.entries.is_empty();
        let entries = self.entries.into_values().collect();
        match self.direction {
            ListingDirection::First => ListingPage {
                entries,
                has_previous: false,
                has_next: has_sentinel,
            },
            ListingDirection::After => ListingPage {
                entries,
                has_previous: has_entries && self.has_opposite,
                has_next: has_sentinel,
            },
            ListingDirection::Before => ListingPage {
                entries,
                has_previous: has_sentinel,
                has_next: has_entries && self.has_opposite,
            },
        }
    }
}

fn page_entries(
    entries: impl IntoIterator<Item = FileEntry>,
    cursor: Option<&ListingCursor>,
    direction: ListingDirection,
    limit: usize,
) -> ListingPage {
    let mut page = ListingPageBuilder::new(cursor, direction, limit);
    for entry in entries {
        page.push(entry);
    }
    page.finish()
}

/// Unforgeable marker proving that a service operation entered the provider
/// scope through `FilesService`. Scoped providers require it so callers cannot
/// open an owner callback directly and skip the Files authorizer.
#[doc(hidden)]
pub struct FilesOperationScopeToken {
    _private: (),
}

impl FilesOperationScopeToken {
    pub(crate) const fn new() -> Self {
        Self { _private: () }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderAvailability {
    Available,
    Unavailable(String),
}

/// Public adapter boundary for Nagi storage, a test backend, or a host preview.
/// Implementations must treat `Location` values as provider-relative names.
pub trait FilesystemProvider {
    /// Runs one complete service operation against a provider view.
    ///
    /// Ordinary preview providers can use the direct view. Providers backed
    /// by an owner-issued scope override this method so the callback encloses
    /// all authorization and provider primitives for the operation.
    fn with_operation_scope<R>(
        &mut self,
        _token: &FilesOperationScopeToken,
        operation: impl FnOnce(&mut dyn FilesystemProvider) -> Result<R, FilesError>,
    ) -> Result<R, FilesError>
    where
        Self: Sized,
    {
        operation(self)
    }

    fn availability(&self) -> ProviderAvailability;
    fn list(&self, location: &Location) -> Result<Vec<FileEntry>, FilesError>;
    /// Visits the authorized directory entries without retaining the whole
    /// listing when the provider supports streaming.
    fn visit_entries(
        &self,
        location: &Location,
        visit: &mut dyn FnMut(FileEntry) -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        self.list(location)?.into_iter().try_for_each(visit)
    }
    /// Returns one page in stable folder-first, case-insensitive name order.
    /// The default implementation supports preview providers; owner-backed
    /// providers should override it to stream entries with bounded memory.
    fn list_page(
        &self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        limit: usize,
    ) -> Result<ListingPage, FilesError> {
        Ok(page_entries(self.list(location)?, cursor, direction, limit))
    }
    /// A cooperative variant used by the owner channel. Providers that stream
    /// a directory should call `check_active` while visiting entries so an
    /// exited child can stop the scan before the whole directory is read.
    fn list_page_cancellable(
        &self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        limit: usize,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        check_active()?;
        let page = self.list_page(location, cursor, direction, limit)?;
        check_active()?;
        Ok(page)
    }
    /// Return a bounded page from the opened directory with this durable
    /// identity. Providers without durable identities fail closed.
    fn list_durable_directory_page(
        &self,
        location: &Location,
        _id: DurableResourceId,
        _cursor: Option<&ListingCursor>,
        _direction: ListingDirection,
        _check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }

    fn metadata(&self, location: &Location) -> Result<FileEntry, FilesError>;
    /// Observe current metadata and its durable identity in the same owner
    /// operation. Preview providers cannot substitute a transient identity.
    fn observe_durable_resource(
        &self,
        location: &Location,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }
    /// Observe a previously listed entry without assigning an identity to
    /// an unrelated replacement. Unsupported providers fail closed.
    fn observe_current_durable_resource(
        &self,
        location: &Location,
        _expected: ResourceId,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }

    /// Read an existing owner identity for the previously enumerated entry.
    /// Providers without such an identity cannot supply cross-app results.
    fn existing_current_durable_resource(
        &self,
        location: &Location,
        _expected: ResourceId,
    ) -> Result<Option<(FileEntry, DurableResourceId)>, FilesError> {
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }

    fn verify_durable_resource(
        &self,
        location: &Location,
        _id: DurableResourceId,
    ) -> Result<FileEntry, FilesError> {
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }
    fn verify_resource(
        &self,
        id: ResourceId,
        location: &Location,
    ) -> Result<FileEntry, FilesError> {
        let entry = self.metadata(location)?;
        if entry.id != id {
            return Err(FilesError::new(crate::FilesErrorKind::Conflict).at(location.clone()));
        }
        Ok(entry)
    }
    /// Read at most `max_bytes`; providers must detect one byte beyond the
    /// limit and return `FileTooLarge` without buffering the complete file.
    fn read_file(&self, location: &Location, max_bytes: usize) -> Result<Vec<u8>, FilesError>;
    /// Read bytes from the same opened file whose durable identity matched.
    fn read_file_for_durable_resource(
        &self,
        location: &Location,
        _id: DurableResourceId,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, FilesError> {
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }
    /// Read bytes for the specified resource. Concurrent filesystem providers
    /// bind the expected identity to the open file before reading its body.
    fn read_file_for_resource(
        &self,
        location: &Location,
        id: ResourceId,
        max_bytes: usize,
    ) -> Result<Vec<u8>, FilesError> {
        self.verify_resource(id, location)?;
        let contents = self.read_file(location, max_bytes)?;
        self.verify_resource(id, location)?;
        Ok(contents)
    }
    fn write_file(
        &mut self,
        location: &Location,
        contents: &[u8],
    ) -> Result<FileEntry, FilesError> {
        let _ = contents;
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }
    fn set_tags(&mut self, location: &Location, tags: &[String]) -> Result<FileEntry, FilesError> {
        let _ = tags;
        Err(FilesError::new(crate::FilesErrorKind::ProviderUnavailable).at(location.clone()))
    }
    fn create_folder(
        &mut self,
        parent: &Location,
        name: &FileName,
    ) -> Result<FileEntry, FilesError>;
    fn rename(&mut self, source: &Location, name: &FileName) -> Result<FileEntry, FilesError>;
    fn copy(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
    ) -> Result<FileEntry, FilesError>;
    /// Copies an entry while polling its owner for cancellation throughout
    /// the provider work. The default checks only before delegating; providers
    /// that can run long copies override this hook and remove a partial
    /// destination before returning after cancellation or activity failure.
    fn copy_cancellable(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<FileEntry, FilesError> {
        check_active()?;
        self.copy(source, destination, name, cancellation)
    }
    fn move_item(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
    ) -> Result<FileEntry, FilesError>;
    fn trash(&mut self, source: &Location) -> Result<TrashEntry, FilesError>;
    fn list_trash(&self) -> Result<Vec<TrashEntry>, FilesError>;
    fn restore(&mut self, id: ResourceId) -> Result<FileEntry, FilesError>;
    fn restore_destination(&self, item: &TrashEntry) -> Result<Location, FilesError> {
        Ok(item.original_location.clone())
    }

    fn restore_to(
        &mut self,
        id: ResourceId,
        destination: &Location,
    ) -> Result<FileEntry, FilesError> {
        let item = self
            .list_trash()?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| FilesError::new(crate::FilesErrorKind::NotFound))?;
        if &item.original_location != destination {
            return Err(
                FilesError::new(crate::FilesErrorKind::InvalidLocation).at(destination.clone())
            );
        }
        self.restore(id)
    }
    fn permanently_delete(&mut self, id: ResourceId) -> Result<(), FilesError>;

    /// Admit the one-use operation at the provider's deletion boundary.
    fn permanently_delete_with_admission(
        &mut self,
        id: ResourceId,
        admit: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        admit()?;
        self.permanently_delete(id)
    }
}

#[cfg(test)]
mod listing_page_tests {
    use super::*;
    use crate::{EntryAvailability, FileEntry};

    fn entry(id: u128, name: &str, kind: EntryKind) -> FileEntry {
        FileEntry {
            id: ResourceId(id),
            name: FileName::parse(name).unwrap(),
            location: Location::root(),
            kind,
            size_bytes: None,
            created_at: None,
            modified_at: None,
            tags: Vec::new(),
            availability: EntryAvailability::Available,
        }
    }

    #[test]
    fn nonempty_pages_report_only_existing_neighbors_when_the_cursor_is_stale() {
        let entries = [
            entry(1, "bravo", EntryKind::File),
            entry(2, "delta", EntryKind::File),
        ];
        let before_first = ListingCursor::from_entry(&entry(9, "alpha", EntryKind::File));
        let first = page_entries(
            entries.clone(),
            Some(&before_first),
            ListingDirection::After,
            1,
        );
        assert_eq!(first.entries, vec![entries[0].clone()]);
        assert!(!first.has_previous);
        assert!(first.has_next);

        let after_last = ListingCursor::from_entry(&entry(10, "echo", EntryKind::File));
        let last = page_entries(
            entries.clone(),
            Some(&after_last),
            ListingDirection::Before,
            1,
        );
        assert_eq!(last.entries, vec![entries[1].clone()]);
        assert!(last.has_previous);
        assert!(!last.has_next);
    }

    #[test]
    fn listing_pages_are_bounded_stable_and_navigate_in_both_directions() {
        let mut entries = Vec::new();
        for index in 0..70 {
            entries.push(entry(
                index,
                &format!("folder-{index:03}"),
                EntryKind::Folder,
            ));
        }
        for index in 0..70 {
            entries.push(entry(
                1000 + index,
                &format!("file-{index:03}"),
                EntryKind::File,
            ));
        }

        let first = page_entries(
            entries.clone(),
            None,
            ListingDirection::First,
            DIRECTORY_PAGE_SIZE,
        );
        assert_eq!(first.entries.len(), DIRECTORY_PAGE_SIZE);
        assert!(!first.has_previous);
        assert!(first.has_next);
        assert!(first
            .entries
            .iter()
            .all(|entry| entry.kind == EntryKind::Folder));

        let after_first = ListingCursor::from_entry(first.entries.last().unwrap());
        let second = page_entries(
            entries.clone(),
            Some(&after_first),
            ListingDirection::After,
            DIRECTORY_PAGE_SIZE,
        );
        assert_eq!(second.entries.len(), DIRECTORY_PAGE_SIZE);
        assert!(second.has_previous);
        assert!(second.has_next);

        let after_second = ListingCursor::from_entry(second.entries.last().unwrap());
        let final_page = page_entries(
            entries.clone(),
            Some(&after_second),
            ListingDirection::After,
            DIRECTORY_PAGE_SIZE,
        );
        assert_eq!(final_page.entries.len(), 12);
        assert!(final_page.has_previous);
        assert!(!final_page.has_next);

        let before_final = ListingCursor::from_entry(final_page.entries.first().unwrap());
        let previous_page = page_entries(
            entries,
            Some(&before_final),
            ListingDirection::Before,
            DIRECTORY_PAGE_SIZE,
        );
        assert_eq!(previous_page.entries.len(), DIRECTORY_PAGE_SIZE);
        assert!(previous_page.has_previous);
        assert!(previous_page.has_next);
        assert_eq!(
            previous_page.entries.first().unwrap().name.as_str(),
            "folder-064"
        );
        assert_eq!(
            previous_page.entries.last().unwrap().name.as_str(),
            "file-057"
        );
    }
}
