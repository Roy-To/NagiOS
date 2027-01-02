//! Linux Files provider whose root is borrowed from the Data owner for one
//! complete FilesService operation. The long-lived provider stores only the
//! owner scope reference; no root FD, directory handle or file handle escapes.

use std::cell::{Cell, RefCell, RefMut};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use nagi_identity_session::SessionLeaseRevalidationHandle;
use nagi_profile_volume_notes_owner::{
    FilesRootEntry, FilesRootEntryKind, FilesRootMetadata, FilesRootScope, FilesRootView,
};
use rustix::fs::{Mode, OFlags};

use crate::backend::ListingPageBuilder;
use crate::{
    CancellationToken, DurableResourceId, EntryAvailability, EntryKind, FileEntry, FileName,
    FilesError, FilesErrorKind, FilesOperationScopeToken, FilesystemProvider, ListingCursor,
    ListingDirection, ListingPage, Location, ProviderAvailability, ResourceId, TrashEntry,
};

use super::{
    decode_kind, encode_kind, hex_decode, hex_encode, is_internal_component, map_destination_error,
    map_io_error, next_trash_id, report_trash_recovery, restore_readback, same_inode,
    system_time_seconds, tags_on_device, valid_trash_name, StoredTrash, INDEX_FILE, INTERNAL_DIR,
    MAX_METADATA_INDEX_BYTES, TAG_INDEX_FILE, TEMP_INDEX_FILE, TEMP_TAG_INDEX_FILE, TRASH_DIR,
};

/// Owner scope that carries the actual C1 lease handle bound to that root.
///
/// This is not a marker asserting that another wrapper performs C1 checks.
/// The provider obtains the handle from the same scope value and calls the
/// real C1 gate itself before each owner callback.
///
/// Implementors must bind the returned handle to the exact root exposed by
/// this value; a handle from another attachment must not be returned. Product
/// callers should pass one owner-issued scope value that retains both.
pub trait C1SessionBoundFilesRootScope: FilesRootScope {
    fn c1_session_revalidation_handle(&self) -> &SessionLeaseRevalidationHandle;
}

/// Borrowed view of a single value binding an owner root and its C1 handle.
#[doc(hidden)]
pub struct BorrowedFilesRootScope<'scope, S: C1SessionBoundFilesRootScope + ?Sized> {
    root_scope: &'scope S,
}

impl<'scope, S: C1SessionBoundFilesRootScope + ?Sized> BorrowedFilesRootScope<'scope, S> {
    pub fn new(root_scope: &'scope S) -> Self {
        Self { root_scope }
    }
}

impl<S: C1SessionBoundFilesRootScope + ?Sized> FilesRootScope for BorrowedFilesRootScope<'_, S> {
    fn with_files_root<R>(
        &self,
        effect: impl for<'view> FnOnce(FilesRootView<'view>) -> R,
    ) -> Result<R, nagi_profile_volume_notes_owner::ProfileVolumeNotesOwnerError> {
        self.root_scope.with_files_root(effect)
    }
}

impl<S: C1SessionBoundFilesRootScope + ?Sized> C1SessionBoundFilesRootScope
    for BorrowedFilesRootScope<'_, S>
{
    fn c1_session_revalidation_handle(&self) -> &SessionLeaseRevalidationHandle {
        self.root_scope.c1_session_revalidation_handle()
    }
}

/// A provider bound to an owner-issued root scope. This value contains no
/// descriptor; every FilesService operation borrows a fresh owner view.
/// Construction requires one scope value containing both the owner root and
/// its opaque handle issued from a checked C1 Session. The provider itself
/// revalidates that Session around every complete FilesService operation
/// before entering the owner callback.
///
/// ```compile_fail
/// use nagi_files::OwnerScopedSandboxProvider;
/// use nagi_profile_volume_notes_owner::ProfileFilesRoot;
///
/// fn owner_scope_alone_is_not_a_c1_gate(root: ProfileFilesRoot) {
///     let _provider = OwnerScopedSandboxProvider::new(root);
/// }
/// ```
pub struct OwnerScopedSandboxProvider<S: C1SessionBoundFilesRootScope> {
    root_scope: S,
    recovery_reported: Cell<bool>,
}

impl<S: C1SessionBoundFilesRootScope> OwnerScopedSandboxProvider<S> {
    pub fn new(root_scope: S) -> Self {
        Self {
            root_scope,
            recovery_reported: Cell::new(false),
        }
    }
}

impl<S: C1SessionBoundFilesRootScope> FilesystemProvider for OwnerScopedSandboxProvider<S> {
    fn with_operation_scope<R>(
        &mut self,
        _token: &FilesOperationScopeToken,
        operation: impl FnOnce(&mut dyn FilesystemProvider) -> Result<R, FilesError>,
    ) -> Result<R, FilesError>
    where
        Self: Sized,
    {
        let recovery_reported = &self.recovery_reported;
        let root_scope = &self.root_scope;
        root_scope
            .c1_session_revalidation_handle()
            .with_live_session_effect(|| {
                root_scope.with_files_root(|root| {
                    let mut view = OwnerScopedView::new(root, recovery_reported);
                    operation(&mut view)
                })
            })
            .map_err(|_| FilesError::new(FilesErrorKind::ProviderUnavailable))?
            .map_err(|_| FilesError::new(FilesErrorKind::ProviderUnavailable))?
    }

    fn availability(&self) -> ProviderAvailability {
        ProviderAvailability::Available
    }

    fn list(&self, location: &Location) -> Result<Vec<FileEntry>, FilesError> {
        Err(scope_required(location))
    }

    fn metadata(&self, location: &Location) -> Result<FileEntry, FilesError> {
        Err(scope_required(location))
    }

    fn read_file(&self, location: &Location, _max_bytes: usize) -> Result<Vec<u8>, FilesError> {
        Err(scope_required(location))
    }

    fn write_file(
        &mut self,
        location: &Location,
        _contents: &[u8],
    ) -> Result<FileEntry, FilesError> {
        Err(scope_required(location))
    }

    fn set_tags(&mut self, location: &Location, _tags: &[String]) -> Result<FileEntry, FilesError> {
        Err(scope_required(location))
    }

    fn create_folder(
        &mut self,
        parent: &Location,
        _name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        Err(scope_required(parent))
    }

    fn rename(&mut self, source: &Location, _name: &FileName) -> Result<FileEntry, FilesError> {
        Err(scope_required(source))
    }

    fn copy(
        &mut self,
        source: &Location,
        _destination: &Location,
        _name: &FileName,
        _cancellation: &CancellationToken,
    ) -> Result<FileEntry, FilesError> {
        Err(scope_required(source))
    }

    fn move_item(
        &mut self,
        source: &Location,
        _destination: &Location,
        _name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        Err(scope_required(source))
    }

    fn trash(&mut self, source: &Location) -> Result<TrashEntry, FilesError> {
        Err(scope_required(source))
    }

    fn list_trash(&self) -> Result<Vec<TrashEntry>, FilesError> {
        Err(FilesError::new(FilesErrorKind::ProviderUnavailable))
    }

    fn restore(&mut self, _id: ResourceId) -> Result<FileEntry, FilesError> {
        Err(FilesError::new(FilesErrorKind::ProviderUnavailable))
    }

    fn permanently_delete(&mut self, _id: ResourceId) -> Result<(), FilesError> {
        Err(FilesError::new(FilesErrorKind::ProviderUnavailable))
    }
}

fn scope_required(location: &Location) -> FilesError {
    FilesError::new(FilesErrorKind::ProviderUnavailable).at(location.clone())
}

struct OwnerScopedView<'root, 'report> {
    root: FilesRootView<'root>,
    recovery_reported: &'report Cell<bool>,
    state: RefCell<Option<OwnerScopedState>>,
    #[cfg(test)]
    unreadable_metadata: Option<Location>,
}

struct OwnerScopedState {
    internal_exists: bool,
    trash_exists: bool,
    trash: Vec<StoredTrash>,
    next_trash_id: u64,
    tags: BTreeMap<ResourceId, Vec<String>>,
}

#[derive(Debug, Eq, PartialEq)]
enum TrashStorageRequirement {
    None,
    InternalDirectory,
    TrashDirectory,
    Inconsistent,
}

fn trash_storage_requirement(internal_exists: bool, trash_exists: bool) -> TrashStorageRequirement {
    match (internal_exists, trash_exists) {
        (false, false) => TrashStorageRequirement::None,
        (true, false) => TrashStorageRequirement::InternalDirectory,
        (true, true) => TrashStorageRequirement::TrashDirectory,
        (false, true) => TrashStorageRequirement::Inconsistent,
    }
}

impl<'root, 'report> OwnerScopedView<'root, 'report> {
    fn new(root: FilesRootView<'root>, recovery_reported: &'report Cell<bool>) -> Self {
        Self {
            root,
            recovery_reported,
            state: RefCell::new(None),
            #[cfg(test)]
            unreadable_metadata: None,
        }
    }

    fn observe_durable_resource_with_expected_id(
        &self,
        location: &Location,
        expected_id: Option<ResourceId>,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        let path = self.public_path(location)?;
        let observed = self
            .root
            .metadata(&path)
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        if expected_id.is_some_and(|id| id != resource_id(observed)) {
            return Err(FilesError::new(FilesErrorKind::Conflict).at(location.clone()));
        }
        let (metadata, id) = self
            .root
            .observe_durable_entry_with_metadata(&path, observed)
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        let state = self.ensure_state()?;
        let entry = self.entry_from_metadata(&state, location, metadata)?;
        Ok((entry, DurableResourceId(id)))
    }

    /// Load metadata only after FilesService has entered this operation's
    /// capability-authorized provider path. The state is retained only for
    /// this callback-scoped owner view.
    fn ensure_state(&self) -> Result<RefMut<'_, OwnerScopedState>, FilesError> {
        if self.state.borrow().is_none() {
            let should_report_recovery = !self.recovery_reported.get();
            let state = self.load_state(should_report_recovery)?;
            *self.state.borrow_mut() = Some(state);
            self.recovery_reported.set(true);
        }
        Ok(RefMut::map(self.state.borrow_mut(), |state| {
            state.as_mut().expect("owner-scoped state was initialized")
        }))
    }

    fn load_state(&self, report_recovery: bool) -> Result<OwnerScopedState, FilesError> {
        let (internal_exists, trash_exists) = match self.root.metadata(Path::new(INTERNAL_DIR)) {
            Ok(metadata) if metadata.kind == FilesRootEntryKind::Directory => {
                let trash_exists = match self.root.metadata(&internal_path(TRASH_DIR)) {
                    Ok(metadata) if metadata.kind == FilesRootEntryKind::Directory => true,
                    Ok(_) => return Err(FilesError::new(FilesErrorKind::SandboxEscape)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => return Err(map_io_error(error)),
                };
                (true, trash_exists)
            }
            Ok(_) => return Err(FilesError::new(FilesErrorKind::SandboxEscape)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (false, false),
            Err(error) => return Err(map_io_error(error)),
        };

        let tags = if internal_exists {
            load_tags_index(&self.root)?
        } else {
            BTreeMap::new()
        };
        let trash = if internal_exists {
            load_trash_index(&self.root, trash_exists, report_recovery)?
        } else {
            Vec::new()
        };
        let next_trash_id = next_trash_id(&trash);
        Ok(OwnerScopedState {
            internal_exists,
            trash_exists,
            trash,
            next_trash_id,
            tags,
        })
    }

    fn public_path(&self, location: &Location) -> Result<PathBuf, FilesError> {
        if location
            .components()
            .next()
            .is_some_and(is_internal_component)
        {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape).at(location.clone()));
        }
        Ok(path_for(location))
    }

    fn public_metadata(&self, location: &Location) -> Result<FilesRootMetadata, FilesError> {
        self.root
            .metadata(&self.public_path(location)?)
            .map_err(|error| map_io_error(error).at(location.clone()))
    }

    fn checked_destination(
        &self,
        parent: &Location,
        name: &FileName,
    ) -> Result<(PathBuf, Location), FilesError> {
        let parent_path = self.public_path(parent)?;
        let parent_metadata = self
            .root
            .metadata(&parent_path)
            .map_err(|error| map_io_error(error).at(parent.clone()))?;
        if parent_metadata.kind != FilesRootEntryKind::Directory {
            return Err(FilesError::new(FilesErrorKind::NotDirectory).at(parent.clone()));
        }
        if is_internal_component(name.as_str()) {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
        let target = parent.join(name);
        let target_path = path_for(&target);
        match self.root.metadata(&target_path) {
            Ok(_) => Err(FilesError::new(FilesErrorKind::Conflict).at(target)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((target_path, target)),
            Err(error) => Err(map_io_error(error).at(target)),
        }
    }

    fn entry_from_metadata(
        &self,
        state: &OwnerScopedState,
        location: &Location,
        metadata: FilesRootMetadata,
    ) -> Result<FileEntry, FilesError> {
        let name = location
            .file_name()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        let name = FileName::parse(name)?;
        let kind = entry_kind(metadata.kind);
        let id = resource_id(metadata);
        Ok(FileEntry {
            id,
            name,
            location: location
                .parent()
                .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?,
            kind,
            size_bytes: matches!(kind, EntryKind::File | EntryKind::Symlink)
                .then_some(metadata.size_bytes),
            created_at: metadata.created_at_seconds,
            modified_at: metadata.modified_at_seconds,
            tags: state.tags.get(&id).cloned().unwrap_or_default(),
            availability: if metadata.mode & 0o222 == 0 {
                EntryAvailability::ReadOnly
            } else {
                EntryAvailability::Available
            },
        })
    }

    fn entry_from_root_entry(
        &self,
        state: &OwnerScopedState,
        parent: &Location,
        name: &str,
        metadata: FilesRootMetadata,
    ) -> Result<FileEntry, FilesError> {
        let name = FileName::parse(name)?;
        let id = resource_id(metadata);
        let kind = entry_kind(metadata.kind);
        Ok(FileEntry {
            id,
            name,
            location: parent.clone(),
            kind,
            size_bytes: matches!(kind, EntryKind::File | EntryKind::Symlink)
                .then_some(metadata.size_bytes),
            created_at: metadata.created_at_seconds,
            modified_at: metadata.modified_at_seconds,
            tags: state.tags.get(&id).cloned().unwrap_or_default(),
            availability: if metadata.mode & 0o222 == 0 {
                EntryAvailability::ReadOnly
            } else {
                EntryAvailability::Available
            },
        })
    }

    fn read_file_with_expected_resource(
        &self,
        location: &Location,
        expected: Option<ResourceId>,
        max_bytes: usize,
    ) -> Result<Vec<u8>, FilesError> {
        let path = self.public_path(location)?;
        let before = self
            .root
            .metadata(&path)
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        if expected.is_some_and(|id| id != resource_id(before)) {
            return Err(FilesError::new(FilesErrorKind::Conflict).at(location.clone()));
        }
        if before.kind == FilesRootEntryKind::Symlink {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(location.clone()));
        }
        if before.kind != FilesRootEntryKind::RegularFile {
            return Err(FilesError::new(FilesErrorKind::IsDirectory).at(location.clone()));
        }
        if before.size_bytes > max_bytes as u64 {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
        }
        let mut contents = Vec::new();
        self.root
            .with_open_file(&path, OFlags::RDONLY, Mode::empty(), |file| {
                let opened = file.metadata()?;
                use std::os::unix::fs::MetadataExt;
                if opened.dev() != before.device || opened.ino() != before.inode {
                    return Err(std::io::Error::other("file changed during open"));
                }
                let mut limited = (&mut *file).take((max_bytes as u64).saturating_add(1));
                limited.read_to_end(&mut contents)?;
                Ok(())
            })
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        if contents.len() > max_bytes {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
        }
        Ok(contents)
    }

    fn ensure_internal_dir(&self, state: &mut OwnerScopedState) -> Result<(), FilesError> {
        if !state.internal_exists {
            match self.root.create_directory(Path::new(INTERNAL_DIR)) {
                Ok(()) => state.internal_exists = true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    self.verify_internal_directory()?;
                    state.internal_exists = true;
                }
                Err(error) => return Err(map_io_error(error)),
            }
            state.tags = load_tags_index(&self.root)?;
            state.trash = load_trash_index(&self.root, state.trash_exists, false)?;
            state.next_trash_id = next_trash_id(&state.trash);
        }
        self.verify_internal_directory()
    }

    fn ensure_trash_dir(&self, state: &mut OwnerScopedState) -> Result<(), FilesError> {
        self.ensure_internal_dir(state)?;
        if !state.trash_exists {
            match self.root.create_directory(&internal_path(TRASH_DIR)) {
                Ok(()) => state.trash_exists = true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    self.verify_trash_directory()?;
                    state.trash_exists = true;
                }
                Err(error) => return Err(map_io_error(error)),
            }
            state.trash = load_trash_index(&self.root, true, false)?;
            state.next_trash_id = next_trash_id(&state.trash);
        }
        self.verify_trash_storage(state)
    }

    fn verify_internal_directory(&self) -> Result<(), FilesError> {
        let metadata = self
            .root
            .metadata(Path::new(INTERNAL_DIR))
            .map_err(map_io_error)?;
        if metadata.kind != FilesRootEntryKind::Directory {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
        Ok(())
    }

    fn verify_trash_directory(&self) -> Result<(), FilesError> {
        self.verify_internal_directory()?;
        let metadata = self
            .root
            .metadata(&internal_path(TRASH_DIR))
            .map_err(map_io_error)?;
        if metadata.kind != FilesRootEntryKind::Directory {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
        Ok(())
    }

    fn verify_trash_storage(&self, state: &OwnerScopedState) -> Result<(), FilesError> {
        match trash_storage_requirement(state.internal_exists, state.trash_exists) {
            TrashStorageRequirement::None => Ok(()),
            TrashStorageRequirement::InternalDirectory => self.verify_internal_directory(),
            TrashStorageRequirement::TrashDirectory => self.verify_trash_directory(),
            TrashStorageRequirement::Inconsistent => {
                Err(FilesError::new(FilesErrorKind::SandboxEscape))
            }
        }
    }

    fn persist_index(
        &self,
        state: &OwnerScopedState,
        items: &[StoredTrash],
    ) -> Result<(), FilesError> {
        self.verify_trash_storage(state)?;
        let mut contents = String::new();
        for item in items {
            let original = hex_encode(item.entry.original_location.as_str().as_bytes());
            let trash_name = hex_encode(item.trash_name.as_bytes());
            let kind = encode_kind(item.entry.kind);
            let size = item
                .entry
                .size_bytes
                .map_or_else(|| "-".to_owned(), |size| size.to_string());
            use std::fmt::Write as _;
            writeln!(
                contents,
                "{}\t{}\t{}\t{}\t{}\t{}",
                item.entry.id, item.entry.deleted_at, kind, size, original, trash_name
            )
            .map_err(|_| FilesError::new(FilesErrorKind::ProviderFailure))?;
            if contents.len() > MAX_METADATA_INDEX_BYTES {
                return Err(FilesError::new(FilesErrorKind::ProviderFailure));
            }
        }
        self.root
            .write_temp_and_replace(
                &internal_path(TEMP_INDEX_FILE),
                &internal_path(INDEX_FILE),
                contents.as_bytes(),
            )
            .map_err(map_io_error)
    }

    fn persist_tags(&self, state: &OwnerScopedState) -> Result<(), FilesError> {
        self.verify_internal_directory()?;
        let contents = encode_tags_index(&state.tags)?;
        self.root
            .write_temp_and_replace(
                &internal_path(TEMP_TAG_INDEX_FILE),
                &internal_path(TAG_INDEX_FILE),
                contents.as_bytes(),
            )
            .map_err(map_io_error)
    }

    /// The tagged resources that deleting `path` would remove for good. Their
    /// IDs come from inodes, which the filesystem gives to new files after a
    /// deletion. A file that also has a link outside the tree outlives it and
    /// is left out.
    fn tagged_only_in_tree(
        &self,
        tags: &BTreeMap<ResourceId, Vec<String>>,
        path: &Path,
    ) -> std::io::Result<BTreeSet<ResourceId>> {
        if tags.is_empty() {
            return Ok(BTreeSet::new());
        }
        let metadata = match self.root.metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeSet::new());
            }
            Err(error) => return Err(error),
        };
        let saved: BTreeSet<_> = tags.keys().map(|id| id.0 as u64).collect();
        // The links of each tagged inode that are not in the tree.
        let mut links_left = BTreeMap::new();
        let mut visit = |path: &Path, metadata: FilesRootMetadata| -> std::io::Result<()> {
            if saved.contains(&metadata.inode) {
                let links = match links_left.get(&metadata.inode) {
                    Some(links) => *links,
                    None => self.link_count(path, metadata)?,
                };
                links_left.insert(metadata.inode, links.saturating_sub(1));
            }
            Ok(())
        };
        visit(path, metadata)?;
        let mut directories = Vec::new();
        if metadata.kind == FilesRootEntryKind::Directory {
            directories.push(path.to_path_buf());
        }
        while let Some(directory) = directories.pop() {
            self.root.visit_directory(&directory, |entry| {
                let path = directory.join(&entry.name);
                visit(&path, entry.metadata)?;
                if entry.metadata.kind == FilesRootEntryKind::Directory {
                    directories.push(path);
                }
                Ok(())
            })?;
        }
        // Linux may have renumbered the device since the item was trashed, and
        // rows of earlier boots that disagree keep their own device numbers.
        Ok(tags
            .keys()
            .filter(|tagged| links_left.get(&(tagged.0 as u64)) == Some(&0))
            .copied()
            .collect())
    }

    /// The number of names of the entry observed at `path`.
    fn link_count(&self, path: &Path, observed: FilesRootMetadata) -> std::io::Result<u64> {
        // A directory has one name; its count covers its children.
        if observed.kind == FilesRootEntryKind::Directory {
            return Ok(1);
        }
        // O_PATH needs no permission on the file and has no effect on it.
        let flags = OFlags::PATH | OFlags::NOFOLLOW;
        self.root
            .with_open_file(path, flags, Mode::empty(), |file| {
                use std::os::unix::fs::MetadataExt;

                let opened = file.metadata()?;
                if opened.dev() != observed.device || opened.ino() != observed.inode {
                    return Err(std::io::Error::other("file changed during open"));
                }
                Ok(opened.nlink())
            })
    }

    fn next_trash_name(&self, state: &mut OwnerScopedState) -> Result<String, FilesError> {
        if !state.trash_exists {
            return Err(FilesError::new(FilesErrorKind::ProviderUnavailable));
        }
        loop {
            let id = state.next_trash_id;
            state.next_trash_id = state.next_trash_id.wrapping_add(1).max(1);
            let name = format!("{id}-{}", system_time_seconds(SystemTime::now()));
            match self
                .root
                .metadata(&internal_path(&format!("{TRASH_DIR}/{name}")))
            {
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(name),
                Err(error) => return Err(map_io_error(error)),
            }
        }
    }

    fn restore_to(&self, id: ResourceId, destination: &Location) -> Result<FileEntry, FilesError> {
        let target = {
            let mut state = self.ensure_state()?;
            self.verify_trash_storage(&state)?;
            let index = state
                .trash
                .iter()
                .position(|item| item.entry.id == id)
                .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
            let item = state.trash[index].clone();
            let trash_path = internal_path(&format!("{TRASH_DIR}/{}", item.trash_name));
            let trash_metadata = self.root.metadata(&trash_path).map_err(map_io_error)?;
            if !matches!(
                trash_metadata.kind,
                FilesRootEntryKind::RegularFile | FilesRootEntryKind::Directory
            ) {
                return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
            }
            if trash_metadata.kind == FilesRootEntryKind::Directory {
                self.root
                    .validate_tree_mounts(&trash_path)
                    .map_err(map_io_error)?;
            }
            let (destination_path, target) = self.checked_restore_destination(destination)?;
            self.root
                .rename_without_replacement(&trash_path, &destination_path)
                .map_err(|error| map_destination_error(error).at(target.clone()))?;
            state.trash.remove(index);
            self.persist_index(&state, &state.trash)
                .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(target.clone()))?;
            target
        };
        restore_readback(self.metadata(&target), &target)
    }

    fn checked_restore_destination(
        &self,
        destination: &Location,
    ) -> Result<(PathBuf, Location), FilesError> {
        let name = destination
            .file_name()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        let parent = destination
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        let name = FileName::parse(name)?;
        self.checked_destination(&parent, &name)
    }

    fn restore_destination(&self, item: &TrashEntry) -> Result<Location, FilesError> {
        let original = &item.original_location;
        let parent = original
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        match self.root.metadata(&self.public_path(&parent)?) {
            Ok(metadata) if metadata.kind == FilesRootEntryKind::Directory => Ok(original.clone()),
            Ok(_) => Err(FilesError::new(FilesErrorKind::NotDirectory).at(parent)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = original
                    .file_name()
                    .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
                Location::parse(name)
            }
            Err(error) => Err(map_io_error(error).at(parent)),
        }
    }
}

fn copy_owner_scoped(
    view: &mut OwnerScopedView<'_, '_>,
    source: &Location,
    destination: &Location,
    name: &FileName,
    cancellation: &CancellationToken,
    check_active: &mut dyn FnMut() -> Result<(), FilesError>,
) -> Result<FileEntry, FilesError> {
    check_active()?;
    let source_path = view.public_path(source)?;
    let source_metadata = view
        .root
        .metadata(&source_path)
        .map_err(|error| map_io_error(error).at(source.clone()))?;
    match source_metadata.kind {
        FilesRootEntryKind::Directory | FilesRootEntryKind::RegularFile => {}
        FilesRootEntryKind::Symlink => {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(source.clone()));
        }
        FilesRootEntryKind::Other => {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.clone()));
        }
    }
    let (destination_path, target) = view.checked_destination(destination, name)?;
    if source_metadata.kind == FilesRootEntryKind::Directory
        && destination_path.starts_with(&source_path)
    {
        return Err(FilesError::new(FilesErrorKind::DestinationInsideSource).at(target));
    }
    let result = copy_owner_scoped_path(
        &view.root,
        &source_path,
        &destination_path,
        source_metadata.kind,
        cancellation,
        check_active,
    );
    result.map_err(|error| owner_copy_error(error, &target))?;
    view.metadata(&target)
        .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(target))
}

#[derive(Debug)]
enum OwnerCopyError {
    Cancelled,
    Activity(FilesError),
    Io(std::io::Error),
    PartialFailure,
}

fn owner_copy_error(error: OwnerCopyError, target: &Location) -> FilesError {
    match error {
        OwnerCopyError::Cancelled => FilesError::new(FilesErrorKind::Cancelled).at(target.clone()),
        OwnerCopyError::Activity(error) => error,
        OwnerCopyError::Io(error) => map_destination_error(error).at(target.clone()),
        OwnerCopyError::PartialFailure => {
            FilesError::new(FilesErrorKind::PartialFailure).at(target.clone())
        }
    }
}

fn poll_copy_activity(
    cancellation: &CancellationToken,
    check_active: &mut dyn FnMut() -> Result<(), FilesError>,
) -> Result<(), OwnerCopyError> {
    if cancellation.is_cancelled() {
        return Err(OwnerCopyError::Cancelled);
    }
    check_active().map_err(OwnerCopyError::Activity)
}

fn copy_owner_scoped_path(
    root: &impl OwnerCopyRoot,
    source: &Path,
    destination: &Path,
    source_kind: FilesRootEntryKind,
    cancellation: &CancellationToken,
    check_active: &mut dyn FnMut() -> Result<(), FilesError>,
) -> Result<(), OwnerCopyError> {
    let mut destination_created = false;
    let result = copy_owner_scoped_tree(
        root,
        source,
        destination,
        source_kind,
        cancellation,
        check_active,
        &mut destination_created,
    );
    if result.is_err() && destination_created && root.remove_path(destination).is_err() {
        return Err(OwnerCopyError::PartialFailure);
    }
    result
}

fn copy_owner_scoped_tree(
    root: &impl OwnerCopyRoot,
    source: &Path,
    destination: &Path,
    source_kind: FilesRootEntryKind,
    cancellation: &CancellationToken,
    check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    destination_created: &mut bool,
) -> Result<(), OwnerCopyError> {
    if source_kind == FilesRootEntryKind::RegularFile {
        copy_owner_scoped_file(root, source, destination, cancellation, check_active)?;
        *destination_created = true;
        return root
            .assign_durable_id(destination)
            .map_err(OwnerCopyError::Io);
    }

    poll_copy_activity(cancellation, check_active)?;
    root.create_directory(destination)
        .map_err(OwnerCopyError::Io)?;
    *destination_created = true;
    root.assign_durable_id(destination)
        .map_err(OwnerCopyError::Io)?;
    let mut directories = vec![(source.to_path_buf(), destination.to_path_buf())];
    while let Some((source_directory, destination_directory)) = directories.pop() {
        poll_copy_activity(cancellation, check_active)?;
        let mut visit_error = None;
        let visit_result = root.visit_directory(&source_directory, &mut |entry| {
            if let Err(error) = poll_copy_activity(cancellation, check_active) {
                visit_error = Some(error);
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            let source_entry = source_directory.join(&entry.name);
            let destination_entry = destination_directory.join(&entry.name);
            let result = match entry.metadata.kind {
                FilesRootEntryKind::RegularFile => copy_owner_scoped_file(
                    root,
                    &source_entry,
                    &destination_entry,
                    cancellation,
                    check_active,
                )
                .and_then(|()| {
                    root.assign_durable_id(&destination_entry)
                        .map_err(OwnerCopyError::Io)
                }),
                FilesRootEntryKind::Directory => root
                    .create_directory(&destination_entry)
                    .and_then(|()| root.assign_durable_id(&destination_entry))
                    .map(|()| directories.push((source_entry, destination_entry)))
                    .map_err(OwnerCopyError::Io),
                FilesRootEntryKind::Symlink => Err(OwnerCopyError::Io(
                    std::io::ErrorKind::PermissionDenied.into(),
                )),
                FilesRootEntryKind::Other => {
                    Err(OwnerCopyError::Io(std::io::ErrorKind::Unsupported.into()))
                }
            };
            if let Err(error) = result {
                visit_error = Some(error);
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        if let Some(error) = visit_error {
            return Err(error);
        }
        visit_result.map_err(OwnerCopyError::Io)?;
        poll_copy_activity(cancellation, check_active)?;
        root.sync_directory(&destination_directory)
            .map_err(OwnerCopyError::Io)?;
    }
    Ok(())
}

fn copy_owner_scoped_file(
    root: &impl OwnerCopyRoot,
    source: &Path,
    destination: &Path,
    cancellation: &CancellationToken,
    check_active: &mut dyn FnMut() -> Result<(), FilesError>,
) -> Result<(), OwnerCopyError> {
    poll_copy_activity(cancellation, check_active)?;
    let mut activity_error = None;
    let mut is_cancelled = || {
        if cancellation.is_cancelled() {
            return true;
        }
        match check_active() {
            Ok(()) => false,
            Err(error) => {
                activity_error = Some(error);
                true
            }
        }
    };
    let result = root.copy_path(source, destination, &mut is_cancelled);
    if let Some(error) = activity_error {
        return Err(OwnerCopyError::Activity(error));
    }
    if cancellation.is_cancelled() {
        return Err(OwnerCopyError::Cancelled);
    }
    result.map_err(OwnerCopyError::Io)?;
    Ok(())
}

trait OwnerCopyRoot {
    fn assign_durable_id(&self, path: &Path) -> std::io::Result<()>;
    fn create_directory(&self, path: &Path) -> std::io::Result<()>;
    fn visit_directory(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(FilesRootEntry) -> std::io::Result<()>,
    ) -> std::io::Result<()>;
    fn copy_path(
        &self,
        source: &Path,
        destination: &Path,
        is_cancelled: &mut dyn FnMut() -> bool,
    ) -> std::io::Result<()>;
    fn sync_directory(&self, path: &Path) -> std::io::Result<()>;
    fn remove_path(&self, path: &Path) -> std::io::Result<()>;
}

impl OwnerCopyRoot for FilesRootView<'_> {
    fn assign_durable_id(&self, path: &Path) -> std::io::Result<()> {
        self.observe_durable_entry(path).map(|_| ())
    }

    fn create_directory(&self, path: &Path) -> std::io::Result<()> {
        FilesRootView::create_directory(self, path)
    }

    fn visit_directory(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(FilesRootEntry) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        FilesRootView::visit_directory(self, path, visitor)
    }

    fn copy_path(
        &self,
        source: &Path,
        destination: &Path,
        is_cancelled: &mut dyn FnMut() -> bool,
    ) -> std::io::Result<()> {
        FilesRootView::copy_path(self, source, destination, is_cancelled).map(|_| ())
    }

    fn sync_directory(&self, path: &Path) -> std::io::Result<()> {
        FilesRootView::sync_directory(self, path)
    }

    fn remove_path(&self, path: &Path) -> std::io::Result<()> {
        FilesRootView::remove_path(self, path)
    }
}

impl OwnerScopedView<'_, '_> {
    fn collect_listing_page(
        &self,
        location: &Location,
        mut page: ListingPageBuilder,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
        visit: impl FnOnce(
            &Path,
            &mut dyn FnMut(nagi_profile_volume_notes_owner::FilesRootEntry) -> std::io::Result<()>,
        ) -> std::io::Result<Option<()>>,
    ) -> Result<ListingPage, FilesError> {
        let state = self.ensure_state()?;
        let path = self.public_path(location)?;
        let mut conversion_error = None;
        let mut cancellation_error = None;
        let visited = visit(&path, &mut |entry| {
            if let Err(error) = check_active() {
                cancellation_error = Some(error);
                return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
            }
            if location.is_root() && is_internal_component(&entry.name) {
                return Ok(());
            }
            match self.entry_from_root_entry(&state, location, &entry.name, entry.metadata) {
                Ok(entry) => page.push(entry),
                Err(error) => {
                    conversion_error = Some(error);
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
            }
            Ok(())
        });
        if let Some(error) = cancellation_error {
            return Err(error);
        }
        if let Some(error) = conversion_error {
            return Err(error);
        }
        visited
            .map_err(|error| map_io_error(error).at(location.clone()))?
            .ok_or_else(|| FilesError::new(FilesErrorKind::Conflict).at(location.clone()))?;
        Ok(page.finish())
    }
}

impl FilesystemProvider for OwnerScopedView<'_, '_> {
    fn availability(&self) -> ProviderAvailability {
        ProviderAvailability::Available
    }

    fn list(&self, location: &Location) -> Result<Vec<FileEntry>, FilesError> {
        let state = self.ensure_state()?;
        let path = self.public_path(location)?;
        let mut entries = self
            .root
            .list(&path)
            .map_err(|error| map_io_error(error).at(location.clone()))?
            .into_iter()
            .filter(|entry| !(location.is_root() && is_internal_component(&entry.name)))
            .map(|entry| self.entry_from_root_entry(&state, location, &entry.name, entry.metadata))
            .collect::<Result<Vec<_>, _>>()?;
        crate::backend::sort_directory_entries(&mut entries);
        Ok(entries)
    }

    fn visit_entries(
        &self,
        location: &Location,
        visit: &mut dyn FnMut(FileEntry) -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        let path = self.public_path(location)?;
        let mut visit_error = None;
        let result = self.root.visit_directory(&path, |entry| {
            if location.is_root() && is_internal_component(&entry.name) {
                return Ok(());
            }
            let converted = self.ensure_state().and_then(|state| {
                self.entry_from_root_entry(&state, location, &entry.name, entry.metadata)
            });
            // Do not retain the metadata cache borrow while the visitor runs.
            if let Err(error) = converted.and_then(&mut *visit) {
                visit_error = Some(error);
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        match visit_error {
            Some(error) => Err(error),
            None => result.map_err(|error| map_io_error(error).at(location.clone())),
        }
    }

    fn list_page(
        &self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        limit: usize,
    ) -> Result<ListingPage, FilesError> {
        let mut check_active = || Ok(());
        self.list_page_cancellable(location, cursor, direction, limit, &mut check_active)
    }

    fn list_page_cancellable(
        &self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        limit: usize,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        self.collect_listing_page(
            location,
            ListingPageBuilder::new(cursor, direction, limit),
            check_active,
            |path, visitor| self.root.visit_directory(path, visitor).map(Some),
        )
    }

    fn list_durable_directory_page(
        &self,
        location: &Location,
        id: DurableResourceId,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        self.collect_listing_page(
            location,
            ListingPageBuilder::new(cursor, direction, crate::DIRECTORY_PAGE_SIZE),
            check_active,
            |path, visitor| {
                self.root
                    .visit_verified_durable_directory(path, id.0, visitor)
            },
        )
    }

    fn metadata(&self, location: &Location) -> Result<FileEntry, FilesError> {
        #[cfg(test)]
        if self.unreadable_metadata.as_ref() == Some(location) {
            return Err(FilesError::new(FilesErrorKind::ProviderFailure).at(location.clone()));
        }
        let state = self.ensure_state()?;
        let metadata = self.public_metadata(location)?;
        self.entry_from_metadata(&state, location, metadata)
    }

    fn observe_durable_resource(
        &self,
        location: &Location,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        self.observe_durable_resource_with_expected_id(location, None)
    }

    fn observe_current_durable_resource(
        &self,
        location: &Location,
        expected: ResourceId,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        self.observe_durable_resource_with_expected_id(location, Some(expected))
    }

    fn existing_current_durable_resource(
        &self,
        location: &Location,
        expected: ResourceId,
    ) -> Result<Option<(FileEntry, DurableResourceId)>, FilesError> {
        let path = self.public_path(location)?;
        let metadata = self
            .root
            .metadata(&path)
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        if resource_id(metadata) != expected {
            return Ok(None);
        }
        let Some((current, id)) = self
            .root
            .existing_durable_entry(&path, metadata)
            .map_err(|error| map_io_error(error).at(location.clone()))?
        else {
            return Ok(None);
        };
        let state = self.ensure_state()?;
        let entry = self.entry_from_metadata(&state, location, current)?;
        Ok(Some((entry, DurableResourceId(id))))
    }

    fn verify_durable_resource(
        &self,
        location: &Location,
        id: DurableResourceId,
    ) -> Result<FileEntry, FilesError> {
        let path = self.public_path(location)?;
        let metadata = self
            .root
            .verify_durable_entry(&path, id.0)
            .map_err(|error| map_io_error(error).at(location.clone()))?
            .ok_or_else(|| FilesError::new(FilesErrorKind::Conflict).at(location.clone()))?;
        let state = self.ensure_state()?;
        self.entry_from_metadata(&state, location, metadata)
    }

    fn read_file(&self, location: &Location, max_bytes: usize) -> Result<Vec<u8>, FilesError> {
        self.read_file_with_expected_resource(location, None, max_bytes)
    }

    fn read_file_for_durable_resource(
        &self,
        location: &Location,
        id: DurableResourceId,
        max_bytes: usize,
    ) -> Result<Vec<u8>, FilesError> {
        let path = self.public_path(location)?;
        let mut contents = Vec::new();
        self.root
            .with_verified_durable_file(&path, id.0, |file| {
                file.take((max_bytes as u64).saturating_add(1))
                    .read_to_end(&mut contents)
            })
            .map_err(|error| map_io_error(error).at(location.clone()))?
            .ok_or_else(|| FilesError::new(FilesErrorKind::Conflict).at(location.clone()))?;
        if contents.len() > max_bytes {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
        }
        Ok(contents)
    }

    fn read_file_for_resource(
        &self,
        location: &Location,
        id: ResourceId,
        max_bytes: usize,
    ) -> Result<Vec<u8>, FilesError> {
        self.read_file_with_expected_resource(location, Some(id), max_bytes)
    }

    fn write_file(
        &mut self,
        location: &Location,
        contents: &[u8],
    ) -> Result<FileEntry, FilesError> {
        let path = self.public_path(location)?;
        let before = self
            .root
            .metadata(&path)
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        if before.kind == FilesRootEntryKind::Symlink {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(location.clone()));
        }
        if before.kind != FilesRootEntryKind::RegularFile {
            return Err(FilesError::new(FilesErrorKind::IsDirectory).at(location.clone()));
        }
        self.root
            .write_existing_file(&path, contents)
            .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(location.clone()))?;
        self.metadata(location)
            .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(location.clone()))
    }

    fn set_tags(&mut self, location: &Location, tags: &[String]) -> Result<FileEntry, FilesError> {
        let tags = crate::model::validated_provider_tags(tags)?;
        let entry = self.metadata(location)?;
        {
            let mut state = self.ensure_state()?;
            self.ensure_internal_dir(&mut state)?;
            let previous = state.tags.clone();
            state.tags.retain(|id, _| !same_inode(*id, entry.id));
            if !tags.is_empty() {
                state.tags.insert(entry.id, tags);
            }
            if let Err(error) = self.persist_tags(&state) {
                state.tags = previous;
                return Err(error.at(location.clone()));
            }
        }
        self.metadata(location)
    }

    fn create_folder(
        &mut self,
        parent: &Location,
        name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        let (path, target) = self.checked_destination(parent, name)?;
        self.root
            .create_directory(&path)
            .map_err(|error| map_destination_error(error).at(target.clone()))?;
        let readback = || {
            self.root.observe_durable_entry(&path).map_err(map_io_error)?;
            self.metadata(&target)
        };
        readback().map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(target))
    }

    fn rename(&mut self, source: &Location, name: &FileName) -> Result<FileEntry, FilesError> {
        if source.is_root() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        let source_path = self.public_path(source)?;
        let source_metadata = self
            .root
            .metadata(&source_path)
            .map_err(|error| map_io_error(error).at(source.clone()))?;
        if source_metadata.kind == FilesRootEntryKind::Symlink {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(source.clone()));
        }
        if source_metadata.kind == FilesRootEntryKind::Directory {
            self.root
                .validate_tree_mounts(&source_path)
                .map_err(|error| map_io_error(error).at(source.clone()))?;
        } else if source_metadata.kind != FilesRootEntryKind::RegularFile {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.clone()));
        }
        let parent = source
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        let (destination_path, target) = self.checked_destination(&parent, name)?;
        self.root
            .rename_without_replacement(&source_path, &destination_path)
            .map_err(|error| map_destination_error(error).at(target.clone()))?;
        self.metadata(&target)
    }

    fn copy(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
    ) -> Result<FileEntry, FilesError> {
        let mut check_active = || Ok(());
        copy_owner_scoped(
            self,
            source,
            destination,
            name,
            cancellation,
            &mut check_active,
        )
    }

    fn copy_cancellable(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<FileEntry, FilesError> {
        copy_owner_scoped(self, source, destination, name, cancellation, check_active)
    }

    fn move_item(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        let source_path = self.public_path(source)?;
        let source_metadata = self
            .root
            .metadata(&source_path)
            .map_err(|error| map_io_error(error).at(source.clone()))?;
        if source_metadata.kind == FilesRootEntryKind::Symlink {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(source.clone()));
        }
        if source_metadata.kind == FilesRootEntryKind::Directory {
            self.root
                .validate_tree_mounts(&source_path)
                .map_err(|error| map_io_error(error).at(source.clone()))?;
        } else if source_metadata.kind != FilesRootEntryKind::RegularFile {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.clone()));
        }
        let target = destination.join(name);
        if source.is_root() || target == *source || target.is_within(source) {
            return Err(FilesError::new(FilesErrorKind::DestinationInsideSource));
        }
        let (destination_path, target) = self.checked_destination(destination, name)?;
        self.root
            .rename_without_replacement(&source_path, &destination_path)
            .map_err(|error| map_destination_error(error).at(target.clone()))?;
        self.metadata(&target)
    }

    fn trash(&mut self, source: &Location) -> Result<TrashEntry, FilesError> {
        if source.is_root() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        let source_path = self.public_path(source)?;
        let metadata = self
            .root
            .metadata(&source_path)
            .map_err(|error| map_io_error(error).at(source.clone()))?;
        if !matches!(
            metadata.kind,
            FilesRootEntryKind::RegularFile | FilesRootEntryKind::Directory
        ) {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.clone()));
        }
        if metadata.kind == FilesRootEntryKind::Directory {
            self.root
                .validate_tree_mounts(&source_path)
                .map_err(|error| map_io_error(error).at(source.clone()))?;
        }
        let entry = self.metadata(source)?;
        let deleted_at = system_time_seconds(SystemTime::now());
        let trashed = {
            let mut state = self.ensure_state()?;
            self.ensure_trash_dir(&mut state)?;
            if state.trash.iter().any(|item| item.entry.id == entry.id) {
                return Err(FilesError::new(FilesErrorKind::Conflict).at(source.clone()));
            }
            let trash_name = self.next_trash_name(&mut state)?;
            let trash_path = internal_path(&format!("{TRASH_DIR}/{trash_name}"));
            let trashed = TrashEntry {
                id: entry.id,
                original_location: source.clone(),
                kind: entry.kind,
                size_bytes: entry.size_bytes,
                deleted_at,
            };
            let mut next = state.trash.clone();
            next.push(StoredTrash {
                entry: trashed.clone(),
                trash_name,
            });
            // Unmoved rows are ignored by the index loader. The existing
            // index must be durable before the payload can leave its source.
            self.persist_index(&state, &next)
                .map_err(|error| error.at(source.clone()))?;
            self.root
                .rename_without_replacement(&source_path, &trash_path)
                .map_err(|error| map_destination_error(error).at(source.clone()))?;
            #[cfg(test)]
            super::save_crash_tests::interrupt_at("after owner-scoped trash move");
            state.trash = next;
            trashed
        };
        Ok(trashed)
    }

    fn list_trash(&self) -> Result<Vec<TrashEntry>, FilesError> {
        let state = self.ensure_state()?;
        self.verify_trash_storage(&state)?;
        Ok(state.trash.iter().map(|item| item.entry.clone()).collect())
    }

    fn restore(&mut self, id: ResourceId) -> Result<FileEntry, FilesError> {
        let item = {
            let state = self.ensure_state()?;
            state
                .trash
                .iter()
                .find(|item| item.entry.id == id)
                .map(|item| item.entry.clone())
                .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        };
        let destination = self.restore_destination(&item)?;
        self.restore_to(id, &destination)
    }

    fn restore_destination(&self, item: &TrashEntry) -> Result<Location, FilesError> {
        OwnerScopedView::restore_destination(self, item)
    }

    fn restore_to(
        &mut self,
        id: ResourceId,
        destination: &Location,
    ) -> Result<FileEntry, FilesError> {
        OwnerScopedView::restore_to(self, id, destination)
    }

    fn permanently_delete(&mut self, id: ResourceId) -> Result<(), FilesError> {
        self.permanently_delete_with_admission(id, &mut || Ok(()))
    }

    fn permanently_delete_with_admission(
        &mut self,
        id: ResourceId,
        admit: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        let mut state = self.ensure_state()?;
        self.verify_trash_storage(&state)?;
        let index = state
            .trash
            .iter()
            .position(|item| item.entry.id == id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        let item = state.trash[index].clone();
        let trash_path = internal_path(&format!("{TRASH_DIR}/{}", item.trash_name));
        self.root
            .validate_tree_mounts(&trash_path)
            .map_err(|error| map_io_error(error).at(item.entry.original_location.clone()))?;
        let live = self.root.metadata(&trash_path).map_err(map_io_error)?;
        // The mount check above protects the Data volume. Only the inode
        // half of ResourceId is stable if Linux renumbers it after reboot.
        let expected_kind = match item.entry.kind {
            EntryKind::File => FilesRootEntryKind::RegularFile,
            EntryKind::Folder => FilesRootEntryKind::Directory,
            _ => return Err(FilesError::new(FilesErrorKind::CorruptMetadata)),
        };
        if live.inode != item.entry.id.0 as u64 || live.kind != expected_kind {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata)
                .at(item.entry.original_location.clone()));
        }
        let gone = self
            .tagged_only_in_tree(&state.tags, &trash_path)
            .map_err(|error| map_io_error(error).at(item.entry.original_location.clone()))?;
        let previous_tags = state.tags.clone();
        let mut refused = None;
        let mut committed = false;
        let removal = self.root.remove_path_with_admission(&trash_path, || {
            if let Err(error) = admit() {
                refused = Some(error);
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            // Forget the tags before the files: once a file is gone, a tag
            // still saved for its inode could show up on a new file.
            if !gone.is_empty() {
                state.tags.retain(|id, _| !gone.contains(id));
                if let Err(error) = self.persist_tags(&state) {
                    state.tags = previous_tags.clone();
                    // The new index may be in place although its sync failed.
                    let _ = self.persist_tags(&state);
                    refused = Some(error.at(item.entry.original_location.clone()));
                    return Err(std::io::ErrorKind::Other.into());
                }
            }
            committed = true;
            Ok(())
        });
        if let Some(error) = refused {
            return Err(error);
        }
        if let Err(error) = removal {
            if !committed {
                return Err(map_io_error(error).at(item.entry.original_location));
            }
            // Part of the tree may be gone. Give back the tags of what is left.
            let left = self
                .tagged_only_in_tree(&previous_tags, &trash_path)
                .unwrap_or_default();
            if !left.is_empty() {
                state.tags.extend(
                    previous_tags
                        .into_iter()
                        .filter(|(id, _)| left.contains(id)),
                );
                let _ = self.persist_tags(&state);
            }
            return Err(
                FilesError::new(FilesErrorKind::PartialFailure).at(item.entry.original_location)
            );
        }
        let mut next_trash = state.trash.clone();
        next_trash.remove(index);
        if self.persist_index(&state, &next_trash).is_err() {
            return Err(
                FilesError::new(FilesErrorKind::PartialFailure).at(item.entry.original_location)
            );
        }
        state.trash = next_trash;
        Ok(())
    }
}

fn path_for(location: &Location) -> PathBuf {
    if location.is_root() {
        PathBuf::from(".")
    } else {
        PathBuf::from(location.as_str())
    }
}

fn internal_path(relative: &str) -> PathBuf {
    Path::new(INTERNAL_DIR).join(relative)
}

fn entry_kind(kind: FilesRootEntryKind) -> EntryKind {
    match kind {
        FilesRootEntryKind::RegularFile => EntryKind::File,
        FilesRootEntryKind::Directory => EntryKind::Folder,
        FilesRootEntryKind::Symlink => EntryKind::Symlink,
        FilesRootEntryKind::Other => EntryKind::Unsupported,
    }
}

fn resource_id(metadata: FilesRootMetadata) -> ResourceId {
    ResourceId((u128::from(metadata.device) << 64) | u128::from(metadata.inode))
}

fn encode_tags_index(tags: &BTreeMap<ResourceId, Vec<String>>) -> Result<String, FilesError> {
    let mut contents = String::new();
    for (id, tags) in tags {
        let encoded = tags
            .iter()
            .map(|tag| hex_encode(tag.as_bytes()))
            .collect::<Vec<_>>()
            .join(",");
        use std::fmt::Write as _;
        writeln!(contents, "{id}\t{encoded}")
            .map_err(|_| FilesError::new(FilesErrorKind::ProviderFailure))?;
        if contents.len() > MAX_METADATA_INDEX_BYTES {
            return Err(FilesError::new(FilesErrorKind::ProviderFailure));
        }
    }
    Ok(contents)
}

fn read_index_text(root: &FilesRootView<'_>, path: &Path) -> Result<Option<String>, FilesError> {
    let metadata = match root.metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(map_io_error(error)),
    };
    if metadata.kind != FilesRootEntryKind::RegularFile
        || metadata.size_bytes > MAX_METADATA_INDEX_BYTES as u64
    {
        return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
    }
    let mut bytes = Vec::new();
    root.with_open_file(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK,
        Mode::empty(),
        |file| {
            use std::os::unix::fs::MetadataExt;

            let opened = file.metadata()?;
            if !opened.is_file()
                || opened.dev() != metadata.device
                || opened.ino() != metadata.inode
                || opened.len() > MAX_METADATA_INDEX_BYTES as u64
            {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            let mut bounded = file.take(MAX_METADATA_INDEX_BYTES as u64 + 1);
            bounded.read_to_end(&mut bytes)
        },
    )
    .map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            FilesError::new(FilesErrorKind::CorruptMetadata)
        } else {
            map_io_error(error)
        }
    })?;
    if bytes.len() > MAX_METADATA_INDEX_BYTES {
        return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))
}

fn load_tags_index(
    root: &FilesRootView<'_>,
) -> Result<BTreeMap<ResourceId, Vec<String>>, FilesError> {
    let Some(contents) = read_index_text(root, &internal_path(TAG_INDEX_FILE))? else {
        return Ok(BTreeMap::new());
    };
    let volume = root
        .metadata(Path::new(INTERNAL_DIR))
        .map_err(map_io_error)?;
    Ok(tags_on_device(parse_tags_index(&contents)?, volume.device))
}

fn parse_tags_index(contents: &str) -> Result<BTreeMap<ResourceId, Vec<String>>, FilesError> {
    // Older tags-v1 writers accepted more tags per resource. The current
    // write limit remains enforced by validated_provider_tags; read_index_text
    // bounds the total bytes accepted here.
    let mut tags_by_id = BTreeMap::new();
    for line in contents.lines() {
        let (id, encoded_tags) = line
            .split_once('\t')
            .ok_or_else(|| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        let id = u128::from_str_radix(id, 16)
            .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        let mut tags = Vec::new();
        if !encoded_tags.is_empty() {
            let mut seen_tags = BTreeSet::new();
            for encoded_tag in encoded_tags.split(',') {
                let value = String::from_utf8(hex_decode(encoded_tag)?)
                    .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
                let tag = crate::Tag::parse(&value)
                    .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
                let tag = tag.as_str().to_owned();
                if !seen_tags.insert(tag.clone()) {
                    return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
                }
                tags.push(tag);
            }
        }
        if tags_by_id.insert(ResourceId(id), tags).is_some() {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
    }
    Ok(tags_by_id)
}

fn load_trash_index(
    root: &FilesRootView<'_>,
    trash_exists: bool,
    report_recovery: bool,
) -> Result<Vec<StoredTrash>, FilesError> {
    let Some(contents) = read_index_text(root, &internal_path(INDEX_FILE))? else {
        return load_trash_orphans(root, trash_exists, Vec::new(), 0, report_recovery);
    };
    let mut dangling = 0;
    let mut items = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    for line in contents.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() != 6 {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        let id = u128::from_str_radix(fields[0], 16)
            .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        if !seen_ids.insert(ResourceId(id)) {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        let deleted_at = fields[1]
            .parse::<i64>()
            .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        let kind = decode_kind(fields[2])?;
        let size_bytes = if fields[3] == "-" {
            None
        } else {
            Some(
                fields[3]
                    .parse::<u64>()
                    .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?,
            )
        };
        let original = String::from_utf8(hex_decode(fields[4])?)
            .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        let original_location = Location::parse(&original)?;
        if original_location.is_root()
            || original_location
                .components()
                .next()
                .is_some_and(is_internal_component)
        {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        let trash_name = String::from_utf8(hex_decode(fields[5])?)
            .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        if !valid_trash_name(&trash_name) || !seen_names.insert(trash_name.clone()) {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        if !trash_exists {
            dangling += 1;
            continue;
        }
        let trash_path = internal_path(&format!("{TRASH_DIR}/{trash_name}"));
        let metadata = match root.metadata(&trash_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                dangling += 1;
                continue;
            }
            Err(error) => return Err(map_io_error(error)),
        };
        if !matches!(
            metadata.kind,
            FilesRootEntryKind::RegularFile | FilesRootEntryKind::Directory
        ) {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        items.push(StoredTrash {
            entry: TrashEntry {
                id: ResourceId(id),
                original_location,
                kind,
                size_bytes,
                deleted_at,
            },
            trash_name,
        });
    }
    load_trash_orphans(root, trash_exists, items, dangling, report_recovery)
}

fn load_trash_orphans(
    root: &FilesRootView<'_>,
    trash_exists: bool,
    mut items: Vec<StoredTrash>,
    dangling: usize,
    report_recovery: bool,
) -> Result<Vec<StoredTrash>, FilesError> {
    let indexed_count = items.len();
    if !trash_exists {
        if report_recovery {
            report_trash_recovery(0, dangling);
        }
        return Ok(items);
    }
    let entries = root.list(&internal_path(TRASH_DIR)).map_err(map_io_error)?;
    let names: BTreeSet<_> = items.iter().map(|item| item.trash_name.clone()).collect();
    let mut ids: BTreeSet<_> = items.iter().map(|item| item.entry.id).collect();
    for entry in entries {
        let name = entry.name.as_str();
        if !valid_trash_name(name) {
            continue;
        }
        if names.contains(name) {
            continue;
        }
        let kind = match entry.metadata.kind {
            FilesRootEntryKind::Directory => EntryKind::Folder,
            FilesRootEntryKind::RegularFile => EntryKind::File,
            _ => continue,
        };
        let id = resource_id(entry.metadata);
        if !ids.insert(id) {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        let original_location = Location::parse(name)?;
        items.push(StoredTrash {
            entry: TrashEntry {
                id,
                original_location,
                kind,
                size_bytes: (kind == EntryKind::File).then_some(entry.metadata.size_bytes),
                deleted_at: name
                    .split_once('-')
                    .and_then(|(_, timestamp)| timestamp.parse().ok())
                    .unwrap_or(0),
            },
            trash_name: name.to_owned(),
        });
    }
    if report_recovery {
        report_trash_recovery(items.len().saturating_sub(indexed_count), dangling);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_model::UserId;
    use nagi_profile_volume_notes_owner::{
        AppStorageKind, FilesRootEntry, FilesRootMetadata, ProfileFilesRoot, ProfileVolumeAppOwner,
        ProfileVolumeNotesOwnerStatus, USER_FILES_APP_GID, USER_FILES_APP_UID,
    };
    use rustix::fs::{fchown, statx, AtFlags, Gid, StatxFlags, Uid};
    use std::fs::{self, DirBuilder, File};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    const PROFILE: &str = "profile_files_owner_trash";
    const PRINCIPAL: &str = "principal_files_owner_trash";

    struct TestDataRoot(PathBuf);

    impl TestDataRoot {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "nagi-files-owner-trash-{}-{nonce}",
                std::process::id()
            ));
            DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .expect("create private Linux Data fixture");
            Self(path)
        }
    }

    impl Drop for TestDataRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Debug, Eq, PartialEq)]
    struct FileSnapshot {
        name: String,
        metadata: FilesRootMetadata,
        bytes: Vec<u8>,
    }

    #[derive(Debug, Eq, PartialEq)]
    struct TrashTreeSnapshot {
        internal_directory: FilesRootMetadata,
        trash_directory: FilesRootMetadata,
        internal_listing: Vec<FilesRootEntry>,
        trash_listing: Vec<FilesRootEntry>,
        index: Vec<u8>,
        trash_files: Vec<FileSnapshot>,
    }

    fn read_file(root: &FilesRootView<'_>, path: &Path) -> io::Result<Vec<u8>> {
        root.with_open_file(path, OFlags::RDONLY, Mode::empty(), |file| {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
    }

    fn trash_tree_snapshot(root: &FilesRootView<'_>) -> io::Result<TrashTreeSnapshot> {
        let internal_directory = root.metadata(Path::new(INTERNAL_DIR))?;
        let trash_directory = root.metadata(&internal_path(TRASH_DIR))?;
        let mut internal_listing = root.list(Path::new(INTERNAL_DIR))?;
        internal_listing.sort_by(|left, right| left.name.cmp(&right.name));
        let mut trash_listing = root.list(&internal_path(TRASH_DIR))?;
        trash_listing.sort_by(|left, right| left.name.cmp(&right.name));

        let index = read_file(root, &internal_path(INDEX_FILE))?;
        let mut trash_files = trash_listing
            .iter()
            .map(|entry| {
                let path = internal_path(&format!("{TRASH_DIR}/{}", entry.name));
                Ok(FileSnapshot {
                    name: entry.name.clone(),
                    metadata: entry.metadata,
                    bytes: read_file(root, &path)?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        trash_files.sort_by(|left, right| left.name.cmp(&right.name));

        Ok(TrashTreeSnapshot {
            internal_directory,
            trash_directory,
            internal_listing,
            trash_listing,
            index,
            trash_files,
        })
    }

    fn set_fixture_owner(path: &std::path::Path, mode: u32) {
        let descriptor = File::open(path).expect("open Files fixture entry for ownership");
        fchown(
            &descriptor,
            Some(Uid::from_raw(USER_FILES_APP_UID)),
            Some(Gid::from_raw(USER_FILES_APP_GID)),
        )
        .expect("set Files fixture UID/GID");
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .expect("set private Files fixture mode");
    }

    #[test]
    fn tag_index_rejects_content_above_read_limit() {
        let mut tags = BTreeMap::new();
        for index in 0..20_000 {
            tags.insert(ResourceId(index), vec!["a".repeat(32)]);
        }

        assert!(matches!(
            encode_tags_index(&tags)
                .map(|_| ())
                .map_err(|error| error.kind),
            Err(FilesErrorKind::ProviderFailure)
        ));
    }

    #[test]
    fn legacy_tags_index_above_the_current_write_limit_remains_readable() {
        let tags = (0..=crate::model::MAX_TAGS_PER_RESOURCE)
            .map(|index| format!("legacy-{index}"))
            .collect::<Vec<_>>();
        let encoded_tags = tags
            .iter()
            .map(|tag| hex_encode(tag.as_bytes()))
            .collect::<Vec<_>>()
            .join(",");
        let contents = format!("{:032x}\t{encoded_tags}\n", 1);

        let parsed = parse_tags_index(&contents).unwrap();
        assert_eq!(parsed.get(&ResourceId(1)), Some(&tags));
        assert_eq!(
            crate::model::validated_provider_tags(&tags)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidName
        );

        let duplicate = format!("{:032x}\t616c706861,616c706861\n", 2);
        assert_eq!(
            parse_tags_index(&duplicate).unwrap_err().kind,
            FilesErrorKind::CorruptMetadata
        );
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum FakeCopyKind {
        Directory,
        RegularFile,
    }

    #[derive(Default)]
    struct FakeCopyRoot {
        reject_durable_id: Cell<bool>,
        entries: RefCell<BTreeMap<PathBuf, FakeCopyKind>>,
    }

    impl FakeCopyRoot {
        fn insert(&self, path: &str, kind: FakeCopyKind) {
            self.entries.borrow_mut().insert(PathBuf::from(path), kind);
        }

        fn insert_deep_tree(&self, directories: usize) {
            let mut directory = String::from("source");
            self.insert(&directory, FakeCopyKind::Directory);
            for level in 0..directories {
                directory.push_str(&format!("/d{level}"));
                self.insert(&directory, FakeCopyKind::Directory);
            }
            self.insert(&format!("{directory}/leaf.txt"), FakeCopyKind::RegularFile);
        }

        fn contains(&self, path: &str) -> bool {
            self.entries.borrow().contains_key(Path::new(path))
        }

        fn metadata(kind: FakeCopyKind) -> FilesRootMetadata {
            FilesRootMetadata {
                kind: match kind {
                    FakeCopyKind::Directory => FilesRootEntryKind::Directory,
                    FakeCopyKind::RegularFile => FilesRootEntryKind::RegularFile,
                },
                device: 1,
                inode: 1,
                size_bytes: 0,
                mode: 0,
                uid: USER_FILES_APP_UID,
                gid: USER_FILES_APP_GID,
                created_at_seconds: None,
                modified_at_seconds: None,
            }
        }
    }

    impl OwnerCopyRoot for FakeCopyRoot {
        fn assign_durable_id(&self, path: &Path) -> io::Result<()> {
            let entries = self.entries.borrow();
            if !entries.contains_key(path) {
                return Err(io::ErrorKind::NotFound.into());
            }
            if self.reject_durable_id.get() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }

        fn create_directory(&self, path: &Path) -> io::Result<()> {
            let mut entries = self.entries.borrow_mut();
            if entries.contains_key(path) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            entries.insert(path.to_path_buf(), FakeCopyKind::Directory);
            Ok(())
        }

        fn visit_directory(
            &self,
            path: &Path,
            visitor: &mut dyn FnMut(FilesRootEntry) -> io::Result<()>,
        ) -> io::Result<()> {
            let entries = {
                let entries = self.entries.borrow();
                if entries.get(path) != Some(&FakeCopyKind::Directory) {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
                entries
                    .iter()
                    .filter_map(|(child, kind)| {
                        if child.parent() != Some(path) {
                            return None;
                        }
                        Some(FilesRootEntry {
                            name: child.file_name()?.to_str()?.to_owned(),
                            metadata: Self::metadata(*kind),
                        })
                    })
                    .collect::<Vec<_>>()
            };
            for entry in entries {
                visitor(entry)?;
            }
            Ok(())
        }

        fn copy_path(
            &self,
            source: &Path,
            destination: &Path,
            is_cancelled: &mut dyn FnMut() -> bool,
        ) -> io::Result<()> {
            if is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let mut entries = self.entries.borrow_mut();
            if entries.get(source) != Some(&FakeCopyKind::RegularFile) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            entries.insert(destination.to_path_buf(), FakeCopyKind::RegularFile);
            Ok(())
        }

        fn sync_directory(&self, path: &Path) -> io::Result<()> {
            if self.entries.borrow().get(path) == Some(&FakeCopyKind::Directory) {
                Ok(())
            } else {
                Err(io::ErrorKind::NotADirectory.into())
            }
        }

        fn remove_path(&self, path: &Path) -> io::Result<()> {
            self.entries
                .borrow_mut()
                .retain(|entry, _| !entry.starts_with(path));
            Ok(())
        }
    }

    #[test]
    fn owner_scoped_copy_cleans_new_destination_when_identity_assignment_fails() {
        let root = FakeCopyRoot::default();
        root.insert("source", FakeCopyKind::RegularFile);
        root.reject_durable_id.set(true);
        let result = copy_owner_scoped_path(
            &root,
            Path::new("source"),
            Path::new("copy"),
            FilesRootEntryKind::RegularFile,
            &CancellationToken::new(),
            &mut || Ok(()),
        );
        assert!(matches!(
            result,
            Err(OwnerCopyError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        assert!(root.contains("source"));
        assert!(!root.contains("copy"));
    }

    #[test]
    fn owner_scoped_copy_traverses_deep_trees_without_recursing() {
        let root = FakeCopyRoot::default();
        root.insert_deep_tree(160);
        let cancellation = CancellationToken::new();
        let mut check_active = || Ok(());

        copy_owner_scoped_path(
            &root,
            Path::new("source"),
            Path::new("copy"),
            FilesRootEntryKind::Directory,
            &cancellation,
            &mut check_active,
        )
        .expect("copy the deep tree");

        let mut leaf = String::from("copy");
        for level in 0..160 {
            leaf.push_str(&format!("/d{level}"));
        }
        leaf.push_str("/leaf.txt");
        assert!(root.contains(&leaf));
    }

    #[test]
    fn owner_scoped_copy_removes_a_partial_tree_when_the_owner_becomes_inactive() {
        let root = FakeCopyRoot::default();
        root.insert("source", FakeCopyKind::Directory);
        for name in ["a", "b", "c"] {
            root.insert(&format!("source/{name}.txt"), FakeCopyKind::RegularFile);
        }
        let cancellation = CancellationToken::new();
        let mut checks = 0;
        let mut check_active = || {
            checks += 1;
            if checks == 7 {
                Err(FilesError::new(FilesErrorKind::ProviderUnavailable))
            } else {
                Ok(())
            }
        };

        assert!(matches!(
            copy_owner_scoped_path(
                &root,
                Path::new("source"),
                Path::new("copy"),
                FilesRootEntryKind::Directory,
                &cancellation,
                &mut check_active,
            ),
            Err(OwnerCopyError::Activity(_))
        ));

        assert!(!root.contains("copy"));
        assert!(root.contains("source/a.txt"));
        assert!(root.contains("source/b.txt"));
        assert!(root.contains("source/c.txt"));
    }

    #[test]
    fn owner_scoped_trash_storage_requirement_covers_each_storage_state() {
        assert_eq!(
            trash_storage_requirement(false, false),
            TrashStorageRequirement::None
        );
        assert_eq!(
            trash_storage_requirement(true, false),
            TrashStorageRequirement::InternalDirectory
        );
        assert_eq!(
            trash_storage_requirement(true, true),
            TrashStorageRequirement::TrashDirectory
        );
        assert_eq!(
            trash_storage_requirement(false, true),
            TrashStorageRequirement::Inconsistent
        );
    }

    fn with_owner_scoped_root<R>(
        prepare: impl FnOnce(&Path, &FilesRootView<'_>) -> io::Result<()>,
        exercise: impl FnOnce(&ProfileFilesRoot) -> R,
    ) -> R {
        let data_directory = TestDataRoot::new();
        let data = File::open(&data_directory.0).expect("open Linux Data fixture");
        assert_eq!(
            data.metadata().unwrap().uid(),
            0,
            "run this fixture as root"
        );
        assert_eq!(data.metadata().unwrap().mode() & 0o777, 0o700);
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .expect("read the real Data fixture mount ID")
            .stx_mnt_id;

        let mut owner = ProfileVolumeAppOwner::pending_for(AppStorageKind::UserFiles);
        owner
            .attach_linux_profile(&data, mount_id, &[0x73; 32], UserId(73), PROFILE, PRINCIPAL)
            .expect("reserve the Files root through the C1 profile-volume owner");
        assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Verified);
        let files_root = owner
            .issue_files_root()
            .expect("issue owner-scoped Files root");
        files_root
            .validate_scope(PRINCIPAL, PROFILE, &data, mount_id)
            .expect("retain principal, profile, and actual mount binding");

        files_root
            .with_active_root(|root| prepare(&data_directory.0, &root))
            .expect("enter the active Files owner scope")
            .expect("prepare Files fixture");
        exercise(&files_root)
    }

    #[test]
    #[ignore = "requires the privileged Linux Files owner fixture"]
    fn owner_scoped_folder_creation_assigns_durable_id_before_read_permission() {
        use crate::owner_channel::{Kind, Reference, Reply, Request};
        use crate::CapabilityRight;

        let name = FileName::parse("new-folder").unwrap();
        let location = Location::root().join(&name);
        let fixture_root = RefCell::new(PathBuf::new());
        with_owner_scoped_root(
            |data, root| {
                fixture_root.replace(files_root_fixture_path(data));
                root.create_directory(Path::new("destination"))
            },
            |root| {
                let entry = with_files_service(
                    root,
                    owner_grants(&[crate::CapabilityRight::Create]),
                    |files| {
                        let (entry, _) = files
                            .create_folder(&Location::root(), &name, crate::Actor::User)
                            .unwrap();
                        assert_eq!(
                            files.observe_durable_resource(&location).unwrap_err().kind,
                            FilesErrorKind::PermissionDenied
                        );
                        entry
                    },
                );
                let folder = File::open(fixture_root.borrow().join(location.as_str())).unwrap();
                let mut record = [0; 17];
                let count =
                    rustix::fs::fgetxattr(&folder, "trusted.nagi.files.identity", &mut record[..])
                        .unwrap();
                assert_eq!(count, record.len());
                assert_eq!(record[0], 1);
                let expected = DurableResourceId(u128::from_be_bytes(record[1..].try_into().unwrap()));
                let renamed = Location::parse("renamed-folder").unwrap();
                let destination = Location::parse("destination").unwrap();
                let moved = destination.join(&FileName::parse("renamed-folder").unwrap());
                let resource_at = |location: &Location| Reference {
                    location: location.as_str().to_owned(),
                    id: entry.id.to_string(),
                };
                with_files_service(
                    root,
                    owner_grants(&[
                        CapabilityRight::Read,
                        CapabilityRight::Rename,
                        CapabilityRight::Move,
                        CapabilityRight::Create,
                    ]),
                    |files| {
                        let (observed, durable_id) =
                            files.observe_durable_resource(&location).unwrap();
                        assert_eq!(observed.id, entry.id);
                        assert_eq!(durable_id, expected);

                        let rename = Request::Rename {
                            resource: resource_at(&location),
                            name: "renamed-folder".into(),
                        };
                        let move_request = Request::Move {
                            resource: resource_at(&renamed),
                            destination: destination.as_str().to_owned(),
                            name: "renamed-folder".into(),
                        };
                        for request in [rename, move_request] {
                            assert!(matches!(
                                owner_channel_round_trip(files, request),
                                Reply::Changed { entry: changed }
                                    if changed.id == entry.id.to_string()
                                        && matches!(changed.kind, Kind::Folder)
                            ));
                        }
                    },
                );
                with_files_service(root, owner_grants(&[CapabilityRight::Read]), |files| {
                    let (observed, durable_id) = files.observe_durable_resource(&moved).unwrap();
                    assert_eq!(observed.id, entry.id);
                    assert_eq!(durable_id, expected);
                    for old in [&location, &renamed] {
                        assert_eq!(
                            files.metadata(old).unwrap_err().kind,
                            FilesErrorKind::NotFound,
                        );
                    }
                });
            },
        );
    }

    fn root_names(root: &FilesRootView<'_>) -> io::Result<Vec<String>> {
        let mut entries = root.list(Path::new("."))?;
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries.into_iter().map(|entry| entry.name).collect())
    }

    fn files_root_fixture_path(data_directory: &Path) -> PathBuf {
        data_directory
            .join("profile-files-v1")
            .join(PROFILE)
            .join("root")
    }

    fn with_files_service<R>(
        root: &ProfileFilesRoot,
        capabilities: crate::CapabilitySet,
        exercise: impl FnOnce(
            &mut crate::FilesService<OwnerScopedView<'_, '_>, crate::CapabilitySet>,
        ) -> R,
    ) -> R {
        let recovery_reported = Cell::new(false);
        root.with_active_root(|view| {
            let mut files = crate::FilesService::new(
                OwnerScopedView::new(view, &recovery_reported),
                capabilities,
            );
            exercise(&mut files)
        })
        .expect("enter the real Linux Files owner scope")
    }

    fn owner_grants(rights: &[crate::CapabilityRight]) -> crate::CapabilitySet {
        crate::CapabilitySet::from_grants(
            rights
                .iter()
                .copied()
                .map(|right| crate::CapabilityGrant::allow(Location::root(), right)),
        )
    }

    fn owner_channel_round_trip<P: FilesystemProvider, A: crate::CapabilityAuthorizer>(
        files: &mut crate::FilesService<P, A>,
        request: crate::owner_channel::Request,
    ) -> crate::owner_channel::Reply {
        use crate::owner_channel::{dispatch, encode_message, read_message, MAX_REPLY, MAX_REQUEST};

        let request = encode_message(&request, MAX_REQUEST).unwrap();
        let reply = dispatch(files, read_message(request.as_slice(), MAX_REQUEST).unwrap());
        let reply = encode_message(&reply, MAX_REPLY).unwrap();
        read_message(reply.as_slice(), MAX_REPLY).unwrap()
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_copy_and_duplicate_require_reconciliation_after_readback_failure() {
        use crate::owner_channel::{Reference, Reply, Request};
        use crate::CapabilityRight::{Create, Enumerate, Read};

        for duplicate in [false, true] {
            let copy_name = if duplicate { "report copy" } else { "copy" };
            with_owner_scoped_root(
                |_, root| {
                    root.create_directory(Path::new("report"))?;
                    root.create_file_new(Path::new("report/body.txt"), b"original")?;
                    Ok(())
                },
                |root| {
                    with_files_service(root, owner_grants(&[Enumerate, Read, Create]), |files| {
                        let source = files.metadata(&Location::parse("report").unwrap()).unwrap();
                        let resource = || Reference {
                            location: "report".into(),
                            id: source.id.to_string(),
                        };
                        let conflict = owner_channel_round_trip(
                            files,
                            Request::Copy {
                                resource: resource(),
                                destination: String::new(),
                                name: "report".into(),
                            },
                        );
                        assert!(matches!(conflict, Reply::Conflict));
                        let location = Location::parse(copy_name).unwrap();
                        assert_eq!(
                            files.metadata(&location).unwrap_err().kind,
                            FilesErrorKind::NotFound
                        );
                        // The copy's existence check uses the root directly.
                        // Fail only the service-facing metadata readback.
                        files.provider_mut().unreadable_metadata = Some(location);

                        let request = if duplicate {
                            Request::Duplicate {
                                resource: resource(),
                            }
                        } else {
                            Request::Copy {
                                resource: resource(),
                                destination: String::new(),
                                name: copy_name.into(),
                            }
                        };
                        let reply = owner_channel_round_trip(files, request);
                        assert!(matches!(reply, Reply::ReconciliationRequired), "{reply:?}");
                    });

                    with_files_service(root, owner_grants(&[Enumerate, Read]), |files| {
                        let entries = files.list(&Location::root()).unwrap();
                        assert_eq!(entries.len(), 2);
                        for directory in ["report", copy_name] {
                            let body = Location::parse(&format!("{directory}/body.txt")).unwrap();
                            let entry = files.metadata(&body).unwrap();
                            let reply = owner_channel_round_trip(
                                files,
                                Request::Read {
                                    resource: Reference {
                                        location: body.as_str().into(),
                                        id: entry.id.to_string(),
                                    },
                                },
                            );
                            assert!(
                                matches!(reply, Reply::Read { contents } if contents == b"original")
                            );
                        }
                    });
                },
            );
        }
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_duplicate_and_move_preserve_content_and_the_copy_identity() {
        use crate::owner_channel::{Reference, Reply, Request};
        use crate::{CapabilityRight, FilesSearchProvider};

        let original = Location::parse("report.txt").unwrap();
        let archive = Location::parse("archive").unwrap();
        let occupied = Location::parse("archive/report.txt").unwrap();
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new(archive.as_str()))?;
                root.create_file_new(Path::new(original.as_str()), b"original")?;
                root.create_file_new(Path::new(occupied.as_str()), b"keep destination")?;
                Ok(())
            },
            |root| {
                let (original_id, copy_id, copy_durable_id, old_copy_path, moved_path) = with_files_service(
                    root,
                    owner_grants(&[
                        CapabilityRight::Enumerate,
                        CapabilityRight::Read,
                        CapabilityRight::Create,
                        CapabilityRight::Move,
                    ]),
                    |files| {
                        let (source, original_durable_id) =
                            files.observe_durable_resource(&original).unwrap();
                        let Reply::Changed { entry: copy } = owner_channel_round_trip(
                            files,
                            Request::Duplicate {
                                resource: Reference {
                                    location: original.as_str().into(),
                                    id: source.id.to_string(),
                                },
                            },
                        ) else {
                            panic!("duplicate did not return the new Files entry");
                        };
                        assert_ne!(source.id.to_string(), copy.id);
                        let old_copy_path = Location::parse(&copy.name).unwrap();
                        let (copy_entry, copy_durable_id) =
                            files.observe_durable_resource(&old_copy_path).unwrap();
                        assert_eq!(copy_entry.id.to_string(), copy.id);
                        assert_ne!(copy_durable_id, original_durable_id);
                        assert!(matches!(
                            owner_channel_round_trip(
                                files,
                                Request::Move {
                                    resource: Reference {
                                        location: old_copy_path.as_str().into(),
                                        id: copy.id.clone(),
                                    },
                                    destination: archive.as_str().into(),
                                    name: original.file_name().unwrap().into(),
                                },
                            ),
                            Reply::Rejected
                        ));
                        assert_eq!(files.read_file(&occupied).unwrap(), b"keep destination");
                        assert_eq!(files.metadata(&old_copy_path).unwrap().id.to_string(), copy.id);
                        let Reply::Changed { entry: moved } = owner_channel_round_trip(
                            files,
                            Request::Move {
                                resource: Reference {
                                    location: old_copy_path.as_str().into(),
                                    id: copy.id.clone(),
                                },
                                destination: archive.as_str().into(),
                                name: copy.name.clone(),
                            },
                        ) else {
                            panic!("move did not return the moved Files entry");
                        };
                        assert_eq!(moved.id, copy.id);
                        assert_eq!(moved.parent, archive.as_str());
                        (
                            source.id,
                            copy.id,
                            copy_durable_id,
                            old_copy_path,
                            archive.join(&FileName::parse(&moved.name).unwrap()),
                        )
                    },
                );
                let read_grants =
                    owner_grants(&[CapabilityRight::Read, CapabilityRight::Enumerate]);
                with_files_service(root, read_grants, |reopened| {
                    assert_eq!(reopened.metadata(&original).unwrap().id, original_id);
                    let (moved_entry, moved_durable_id) =
                        reopened.observe_durable_resource(&moved_path).unwrap();
                    assert_eq!(moved_entry.id.to_string(), copy_id);
                    assert_eq!(moved_durable_id, copy_durable_id);
                    let matches = FilesSearchProvider::default()
                        .search(reopened, &archive, moved_path.file_name().unwrap(), 10)
                        .unwrap();
                    assert_eq!(matches.len(), 1);
                    assert_eq!(matches[0].location, moved_path);
                    assert_eq!(matches[0].resource_id.to_string(), copy_id);
                    assert!(matches!(
                        owner_channel_round_trip(
                            reopened,
                            Request::Read {
                                resource: Reference {
                                    location: moved_path.as_str().into(),
                                    id: copy_id,
                                },
                            },
                        ),
                        Reply::Read { contents } if contents == b"original"
                    ));
                    assert_eq!(reopened.read_file(&original).unwrap(), b"original");
                    assert_eq!(reopened.read_file(&occupied).unwrap(), b"keep destination");
                    assert_eq!(
                        reopened.metadata(&old_copy_path).unwrap_err().kind,
                        FilesErrorKind::NotFound
                    );
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_durable_search_does_not_substitute_a_same_name_replacement() {
        use crate::owner_channel::{dispatch_search, Reference, Reply, Request};
        use crate::{CapabilityRight, FilesSearchProvider};

        let name = Path::new("report.txt");
        let fixture_directory = RefCell::new(None);
        with_owner_scoped_root(
            |data, root| {
                *fixture_directory.borrow_mut() = Some(files_root_fixture_path(data));
                root.create_file_new(name, b"original")?;
                root.create_file_new(Path::new("standby"), b"replacement")?;
                root.create_directory(Path::new("private-folder"))?;
                root.create_file_new(Path::new("private-folder/other.txt"), b"unrelated")?;
                root.create_file_new(Path::new("other"), b"legacy exact match")?;
                Ok(())
            },
            |root| {
                let fixture_directory = fixture_directory.borrow();
                let fixture_directory = fixture_directory.as_ref().unwrap();
                let grants = owner_grants(&[CapabilityRight::Enumerate, CapabilityRight::Read]);
                with_files_service(root, grants, |files| {
                    let directory = Location::root();
                    let search = FilesSearchProvider::default();
                    let mut ranking_checks = 0;
                    let original = search
                        .search_cancellable(files, &directory, "report", 1, &mut || {
                            ranking_checks += 1;
                            Ok(())
                        })
                        .unwrap()
                        .pop()
                        .unwrap();

                    let assert_identity_unassigned = || {
                        let file = File::open(fixture_directory.join(name)).unwrap();
                        assert_eq!(
                            rustix::fs::fgetxattr(
                                &file,
                                "trusted.nagi.files.identity",
                                &mut [0u8; 32][..],
                            ),
                            Err(rustix::io::Errno::NODATA),
                        );
                    };
                    let mut cancelled_checks = 0;
                    assert_eq!(
                        search
                            .search_durable(files, &directory, "report", 1, &mut || {
                                cancelled_checks += 1;
                                if cancelled_checks == ranking_checks + 2 {
                                    return Err(FilesError::new(FilesErrorKind::Cancelled));
                                }
                                Ok(())
                            })
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::Cancelled,
                    );
                    assert_identity_unassigned();
                    assert!(search
                        .search_existing_ids(files, &directory, "report", 1, &mut || Ok(()))
                        .unwrap()
                        .is_empty());
                    assert_identity_unassigned();

                    let delivered = search
                        .search_durable(files, &directory, "report", 1, &mut || Ok(()))
                        .unwrap()
                        .pop()
                        .unwrap();
                    assert_eq!(
                        files
                            .resolve_durable_search_hit(&delivered.location, delivered.resource_id)
                            .unwrap()
                            .id,
                        original.resource_id,
                    );
                    assert_eq!(
                        search
                            .search_existing_ids(files, &directory, "report", 1, &mut || Ok(()))
                            .unwrap(),
                        [delivered.clone()],
                    );

                    let Reply::SearchResults { entries } =
                        dispatch_search(files, "report", &mut || Ok(()))
                    else {
                        panic!("the Files owner must return the current result");
                    };
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].name, "report.txt");
                    assert_eq!(
                        files.read_durable_file(&delivered.location, delivered.resource_id).unwrap(),
                        b"original"
                    );
                    let current_read = || Request::Read {
                        resource: Reference {
                            location: entries[0].name.clone(),
                            id: entries[0].id.clone(),
                        },
                    };
                    assert!(matches!(
                        owner_channel_round_trip(files, current_read()),
                        Reply::Read { contents } if contents == b"original"
                    ));

                    let mut checks = 0;
                    let found = search
                        .search_durable(files, &directory, "report", 1, &mut || {
                            checks += 1;
                            // The initial live check and the traversal have completed.
                            if checks == ranking_checks + 2 {
                                // The provider already holds the Profile owner lock.
                                // Model the second writer on the synthetic backing
                                // directory without reentering that lock.
                                let target = fixture_directory.join(name);
                                fs::rename(&target, fixture_directory.join("original")).unwrap();
                                fs::rename(fixture_directory.join("standby"), &target).unwrap();
                            }
                            Ok(())
                        })
                        .unwrap();
                    assert!(found.is_empty());
                    let replacement = files.metadata(&original.location).unwrap();
                    assert_ne!(replacement.id, original.resource_id);
                    assert_eq!(
                        files
                            .resolve_durable_search_hit(&delivered.location, delivered.resource_id)
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::Conflict,
                    );
                    assert_eq!(
                        files.read_durable_file(&delivered.location, delivered.resource_id)
                            .unwrap_err().kind,
                        FilesErrorKind::Conflict,
                    );
                    assert!(matches!(
                        owner_channel_round_trip(files, current_read()),
                        Reply::Rejected
                    ));
                    assert_identity_unassigned();
                    assert!(search
                        .search_existing_ids(files, &directory, "report", 1, &mut || Ok(()))
                        .unwrap()
                        .is_empty());
                    assert_identity_unassigned();
                    let fresh = search
                        .search_durable(files, &directory, "report", 1, &mut || Ok(()))
                        .unwrap();
                    assert_eq!(fresh.len(), 1);
                    assert_eq!(
                        files.verify_durable_resource(&original.location, fresh[0].resource_id)
                            .unwrap()
                            .id,
                        replacement.id
                    );
                    let Reply::SearchResults { entries } =
                        dispatch_search(files, "report", &mut || Ok(()))
                    else {
                        panic!("a fresh Files search must return the replacement");
                    };
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].id, replacement.id.to_string());
                    assert!(matches!(
                        owner_channel_round_trip(
                            files,
                            Request::Read {
                                resource: Reference {
                                    location: entries[0].name.clone(),
                                    id: entries[0].id.clone(),
                                },
                            },
                        ),
                        Reply::Read { contents } if contents == b"replacement"
                    ));

                    // Normal Files search can match a parent path. Home
                    // projects basenames and must not disclose the path via a hit.
                    let inventory = search
                        .search_durable(files, &directory, "private-folder", 10, &mut || Ok(()))
                        .unwrap();
                    assert!(inventory.iter().any(|row| row.title == "other.txt"));
                    let named_folder = search
                        .search_existing_ids(files, &directory, "private-folder", 10, &mut || Ok(()))
                        .unwrap();
                    assert_eq!(named_folder.len(), 1);
                    assert_eq!(named_folder[0].title, "private-folder");
                    assert_eq!(named_folder[0].kind, EntryKind::Folder);
                    assert_eq!(
                        search
                            .search_existing_ids(files, &directory, "other.txt", 10, &mut || Ok(()))
                            .unwrap().len(),
                        1,
                    );

                    // An unassigned exact-name match must not use the sole
                    // result slot ahead of an eligible partial-name match.
                    let visible = search
                        .search_existing_ids(files, &directory, "other", 1, &mut || Ok(()))
                        .unwrap();
                    assert_eq!(visible.len(), 1);
                    assert_eq!(visible[0].title, "other.txt");
                    let legacy = File::open(fixture_directory.join("other")).unwrap();
                    assert_eq!(
                        rustix::fs::fgetxattr(&legacy, "trusted.nagi.files.identity", &mut [0u8; 32][..]),
                        Err(rustix::io::Errno::NODATA),
                    );
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_home_folder_opens_only_the_verified_directory() {
        use crate::{CapabilityRight, FilesSearchProvider};

        let chosen = Location::parse("projects").unwrap();
        let backing = RefCell::new(None);
        with_owner_scoped_root(
            |data, root| {
                *backing.borrow_mut() = Some(files_root_fixture_path(data));
                root.create_directory(Path::new("projects"))?;
                root.create_file_new(Path::new("projects/original.txt"), b"kept")?;
                root.create_directory(Path::new("standby"))?;
                root.create_file_new(Path::new("standby/replacement.txt"), b"different")?;
                Ok(())
            },
            |root| {
                let grants = owner_grants(&[CapabilityRight::Enumerate, CapabilityRight::Read]);
                with_files_service(root, grants, |files| {
                    let search = FilesSearchProvider::default();
                    let id = search
                        .search_durable(files, &Location::root(), "projects", 1, &mut || Ok(()))
                        .unwrap()
                        .remove(0)
                        .resource_id;
                    let hits = search
                        .search_existing_ids(
                            files,
                            &Location::root(),
                            "projects",
                            1,
                            &mut || Ok(()),
                        )
                        .unwrap();
                    assert_eq!(hits[0].kind, EntryKind::Folder);
                    assert_eq!(hits[0].resource_id, id);
                    let page = files
                        .list_durable_directory(&chosen, id, || Ok(()))
                        .unwrap();
                    assert_eq!(page.entries.len(), 1);
                    assert_eq!(page.entries[0].name.as_str(), "original.txt");
                    assert!(!page.has_next);

                    let backing = backing.borrow();
                    let path = backing.as_ref().unwrap();
                    fs::rename(path.join("projects"), path.join("old-projects")).unwrap();
                    fs::rename(path.join("standby"), path.join("projects")).unwrap();
                    assert_eq!(
                        files
                            .list_durable_directory(&chosen, id, || Ok(()))
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::Conflict,
                    );
                    let visible = files.list(&chosen).unwrap();
                    assert_eq!(visible[0].name.as_str(), "replacement.txt");
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_home_folder_lists_both_directions_with_one_identity() {
        use crate::owner_channel::{dispatch_with_directory_identity, PageCursor, Reply, Request};
        use crate::{CapabilityRight, FilesSearchProvider, DIRECTORY_PAGE_SIZE};

        let chosen = Location::parse("projects").unwrap();
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new("projects"))?;
                for index in 0..=DIRECTORY_PAGE_SIZE {
                    root.create_file_new(Path::new(&format!("projects/entry-{index:03}")), b"")?;
                }
                Ok(())
            },
            |root| {
                let grants = owner_grants(&[CapabilityRight::Enumerate, CapabilityRight::Read]);
                with_files_service(root, grants, |files| {
                    let id = FilesSearchProvider::default()
                        .search_durable(files, &Location::root(), "projects", 1, &mut || Ok(()))
                        .unwrap()
                        .remove(0)
                        .resource_id;
                    let first = files
                        .list_durable_directory(&chosen, id, || Ok(()))
                        .unwrap();
                    assert_eq!(first.entries.len(), DIRECTORY_PAGE_SIZE);
                    assert!(first.has_next);

                    let mut list = |after, before| {
                        dispatch_with_directory_identity(
                            files,
                            Request::List {
                                directory: chosen.as_str().to_owned(),
                                trash: false,
                                after,
                                before,
                            },
                            Some((&chosen, id)),
                            &mut || Ok(()),
                        )
                    };
                    let tail = PageCursor::from_file_entry(first.entries.last().unwrap());
                    let Reply::Listed {
                        entries,
                        has_previous: true,
                        has_next: false,
                    } = list(Some(tail), None)
                    else {
                        panic!("expected the final page");
                    };
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].name, format!("entry-{DIRECTORY_PAGE_SIZE:03}"));

                    let final_entry = entries.into_iter().next().unwrap().into_file().unwrap();
                    let head = PageCursor::from_file_entry(&final_entry);
                    let Reply::Listed {
                        entries,
                        has_previous: false,
                        has_next: true,
                    } = list(None, Some(head))
                    else {
                        panic!("expected the original first page");
                    };
                    let restored: Vec<_> = entries
                        .into_iter()
                        .map(|entry| (entry.id, entry.name, entry.parent))
                        .collect();
                    let original: Vec<_> = first
                        .entries
                        .iter()
                        .map(|entry| {
                            (
                                entry.id.to_string(),
                                entry.name.to_string(),
                                entry.location.as_str().to_owned(),
                            )
                        })
                        .collect();
                    assert_eq!(restored, original);
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_search_filters_denied_matches_without_indexing_payload() {
        use crate::owner_channel::{Reference, Reply, Request};
        use crate::{CapabilityGrant, CapabilityRight, FilesSearchProvider};

        let visible = Location::parse("visible-report.txt").unwrap();
        let denied = Location::parse("private-report.txt").unwrap();
        let closed_folder = Location::parse("closed-folder").unwrap();
        let backing = RefCell::new(None);
        with_owner_scoped_root(
            |data, root| {
                *backing.borrow_mut() = Some(files_root_fixture_path(data));
                root.create_file_new(Path::new(visible.as_str()), b"unindexed body text")?;
                root.create_file_new(Path::new(denied.as_str()), b"denied read")?;
                root.create_directory(Path::new(closed_folder.as_str()))?;
                root.create_file_new(
                    Path::new("closed-folder/nested-report.txt"),
                    b"not found through the closed directory",
                )?;
                Ok(())
            },
            |root| {
                let mut grants = owner_grants(&[
                    CapabilityRight::Enumerate,
                    CapabilityRight::Read,
                    CapabilityRight::SetMetadata,
                ]);
                with_files_service(root, grants.clone(), |files| {
                    let search = FilesSearchProvider::default();
                    let backing = backing.borrow();
                    let backing = backing.as_ref().unwrap();
                    let unobserved_entries = [
                        visible.as_str(),
                        denied.as_str(),
                        closed_folder.as_str(),
                        "closed-folder/nested-report.txt",
                    ];
                    let assert_no_durable_ids = || {
                        let mut bytes = [0u8; 32];
                        for relative in unobserved_entries {
                            let file = File::open(backing.join(relative)).unwrap();
                            assert_eq!(
                                rustix::fs::fgetxattr(
                                    &file,
                                    "trusted.nagi.files.identity",
                                    &mut bytes[..],
                                ),
                                Err(rustix::io::Errno::NODATA),
                                "unexpected durable ID for {relative}"
                            );
                        }
                    };
                    assert_no_durable_ids();
                    assert_eq!(
                        search.capture_durable_index(files, 1, &mut || Ok(())).unwrap_err().kind,
                        FilesErrorKind::FileTooLarge
                    );
                    assert_no_durable_ids();

                    let captured = search
                        .capture_durable_index(files, 4, &mut || Ok(()))
                        .unwrap();
                    assert_eq!(captured.len(), 4);
                    let expected = files.observe_durable_resource(&visible).unwrap().1;
                    assert!(captured
                        .iter()
                        .any(|entry| entry.location == visible && entry.resource_id == expected));
                });
                grants.grant(CapabilityGrant::deny(denied.clone(), CapabilityRight::Read));
                let nested = Location::parse("closed-folder/nested-report.txt").unwrap();
                let nested_id = with_files_service(root, grants.clone(), |files| {
                    let nested_id = files.observe_durable_resource(&nested).unwrap().1;
                    let allowed = FilesSearchProvider::default()
                        .recheck_indexed_candidate(
                            files,
                            &nested,
                            nested_id,
                            "report",
                            &mut || Ok(()),
                        )
                        .unwrap()
                        .expect("the current permission exposes the indexed file");
                    assert_eq!(allowed.resource_id, nested_id);
                    assert_eq!(allowed.location, nested);
                    nested_id
                });
                grants.grant(CapabilityGrant::deny(
                    closed_folder.clone(),
                    CapabilityRight::Enumerate,
                ));
                with_files_service(root, grants, |files| {
                    let entry = files.metadata(&visible).unwrap();
                    let search = FilesSearchProvider::default();
                    assert_eq!(
                        search.capture_durable_index(files, 4, &mut || Ok(())).unwrap_err().kind,
                        FilesErrorKind::PermissionDenied
                    );
                    let found = search
                        .search(files, &Location::root(), "report", 1)
                        .unwrap();
                    assert_eq!(found.len(), 1);
                    assert_eq!(found[0].location, visible);
                    assert_eq!(found[0].resource_id, entry.id);
                    let durable = search
                        .search_durable(files, &Location::root(), "report", 10, &mut || Ok(()))
                        .unwrap();
                    assert_eq!(durable.len(), 1);
                    assert_eq!(durable[0].location, visible);
                    assert_eq!(
                        files.verify_durable_resource(&visible, durable[0].resource_id).unwrap().id,
                        entry.id
                    );
                    assert_eq!(
                        search
                            .recheck_indexed_candidate(
                                files,
                                &visible,
                                durable[0].resource_id,
                                "report",
                                &mut || Ok(()),
                            )
                            .unwrap(),
                        durable.first().cloned()
                    );
                    let indexed = search
                        .recheck_indexed_candidates(
                            files,
                            [(&nested, nested_id), (&visible, durable[0].resource_id)],
                            "report",
                            1,
                            &mut || Ok(()),
                        )
                        .unwrap();
                    assert_eq!(indexed, durable);
                    let cached = [(&visible, durable[0].resource_id)];
                    assert!(search
                        .recheck_indexed_candidates(files, cached, "新しいタグ", 1, &mut || Ok(()))
                        .unwrap()
                        .is_empty());
                    files
                        .set_tags(
                            &entry,
                            &[crate::Tag::parse("新しいタグ").unwrap()],
                            crate::Actor::User,
                        )
                        .unwrap();
                    assert_eq!(
                        search
                            .recheck_indexed_candidates(files, cached, "新しいタグ", 1, &mut || Ok(()))
                            .unwrap(),
                        durable,
                    );
                    assert_eq!(files.observe_durable_resource(&nested).unwrap().1, nested_id);
                    assert!(search
                        .recheck_indexed_candidate(
                            files,
                            &nested,
                            nested_id,
                            "report",
                            &mut || Ok(()),
                        )
                        .unwrap()
                        .is_none());
                    assert!(search
                        .recheck_indexed_candidate(
                            files,
                            &visible,
                            nested_id,
                            "report",
                            &mut || Ok(()),
                        )
                        .unwrap()
                        .is_none());
                    let hit = &found[0];
                    assert!(matches!(
                        owner_channel_round_trip(
                            files,
                            Request::Read {
                                resource: Reference {
                                    location: hit.location.as_str().into(),
                                    id: hit.resource_id.to_string(),
                                },
                            },
                        ),
                        Reply::Read { contents } if contents == b"unindexed body text"
                    ));
                    assert!(search
                        .search(files, &Location::root(), "private-report.txt", 10)
                        .unwrap()
                        .is_empty());
                    assert!(search
                        .search(files, &Location::root(), "nested-report.txt", 10)
                        .unwrap()
                        .is_empty());
                    assert!(search
                        .search(files, &Location::root(), "unindexed body text", 10)
                        .unwrap()
                        .is_empty());
                });
                let read_grants =
                    owner_grants(&[CapabilityRight::Read, CapabilityRight::Enumerate]);
                let nested = Location::parse("closed-folder/nested-report.txt").unwrap();
                let durable_id = with_files_service(root, read_grants.clone(), |reopened| {
                    let entry = reopened.metadata(&nested).unwrap();
                    let found = FilesSearchProvider::default()
                        .search(reopened, &closed_folder, "nested-report.txt", 10)
                        .unwrap();
                    assert_eq!(found.len(), 1);
                    assert_eq!(found[0].location, nested);
                    assert_eq!(found[0].resource_id, entry.id);
                    let (_, durable_id) = reopened.observe_durable_resource(&nested).unwrap();
                    assert_eq!(
                        reopened.resolve_durable_search_hit(&nested, durable_id).unwrap().id,
                        entry.id,
                    );
                    durable_id
                });
                let mut restricted = read_grants;
                restricted.grant(CapabilityGrant::deny(
                    closed_folder.clone(),
                    CapabilityRight::Enumerate,
                ));
                with_files_service(root, restricted, |reopened| {
                    // Read on the entry still succeeds; selecting a search
                    // result must also recheck permission on its parent.
                    reopened.verify_durable_resource(&nested, durable_id).unwrap();
                    assert_eq!(
                        reopened
                            .resolve_durable_search_hit(&nested, durable_id)
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::PermissionDenied,
                    );
                });

                let moved = Location::parse("moved-report.txt").unwrap();
                let original_id = root
                    .with_active_root(|view| {
                        let (_, id) = view.observe_durable_entry(Path::new(visible.as_str()))?;
                        view.rename_without_replacement(
                            Path::new(visible.as_str()),
                            Path::new(moved.as_str()),
                        )?;
                        view.create_file_new(Path::new(visible.as_str()), b"new report")?;
                        Ok::<_, io::Error>(DurableResourceId(id))
                    })
                    .unwrap()
                    .unwrap();
                let mut grants = owner_grants(&[CapabilityRight::Read, CapabilityRight::Enumerate]);
                grants.grant(CapabilityGrant::deny(denied.clone(), CapabilityRight::Read));
                grants.grant(CapabilityGrant::deny(
                    closed_folder.clone(),
                    CapabilityRight::Enumerate,
                ));
                with_files_service(root, grants, |reopened| {
                    let baseline = crate::owner_channel::dispatch_search(
                        reopened,
                        "report",
                        &mut || Ok(()),
                    );
                    let with_hints = crate::owner_channel::dispatch_search_with_index_hints(
                        reopened,
                        "report",
                        &|location| (location == &visible).then_some(original_id),
                        &mut || Ok(()),
                    );
                    let encode = |reply| {
                        crate::owner_channel::encode_message(reply, crate::owner_channel::MAX_REPLY)
                            .unwrap()
                    };
                    assert_eq!(encode(&with_hints), encode(&baseline));
                    let Reply::SearchResults { entries } = with_hints else {
                        panic!("live search should return the moved and newly created entries");
                    };
                    assert_eq!(
                        entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(),
                        [moved.as_str(), visible.as_str()]
                    );
                    assert_ne!(entries[0].id, entries[1].id);
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_confirmed_delete_records_irreversible_activity_without_a_checkpoint() {
        use crate::owner_channel::{Reply, Request};
        use crate::{
            ActivityEvent, ActivityOutcome, ActivitySink, Actor, CapabilityRight, CheckpointHook,
            CheckpointSnapshot, FilesService, HookStatus, Reversibility, WaybackCheckpointRequest,
        };
        use std::sync::{Arc, Mutex};

        struct Activity(Arc<Mutex<Vec<ActivityEvent>>>);
        impl ActivitySink for Activity {
            fn record(&mut self, event: &ActivityEvent) -> Result<(), String> {
                self.0.lock().unwrap().push(event.clone());
                Ok(())
            }
        }

        struct Snapshots(Arc<Mutex<Vec<CheckpointSnapshot>>>);
        impl CheckpointHook for Snapshots {
            fn checkpoint_before(
                &mut self,
                _: &WaybackCheckpointRequest,
            ) -> Result<String, String> {
                Err("expected the snapshot-aware callback".into())
            }

            fn checkpoint_before_with_snapshots(
                &mut self,
                _: &WaybackCheckpointRequest,
                snapshots: &[CheckpointSnapshot],
            ) -> Result<String, String> {
                self.0.lock().unwrap().extend_from_slice(snapshots);
                Ok("fixture-checkpoint".into())
            }
        }

        let removed = Location::parse("remove.txt").unwrap();
        let untouched = Location::parse("keep.txt").unwrap();
        let list_trash = || Request::List {
            directory: String::new(),
            trash: true,
            after: None,
            before: None,
        };
        with_owner_scoped_root(
            |_, root| {
                root.create_file_new(Path::new(removed.as_str()), b"before deletion")?;
                root.create_file_new(Path::new(untouched.as_str()), b"keep these bytes")?;
                Ok(())
            },
            |root| {
                let events = Arc::new(Mutex::new(Vec::new()));
                let snapshots = Arc::new(Mutex::new(Vec::new()));
                let recovery_reported = Cell::new(false);
                let (source_id, deleted) = root
                    .with_active_root(|view| {
                        let rights = owner_grants(&[
                            CapabilityRight::Enumerate,
                            CapabilityRight::Read,
                            CapabilityRight::Delete,
                            CapabilityRight::PermanentDelete,
                        ]);
                        let mut files = FilesService::new(
                            OwnerScopedView::new(view, &recovery_reported),
                            rights,
                        )
                        .with_activity_sink(Activity(events.clone()))
                        .with_checkpoint_hook(Snapshots(snapshots.clone()));
                        let original = files.metadata(&removed).unwrap();
                        assert_eq!(
                            files
                                .provider()
                                .read_file_for_resource(&untouched, original.id, 32)
                                .unwrap_err()
                                .kind,
                            FilesErrorKind::Conflict
                        );
                        let (trash, moved) = files.trash(&original, Actor::User).unwrap();
                        assert_eq!(
                            moved.checkpoint,
                            HookStatus::Created("fixture-checkpoint".into())
                        );
                        let challenge = files.request_permanent_delete(trash.id).unwrap();
                        assert_eq!(
                            files
                                .confirm_permanent_delete(challenge.clone(), Actor::App)
                                .unwrap_err()
                                .kind,
                            FilesErrorKind::PermissionRequired
                        );
                        assert!(matches!(
                            owner_channel_round_trip(&mut files, list_trash()),
                            Reply::TrashListed { entries }
                                if entries.len() == 1 && entries[0].id == trash.id.to_string()
                                    && entries[0].original == removed.as_str()
                        ));
                        let deleted = files
                            .confirm_permanent_delete(challenge.clone(), Actor::User)
                            .unwrap();
                        assert_eq!(
                            files
                                .confirm_permanent_delete(challenge, Actor::User)
                                .unwrap_err()
                                .kind,
                            FilesErrorKind::InvalidConfirmation
                        );
                        (original.id, deleted)
                    })
                    .unwrap();
                assert_eq!(deleted.checkpoint, HookStatus::NotApplicable);
                assert_eq!(deleted.reversibility, Reversibility::Irreversible);
                let events = events.lock().unwrap();
                let terminal: Vec<_> = events
                    .iter()
                    .filter(|event| {
                        event.transaction_id == deleted.transaction_id
                            && event.result == ActivityOutcome::Succeeded
                    })
                    .collect();
                assert_eq!(terminal.len(), 1);
                assert!(!terminal[0].reversible);
                let captured = snapshots.lock().unwrap();
                assert_eq!(captured.len(), 1);
                assert_eq!(captured[0].resource_id, source_id);
                assert_eq!(captured[0].contents, b"before deletion");
                with_files_service(root, owner_grants(&[CapabilityRight::Enumerate]), |files| {
                    assert!(matches!(
                        owner_channel_round_trip(files, list_trash()),
                        Reply::TrashListed { entries } if entries.is_empty()
                    ));
                });
                root.with_active_root(|view| {
                    assert!(view.list(&internal_path(TRASH_DIR)).unwrap().is_empty());
                    assert_eq!(
                        read_file(&view, Path::new(untouched.as_str())).unwrap(),
                        b"keep these bytes"
                    );
                })
                .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_restore_to_root_rechecks_the_fallback_destination() {
        use crate::owner_channel::{dispatch_search_with_index_hints, Reply};
        use crate::{Actor, CapabilityGrant, CapabilityRight, CapabilitySet};

        let original = Location::parse("missing/document.txt").unwrap();
        let fallback = Location::parse("document.txt").unwrap();
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new("missing"))?;
                root.create_file_new(Path::new(original.as_str()), b"document")?;
                Ok(())
            },
            |root| {
                let (id, durable_id) = with_files_service(
                    root,
                    owner_grants(&[
                        CapabilityRight::Enumerate,
                        CapabilityRight::Read,
                        CapabilityRight::Delete,
                    ]),
                    |files| {
                        let (entry, durable_id) =
                            files.observe_durable_resource(&original).unwrap();
                        let hint =
                            |location: &Location| (location == &original).then_some(durable_id);
                        assert!(matches!(
                            dispatch_search_with_index_hints(
                                files,
                                "document",
                                &hint,
                                &mut || Ok(()),
                            ),
                            Reply::SearchResults { entries }
                                if entries.len() == 1
                                    && entries[0].parent == "missing"
                                    && entries[0].id == entry.id.to_string()
                        ));
                        let trash = files.trash(&entry, Actor::User).unwrap().0;
                        assert!(matches!(
                            dispatch_search_with_index_hints(
                                files,
                                "document",
                                &hint,
                                &mut || Ok(()),
                            ),
                            Reply::SearchResults { entries } if entries.is_empty()
                        ));
                        (trash.id, durable_id)
                    },
                );
                root.with_active_root(|view| view.rmdir(Path::new("missing")))
                    .unwrap()
                    .unwrap();

                let original_only = CapabilitySet::from_grants([
                    CapabilityGrant::allow(original.clone(), CapabilityRight::Restore),
                    CapabilityGrant::deny(fallback.clone(), CapabilityRight::Restore),
                ]);
                with_files_service(root, original_only, |files| {
                    let error = files.restore(id, Actor::User).unwrap_err();
                    assert_eq!(error.kind, FilesErrorKind::PermissionDenied);
                    assert_eq!(error.location, Some(fallback.clone()));
                });

                with_files_service(
                    root,
                    owner_grants(&[
                        CapabilityRight::Enumerate,
                        CapabilityRight::Read,
                        CapabilityRight::Restore,
                    ]),
                    |reopened| {
                        assert_eq!(reopened.list_trash().unwrap()[0].id, id);
                        assert_eq!(
                            reopened.metadata(&fallback).unwrap_err().kind,
                            FilesErrorKind::NotFound
                        );
                        let (restored, _) = reopened.restore(id, Actor::User).unwrap();
                        assert_eq!(restored.child_location(), fallback);
                        assert_eq!(restored.id, id);
                        assert_eq!(
                            reopened
                                .verify_durable_resource(&fallback, durable_id)
                                .unwrap()
                                .id,
                            restored.id,
                        );
                        assert_eq!(
                            reopened.read_durable_file(&fallback, durable_id).unwrap(),
                            b"document",
                        );
                        assert!(reopened.list_trash().unwrap().is_empty());
                        // The stored hint still points at the original
                        // location. The live search must find the restored file.
                        assert!(matches!(
                            dispatch_search_with_index_hints(
                                reopened,
                                "document",
                                &|location| (location == &original).then_some(durable_id),
                                &mut || Ok(()),
                            ),
                            Reply::SearchResults { entries }
                                if entries.len() == 1
                                    && entries[0].parent.is_empty()
                                    && entries[0].id == restored.id.to_string()
                        ));
                    },
                );
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_restore_readback_failure_reports_partial_failure() {
        use crate::{Actor, CapabilityRight};

        let original = Location::parse("report.txt").unwrap();
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                root.create_directory(&internal_path(TRASH_DIR))?;
                root.create_file_new(Path::new(original.as_str()), b"body")?;
                Ok(())
            },
            |root| {
                with_files_service(
                    root,
                    owner_grants(&[
                        CapabilityRight::Enumerate,
                        CapabilityRight::Read,
                        CapabilityRight::Delete,
                        CapabilityRight::Restore,
                    ]),
                    |files| {
                        let entry = files.metadata(&original).unwrap();
                        let trash = files.trash(&entry, Actor::User).unwrap().0;
                        files.provider_mut().unreadable_metadata = Some(original.clone());

                        let error = files.restore(trash.id, Actor::User).unwrap_err();

                        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
                        assert_eq!(error.location, Some(original.clone()));
                        assert!(files.provider().list_trash().unwrap().is_empty());
                    },
                );
                root.with_active_root(|view| {
                    assert_eq!(
                        read_file(&view, Path::new(original.as_str())).unwrap(),
                        b"body"
                    );
                })
                .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_restore_conflict_preserves_the_replacement_and_trash_until_restore_as() {
        use crate::owner_channel::{Reply, Request};
        use crate::{Actor, CapabilityRight};

        let original = Location::parse("report.txt").unwrap();
        let recovered = Location::parse("recovered.txt").unwrap();
        let rights = owner_grants(&[
            CapabilityRight::Enumerate,
            CapabilityRight::Read,
            CapabilityRight::Delete,
            CapabilityRight::Restore,
        ]);
        let fixture_root = RefCell::new(PathBuf::new());
        with_owner_scoped_root(
            |data, root| {
                fixture_root.replace(files_root_fixture_path(data));
                root.create_file_new(Path::new(original.as_str()), b"original")?;
                Ok(())
            },
            |root| {
                let (id, original_durable_id) = with_files_service(root, rights.clone(), |files| {
                    let (entry, durable_id) = files.observe_durable_resource(&original).unwrap();
                    let trashed = files.trash(&entry, Actor::User).unwrap().0;
                    assert_eq!(
                        files.observe_durable_resource(&original).unwrap_err().kind,
                        FilesErrorKind::NotFound
                    );
                    (trashed.id, durable_id)
                });
                root.with_active_root(|view| {
                    view.create_file_new(Path::new(original.as_str()), b"replacement")
                })
                .unwrap()
                .unwrap();

                with_files_service(root, rights.clone(), |files| {
                    let reply = owner_channel_round_trip(
                        files,
                        Request::Restore {
                            trash_id: id.to_string(),
                            destination: None,
                            name: None,
                        },
                    );
                    assert!(matches!(
                        reply,
                        Reply::RestoreConflict { destination: Some(destination) }
                            if destination == original.as_str()
                    ));
                    assert_eq!(files.list_trash().unwrap()[0].id, id);
                    assert_eq!(files.read_file(&original).unwrap(), b"replacement");
                });

                with_files_service(root, rights, |reopened| {
                    let reply = owner_channel_round_trip(
                        reopened,
                        Request::Restore {
                            trash_id: id.to_string(),
                            destination: Some(String::new()),
                            name: Some("recovered.txt".into()),
                        },
                    );
                    assert!(matches!(reply, Reply::Changed { entry } if entry.id == id.to_string()));
                    assert_eq!(reopened.read_file(&original).unwrap(), b"replacement");
                    assert_eq!(reopened.read_file(&recovered).unwrap(), b"original");
                    let (restored, restored_durable_id) =
                        reopened.observe_durable_resource(&recovered).unwrap();
                    assert_eq!(restored.id, id);
                    assert_eq!(restored_durable_id, original_durable_id);
                    assert_eq!(
                        reopened
                            .verify_durable_resource(&recovered, original_durable_id)
                            .unwrap()
                            .id,
                        id
                    );
                    assert_eq!(
                        reopened
                            .verify_durable_resource(&original, original_durable_id)
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::Conflict
                    );
                    assert_eq!(
                        reopened.read_durable_file(&recovered, original_durable_id).unwrap(),
                        b"original"
                    );
                    assert_eq!(
                        reopened
                            .read_durable_file(&original, original_durable_id)
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::Conflict
                    );
                    let replacement =
                        File::open(fixture_root.borrow().join(original.as_str())).unwrap();
                    let mut record = [0; 17];
                    assert_eq!(
                        rustix::fs::fgetxattr(
                            &replacement,
                            "trusted.nagi.files.identity",
                            &mut record[..],
                        ),
                        Err(rustix::io::Errno::NODATA)
                    );
                    let (_, replacement_durable_id) =
                        reopened.observe_durable_resource(&original).unwrap();
                    assert_ne!(replacement_durable_id, original_durable_id);
                    assert!(reopened.list_trash().unwrap().is_empty());
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_permanent_delete_keeps_the_tags_of_a_file_linked_from_elsewhere() {
        with_owner_scoped_root(
            |data, root| {
                root.create_directory(Path::new("folder"))?;
                for file in ["linked.txt", "folder/a.txt", "single.txt"] {
                    root.create_file_new(Path::new(file), b"body")?;
                }
                let files = files_root_fixture_path(data);
                for (file, link) in [
                    ("linked.txt", "folder/linked.txt"),
                    // Both links of this one go with the folder.
                    ("folder/a.txt", "folder/b.txt"),
                    ("single.txt", "other.txt"),
                ] {
                    fs::hard_link(files.join(file), files.join(link))?;
                }
                Ok(())
            },
            |files_root| {
                let recovery_reported = Cell::new(false);
                let delete = |path: &str| {
                    files_root
                        .with_active_root(|root| {
                            let mut provider = OwnerScopedView::new(root, &recovery_reported);
                            let id = provider.trash(&Location::parse(path).unwrap()).unwrap().id;
                            provider
                                .permanently_delete_with_admission(id, &mut || Ok(()))
                                .unwrap();
                        })
                        .unwrap();
                };
                // What a new view reads back: every saved ID, and the tagged names.
                let tagged = |names: &[&str]| {
                    files_root
                        .with_active_root(|root| {
                            let provider = OwnerScopedView::new(root, &recovery_reported);
                            let ids: BTreeSet<_> = names
                                .iter()
                                .map(|name| {
                                    let location = Location::parse(name).unwrap();
                                    let entry = provider.metadata(&location).unwrap();
                                    assert_eq!(entry.tags, ["private"], "{name}");
                                    entry.id
                                })
                                .collect();
                            let saved = provider.load_state(false).unwrap().tags;
                            assert_eq!(saved.into_keys().collect::<BTreeSet<_>>(), ids);
                        })
                        .unwrap();
                };
                files_root
                    .with_active_root(|root| {
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        for path in ["linked.txt", "folder/a.txt", "single.txt"] {
                            let location = Location::parse(path).unwrap();
                            provider.set_tags(&location, &["private".into()]).unwrap();
                        }
                    })
                    .unwrap();

                delete("folder");
                tagged(&["linked.txt", "single.txt"]);
                delete("single.txt");
                tagged(&["linked.txt", "other.txt"]);
                // The last link takes the tags with it.
                delete("linked.txt");
                tagged(&["other.txt"]);
                delete("other.txt");
                tagged(&[]);
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_confirmed_recursive_delete_preserves_a_sibling_trash_entry() {
        use crate::{Actor, CapabilityRight};

        // CI runs the privileged tests by name, and this is the one on folders.
        owner_scoped_permanent_delete_keeps_the_tags_of_a_file_linked_from_elsewhere();

        let folder = Location::parse("folder").unwrap();
        let sibling = Location::parse("keep.txt").unwrap();
        let rights = owner_grants(&[
            CapabilityRight::Enumerate,
            CapabilityRight::Read,
            CapabilityRight::Delete,
            CapabilityRight::PermanentDelete,
            CapabilityRight::Restore,
            CapabilityRight::SetMetadata,
        ]);
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new("folder"))?;
                root.create_directory(Path::new("folder/nested"))?;
                root.create_file_new(Path::new("folder/nested/remove.txt"), b"remove")?;
                root.create_file_new(Path::new(sibling.as_str()), b"retain")?;
                Ok(())
            },
            |root| {
                let (folder_id, sibling_id) = with_files_service(root, rights.clone(), |files| {
                    let nested = Location::parse("folder/nested/remove.txt").unwrap();
                    for location in [&folder, &nested, &sibling] {
                        let entry = files.metadata(location).unwrap();
                        files
                            .set_tags(
                                &entry,
                                &[crate::Tag::parse("private").unwrap()],
                                Actor::User,
                            )
                            .unwrap();
                    }
                    let folder_entry = files.metadata(&folder).unwrap();
                    let sibling_entry = files.metadata(&sibling).unwrap();
                    let (folder_trash, _) = files.trash(&folder_entry, Actor::User).unwrap();
                    let (sibling_trash, _) = files.trash(&sibling_entry, Actor::User).unwrap();
                    let confirmation = files.request_permanent_delete(folder_trash.id).unwrap();
                    let mut calls = 0;
                    let revoked = files
                        .confirm_permanent_delete_with_check(
                            confirmation.clone(),
                            Actor::User,
                            || {
                                calls += 1;
                                Err(FilesError::new(FilesErrorKind::InvalidConfirmation))
                            },
                        )
                        .unwrap_err();
                    assert_eq!(revoked.kind, FilesErrorKind::InvalidConfirmation);
                    assert_eq!(calls, 1);
                    assert!(files.list_trash().unwrap().contains(&folder_trash));
                    assert_eq!(
                        files
                            .confirm_permanent_delete(confirmation, Actor::User)
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::InvalidConfirmation
                    );
                    (folder_trash.id, sibling_trash.id)
                });

                root.with_active_root(|view| {
                    let trash_dir = internal_path(TRASH_DIR);
                    let entries = view.list(&trash_dir).unwrap();
                    assert_eq!(entries.len(), 2);
                    let trashed_folder = entries
                        .iter()
                        .find(|entry| resource_id(entry.metadata) == folder_id)
                        .unwrap();
                    let child = trash_dir.join(&trashed_folder.name).join("nested/remove.txt");
                    assert_eq!(read_file(&view, &child).unwrap(), b"remove");
                })
                .unwrap();

                // Nothing is deleted while the tags cannot be saved.
                let blocker = internal_path(TEMP_TAG_INDEX_FILE);
                let saved_tags = root
                    .with_active_root(|view| {
                        view.create_directory(&blocker).unwrap();
                        read_file(&view, &internal_path(TAG_INDEX_FILE)).unwrap()
                    })
                    .unwrap();
                with_files_service(root, rights.clone(), |files| {
                    let confirmation = files.request_permanent_delete(folder_id).unwrap();
                    files
                        .confirm_permanent_delete(confirmation, Actor::User)
                        .unwrap_err();
                });
                root.with_active_root(|view| {
                    view.remove_path(&blocker).unwrap();
                    let trash_dir = internal_path(TRASH_DIR);
                    let entries = view.list(&trash_dir).unwrap();
                    let folder = entries
                        .iter()
                        .find(|entry| resource_id(entry.metadata) == folder_id)
                        .unwrap();
                    let child = trash_dir.join(&folder.name).join("nested/remove.txt");
                    assert_eq!(read_file(&view, &child).unwrap(), b"remove");
                    assert_eq!(
                        read_file(&view, &internal_path(TAG_INDEX_FILE)).unwrap(),
                        saved_tags
                    );
                })
                .unwrap();

                with_files_service(root, rights.clone(), |files| {
                    let confirmation = files.request_permanent_delete(folder_id).unwrap();
                    let mut calls = 0;
                    files
                        .confirm_permanent_delete_with_check(confirmation, Actor::User, || {
                            calls += 1;
                            Ok(())
                        })
                        .unwrap();
                    assert_eq!(calls, 1);
                });

                root.with_active_root(|view| {
                    let remaining = view.list(&internal_path(TRASH_DIR)).unwrap();
                    assert_eq!(remaining.len(), 1);
                    assert_eq!(resource_id(remaining[0].metadata), sibling_id);
                    // A new file may get any inode that the folder used.
                    let tags = read_file(&view, &internal_path(TAG_INDEX_FILE)).unwrap();
                    let tags = parse_tags_index(std::str::from_utf8(&tags).unwrap()).unwrap();
                    assert_eq!(tags.keys().copied().collect::<Vec<_>>(), [sibling_id]);
                })
                .unwrap();

                with_files_service(root, rights, |reopened| {
                    let remaining = reopened.list_trash().unwrap();
                    assert_eq!(remaining.len(), 1);
                    assert_eq!(remaining[0].id, sibling_id);
                    let (restored, _) = reopened.restore(sibling_id, Actor::User).unwrap();
                    assert_eq!(restored.child_location(), sibling);
                    assert_eq!(reopened.read_file(&sibling).unwrap(), b"retain");
                    assert!(reopened.list_trash().unwrap().is_empty());
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_reopen_requires_a_fresh_confirmation_before_permanent_delete() {
        // CI runs the privileged tests by name, and this is the one on reopening.
        owner_scoped_tags_survive_a_new_device_number_and_stay_editable();

        use crate::{Actor, CapabilityRight};

        let location = Location::parse("confirm.txt").unwrap();
        let rights = [
            CapabilityRight::Enumerate,
            CapabilityRight::Read,
            CapabilityRight::Delete,
            CapabilityRight::PermanentDelete,
        ];
        with_owner_scoped_root(
            |_, root| {
                root.create_file_new(Path::new(location.as_str()), b"pending confirmation")?;
                Ok(())
            },
            |root| {
                let (id, old_confirmation) =
                    with_files_service(root, owner_grants(&rights), |files| {
                        let entry = files.metadata(&location).unwrap();
                        let (trash, _) = files.trash(&entry, Actor::User).unwrap();
                        (trash.id, files.request_permanent_delete(trash.id).unwrap())
                    });
                with_files_service(root, owner_grants(&rights), |reopened| {
                    assert_eq!(
                        reopened
                            .confirm_permanent_delete(old_confirmation, Actor::User)
                            .unwrap_err()
                            .kind,
                        FilesErrorKind::InvalidConfirmation
                    );
                    let entries = reopened.list_trash().unwrap();
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].id, id);
                    let confirmation = reopened.request_permanent_delete(id).unwrap();
                    reopened
                        .confirm_permanent_delete(confirmation, Actor::User)
                        .unwrap();
                    assert!(reopened.list_trash().unwrap().is_empty());
                });
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_listing_keeps_kind_and_name_order_across_page_boundaries() {
        with_owner_scoped_root(
            |_, root| {
                for folder in ["Zulu", "alpha-folder"] {
                    root.create_directory(Path::new(folder))?;
                }
                for file in ["Été.txt", "beta.txt", "Alpha.txt"] {
                    root.create_file_new(Path::new(file), b"")?;
                }
                Ok(())
            },
            |root| {
                root.with_active_root(|view| {
                    let recovery_reported = Cell::new(false);
                    let provider = OwnerScopedView::new(view, &recovery_reported);
                    let directory = Location::root();
                    let full = provider.list(&directory).unwrap();
                    assert_eq!(
                        full.iter()
                            .map(|entry| entry.name.as_str())
                            .collect::<Vec<_>>(),
                        ["alpha-folder", "Zulu", "Alpha.txt", "beta.txt", "Été.txt"]
                    );
                    let first = provider
                        .list_page(&directory, None, ListingDirection::First, 2)
                        .unwrap();
                    assert!(first.has_next);
                    let cursor = ListingCursor::from_entry(first.entries.last().unwrap());
                    let rest = provider
                        .list_page(&directory, Some(&cursor), ListingDirection::After, 3)
                        .unwrap();
                    assert!(!rest.has_next);
                    assert_eq!(
                        first
                            .entries
                            .into_iter()
                            .chain(rest.entries)
                            .collect::<Vec<_>>(),
                        full
                    );
                })
                .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_tag_capacity_rejection_preserves_the_reopenable_index() {
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                root.create_file_new(Path::new("item"), b"body")?;
                let item_id = resource_id(root.metadata(Path::new("item"))?);
                let row_size =
                    encode_tags_index(&BTreeMap::from([(ResourceId(0), vec!["a".repeat(32)])]))
                        .unwrap()
                        .len();
                let mut tags = BTreeMap::new();
                for index in 0..(MAX_METADATA_INDEX_BYTES / row_size - 1) {
                    tags.insert(ResourceId(index as u128), vec!["a".repeat(32)]);
                }
                tags.insert(item_id, vec!["original".to_owned()]);
                let index = encode_tags_index(&tags).unwrap();
                root.create_file_new(&internal_path(TAG_INDEX_FILE), index.as_bytes())?;
                Ok(())
            },
            |files_root| {
                let item = Location::parse("item").unwrap();
                let recovery_reported = Cell::new(false);
                let initial = files_root
                    .with_active_root(|root| {
                        let initial = read_file(&root, &internal_path(TAG_INDEX_FILE)).unwrap();
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        assert_eq!(provider.metadata(&item).unwrap().tags, ["original"]);
                        let updated_tags = (0..20)
                            .map(|index| format!("new-tag-{index:02}"))
                            .collect::<Vec<_>>();
                        assert_eq!(
                            provider.set_tags(&item, &updated_tags).unwrap_err().kind,
                            FilesErrorKind::ProviderFailure
                        );
                        assert_eq!(provider.metadata(&item).unwrap().tags, ["original"]);
                        initial
                    })
                    .unwrap();
                files_root
                    .with_active_root(|root| {
                        assert_eq!(
                            read_file(&root, &internal_path(TAG_INDEX_FILE)).unwrap(),
                            initial
                        );
                        let provider = OwnerScopedView::new(root, &recovery_reported);
                        assert_eq!(provider.metadata(&item).unwrap().tags, ["original"]);
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_tags_survive_a_new_device_number_and_stay_editable() {
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                let mut saved = BTreeMap::new();
                for name in ["first", "second"] {
                    root.create_file_new(Path::new(name), b"body")?;
                    let id = resource_id(root.metadata(Path::new(name))?);
                    let earlier_boot = ResourceId(id.0 ^ (1 << 64));
                    saved.insert(earlier_boot, vec!["before".to_owned()]);
                }
                root.create_file_new(Path::new("unclear"), b"body")?;
                let index = encode_tags_index(&saved).unwrap();
                root.create_file_new(&internal_path(TAG_INDEX_FILE), index.as_bytes())?;
                Ok(())
            },
            |files_root| {
                let [first, second] =
                    ["first", "second"].map(|name| Location::parse(name).unwrap());
                let recovery_reported = Cell::new(false);
                // Rows of two earlier boots that differ: neither is chosen, editing
                // another file keeps both, and setting the tags or deleting the
                // file forgets both.
                for delete in [false, true] {
                    let unclear = Location::parse("unclear").unwrap();
                    let inode = files_root
                        .with_active_root(|root| {
                            let provider = OwnerScopedView::new(root, &recovery_reported);
                            let mut state = provider.load_state(false).unwrap();
                            let id = provider.metadata(&unclear).unwrap().id;
                            for (bit, tag) in [(65, "one"), (66, "two")] {
                                let earlier_boot = ResourceId(id.0 ^ (1 << bit));
                                state.tags.insert(earlier_boot, vec![tag.to_owned()]);
                            }
                            state.tags.remove(&id);
                            provider.persist_tags(&state).unwrap();
                            id.0 as u64
                        })
                        .unwrap();
                    let rows = |provider: &OwnerScopedView<'_, '_>| {
                        let tags = provider.load_state(false).unwrap().tags;
                        tags.keys().filter(|id| id.0 as u64 == inode).count()
                    };
                    files_root
                        .with_active_root(|root| {
                            let mut provider = OwnerScopedView::new(root, &recovery_reported);
                            assert!(provider.metadata(&unclear).unwrap().tags.is_empty());
                            provider.set_tags(&second, &["before".into()]).unwrap();
                            assert_eq!(rows(&provider), 2);
                            if delete {
                                let id = provider.trash(&unclear).unwrap().id;
                                provider
                                    .permanently_delete_with_admission(id, &mut || Ok(()))
                                    .unwrap();
                            } else {
                                provider.set_tags(&unclear, &[]).unwrap();
                            }
                            assert_eq!(rows(&provider), 0);
                        })
                        .unwrap();
                }
                files_root
                    .with_active_root(|root| {
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        assert_eq!(provider.metadata(&first).unwrap().tags, ["before"]);
                        assert_eq!(provider.metadata(&second).unwrap().tags, ["before"]);
                        provider.set_tags(&first, &[]).unwrap();
                    })
                    .unwrap();
                files_root
                    .with_active_root(|root| {
                        let provider = OwnerScopedView::new(root, &recovery_reported);
                        assert!(provider.metadata(&first).unwrap().tags.is_empty());
                        assert_eq!(provider.metadata(&second).unwrap().tags, ["before"]);
                    })
                    .unwrap();
                // Trash from an earlier boot keeps that boot's ID. Deleting it must
                // still forget its tag, or a new file with its inode would show it.
                let earlier_boot = files_root
                    .with_active_root(|root| {
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        let id = provider.trash(&second).unwrap().id;
                        let state = provider.load_state(false).unwrap();
                        let mut trash = state.trash.clone();
                        let earlier_boot = ResourceId(id.0 ^ (1 << 64));
                        trash[0].entry.id = earlier_boot;
                        provider.persist_index(&state, &trash).unwrap();
                        earlier_boot
                    })
                    .unwrap();
                // A view keeps the state it read, so the next boot needs a new one.
                files_root
                    .with_active_root(|root| {
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        assert_eq!(provider.list_trash().unwrap()[0].id, earlier_boot);
                        assert_eq!(provider.load_state(false).unwrap().tags.len(), 1);
                        provider
                            .permanently_delete_with_admission(earlier_boot, &mut || Ok(()))
                            .unwrap();
                        assert!(provider.load_state(false).unwrap().tags.is_empty());
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_trash_index_failure_leaves_original_in_place() {
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                root.create_directory(&internal_path(TRASH_DIR))?;
                root.create_directory(&internal_path(TEMP_INDEX_FILE))?;
                root.create_file_new(Path::new("item"), b"original")?;
                Ok(())
            },
            |files_root| {
                let location = Location::parse("item").unwrap();
                let recovery_reported = Cell::new(false);
                files_root
                    .with_active_root(|root| {
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        assert!(provider.trash(&location).is_err());
                    })
                    .unwrap();
                files_root
                    .with_active_root(|root| {
                        let provider = OwnerScopedView::new(root, &recovery_reported);
                        assert!(provider.list_trash().unwrap().is_empty());
                        assert_eq!(provider.read_file(&location, 16).unwrap(), b"original");
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_trash_reopens_after_move_with_original_location_and_id() {
        use super::super::save_crash_tests::INTERRUPT_AT;
        use std::panic::{catch_unwind, AssertUnwindSafe};

        const AFTER_MOVE: &str = "after owner-scoped trash move";
        with_owner_scoped_root(
            |_, root| {
                root.create_directory(Path::new("folder"))?;
                root.create_file_new(Path::new("folder/item"), b"original")?;
                Ok(())
            },
            |files_root| {
                let location = Location::parse("folder/item").unwrap();
                let recovery_reported = Cell::new(false);
                let original = files_root
                    .with_active_root(|root| {
                        let mut provider = OwnerScopedView::new(root, &recovery_reported);
                        let original = provider.metadata(&location).unwrap();
                        INTERRUPT_AT.with(|slot| slot.set(Some(AFTER_MOVE)));
                        let result = catch_unwind(AssertUnwindSafe(|| provider.trash(&location)));
                        assert!(result.is_err());
                        assert_eq!(INTERRUPT_AT.with(|slot| slot.replace(None)), None);
                        original
                    })
                    .unwrap();

                let recovery_reported = Cell::new(false);
                files_root
                    .with_active_root(|root| {
                        let mut reopened = OwnerScopedView::new(root, &recovery_reported);
                        let entries = reopened.list_trash().unwrap();
                        assert_eq!(entries.len(), 1);
                        assert_eq!(entries[0].original_location, location);
                        assert_eq!(entries[0].id, original.id);
                        assert_eq!(
                            reopened.restore(original.id).unwrap().child_location(),
                            location
                        );
                        assert_eq!(reopened.read_file(&location, 16).unwrap(), b"original");
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_list_trash_returns_empty_without_creating_storage_on_a_fresh_root() {
        let (listed, before, after) = with_owner_scoped_root(
            |_, _| Ok(()),
            |files_root| {
                let before = files_root
                    .with_active_root(|root| root_names(&root))
                    .expect("enter the active Files owner scope")
                    .expect("read the fresh Files root");
                let recovery_reported = Cell::new(false);
                let listed = files_root
                    .with_active_root(|root| {
                        OwnerScopedView::new(root, &recovery_reported).list_trash()
                    })
                    .expect("enter the active Files owner scope")
                    .expect("list an unused trash");
                let after = files_root
                    .with_active_root(|root| root_names(&root))
                    .expect("enter the active Files owner scope")
                    .expect("read the Files root after listing trash");
                (listed, before, after)
            },
        );

        assert!(listed.is_empty());
        assert_eq!(after, before);
        assert!(after.iter().all(|name| name != INTERNAL_DIR));
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_list_trash_returns_empty_when_only_the_internal_directory_exists() {
        let (listed, before, after) = with_owner_scoped_root(
            |data_directory, root| {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                set_fixture_owner(
                    &files_root_fixture_path(data_directory).join(INTERNAL_DIR),
                    0o700,
                );
                Ok(())
            },
            |files_root| {
                let before = files_root
                    .with_active_root(|root| root_names(&root))
                    .expect("enter the active Files owner scope")
                    .expect("read the Files root before listing trash");
                let recovery_reported = Cell::new(false);
                let listed = files_root
                    .with_active_root(|root| {
                        OwnerScopedView::new(root, &recovery_reported).list_trash()
                    })
                    .expect("enter the active Files owner scope")
                    .expect("list trash before the trash directory exists");
                let after = files_root
                    .with_active_root(|root| root_names(&root))
                    .expect("enter the active Files owner scope")
                    .expect("read the Files root after listing trash");
                (listed, before, after)
            },
        );

        assert!(listed.is_empty());
        assert_eq!(after, before);
        assert!(after.iter().all(|name| name != TRASH_DIR));
    }

    #[test]
    #[ignore = "requires root to create a Linux C1 Files owner fixture"]
    fn owner_scoped_list_trash_rejects_internal_and_trash_non_directories() {
        let internal_error = with_owner_scoped_root(
            |data_directory, root| {
                root.create_file_new(Path::new(INTERNAL_DIR), b"not a directory")?;
                set_fixture_owner(
                    &files_root_fixture_path(data_directory).join(INTERNAL_DIR),
                    0o600,
                );
                Ok(())
            },
            |files_root| {
                let recovery_reported = Cell::new(false);
                files_root
                    .with_active_root(|root| {
                        OwnerScopedView::new(root, &recovery_reported).list_trash()
                    })
                    .expect("enter the active Files owner scope")
                    .expect_err("reject a non-directory internal storage entry")
                    .kind
            },
        );
        assert_eq!(internal_error, FilesErrorKind::SandboxEscape);

        let trash_error = with_owner_scoped_root(
            |data_directory, root| {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                root.create_file_new(&internal_path(TRASH_DIR), b"not a directory")?;
                let root_path = files_root_fixture_path(data_directory);
                set_fixture_owner(&root_path.join(INTERNAL_DIR), 0o700);
                set_fixture_owner(&root_path.join(INTERNAL_DIR).join(TRASH_DIR), 0o600);
                Ok(())
            },
            |files_root| {
                let recovery_reported = Cell::new(false);
                files_root
                    .with_active_root(|root| {
                        OwnerScopedView::new(root, &recovery_reported).list_trash()
                    })
                    .expect("enter the active Files owner scope")
                    .expect_err("reject a non-directory trash storage entry")
                    .kind
            },
        );
        assert_eq!(trash_error, FilesErrorKind::SandboxEscape);
    }

    #[test]
    #[ignore = "requires root to verify the fixture mount ID and Files UID/GID"]
    fn owner_scoped_list_trash_recovers_orphans_and_skips_dangling_index_without_persisted_changes()
    {
        let data_directory = TestDataRoot::new();
        let data = File::open(&data_directory.0).expect("open Linux Data fixture");
        assert_eq!(
            data.metadata().unwrap().uid(),
            0,
            "run this fixture as root"
        );
        assert_eq!(data.metadata().unwrap().mode() & 0o777, 0o700);
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .expect("read the real Data fixture mount ID")
            .stx_mnt_id;

        let mut owner = ProfileVolumeAppOwner::pending_for(AppStorageKind::UserFiles);
        owner
            .attach_linux_profile(&data, mount_id, &[0x73; 32], UserId(73), PROFILE, PRINCIPAL)
            .expect("reserve the Files root through the C1 profile-volume owner");
        assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Verified);
        let files_root = owner
            .issue_files_root()
            .expect("issue owner-scoped Files root");
        files_root
            .validate_scope(PRINCIPAL, PROFILE, &data, mount_id)
            .expect("retain principal, profile, and actual mount binding");

        let root_metadata = files_root
            .with_active_root(|root| {
                root.with_open_dir(Path::new("."), |directory| directory.metadata())
            })
            .expect("enter the active Files owner scope")
            .expect("inspect the scoped Files root");
        assert_eq!(root_metadata.uid, USER_FILES_APP_UID);
        assert_eq!(root_metadata.gid, USER_FILES_APP_GID);
        assert_eq!(root_metadata.mode & 0o777, 0o700);

        let indexed_name = "1700000000-1";
        let orphan_name = "1700000000-2";
        let dangling_name = "1700000000-3";
        let indexed_bytes = b"indexed trash payload";
        let orphan_bytes = b"orphan trash payload";
        let dangling_id = ResourceId(0xdead_beef);

        let (indexed_id, orphan_id) = files_root
            .with_active_root(|root| -> io::Result<_> {
                root.create_directory(Path::new(INTERNAL_DIR))?;
                root.create_directory(&internal_path(TRASH_DIR))?;
                let indexed_metadata = root.create_file_new(
                    &internal_path(&format!("{TRASH_DIR}/{indexed_name}")),
                    indexed_bytes,
                )?;
                let orphan_metadata = root.create_file_new(
                    &internal_path(&format!("{TRASH_DIR}/{orphan_name}")),
                    orphan_bytes,
                )?;
                let indexed_id = resource_id(indexed_metadata);
                let orphan_id = resource_id(orphan_metadata);
                let index = format!(
                    "{}\t1700000000\tf\t{}\t{}\t{}\n{}\t1700000001\tf\t-\t{}\t{}\n",
                    indexed_id,
                    indexed_metadata.size_bytes,
                    hex_encode(b"indexed.txt"),
                    hex_encode(indexed_name.as_bytes()),
                    dangling_id,
                    hex_encode(b"dangling.txt"),
                    hex_encode(dangling_name.as_bytes()),
                );
                root.create_file_new(&internal_path(INDEX_FILE), index.as_bytes())?;
                Ok((indexed_id, orphan_id))
            })
            .expect("enter the active Files owner scope")
            .expect("prepare indexed, orphan, and dangling trash records");

        // Test setup runs as boot owner. Make the internal tree match the
        // Files process identity before exercising the read-only operation.
        let files_path = data_directory
            .0
            .join("profile-files-v1")
            .join(PROFILE)
            .join("root");
        set_fixture_owner(&files_path.join(INTERNAL_DIR), 0o700);
        set_fixture_owner(&files_path.join(INTERNAL_DIR).join(TRASH_DIR), 0o700);
        set_fixture_owner(&files_path.join(INTERNAL_DIR).join(INDEX_FILE), 0o600);
        set_fixture_owner(
            &files_path
                .join(INTERNAL_DIR)
                .join(TRASH_DIR)
                .join(indexed_name),
            0o600,
        );
        set_fixture_owner(
            &files_path
                .join(INTERNAL_DIR)
                .join(TRASH_DIR)
                .join(orphan_name),
            0o600,
        );
        let before = files_root
            .with_active_root(|root| trash_tree_snapshot(&root))
            .expect("enter the active Files owner scope")
            .expect("snapshot Files-UID fixture before listing");
        assert_eq!(before.internal_directory.uid, USER_FILES_APP_UID);
        assert_eq!(before.internal_directory.gid, USER_FILES_APP_GID);
        assert_eq!(before.trash_directory.uid, USER_FILES_APP_UID);
        assert_eq!(before.trash_directory.gid, USER_FILES_APP_GID);
        assert!(before
            .internal_listing
            .iter()
            .all(|entry| entry.metadata.uid == USER_FILES_APP_UID
                && entry.metadata.gid == USER_FILES_APP_GID));
        assert!(before
            .trash_listing
            .iter()
            .all(|entry| entry.metadata.uid == USER_FILES_APP_UID
                && entry.metadata.gid == USER_FILES_APP_GID));

        let recovery_reported = Cell::new(false);
        let listed = files_root
            .with_active_root(|root| {
                let provider = OwnerScopedView::new(root, &recovery_reported);
                provider.list_trash()
            })
            .expect("enter the active Files owner scope")
            .expect("read the owner-scoped trash list");
        assert_eq!(listed.len(), 2);
        let indexed = listed.iter().find(|entry| entry.id == indexed_id).unwrap();
        assert_eq!(
            indexed.original_location,
            Location::parse("indexed.txt").unwrap()
        );
        assert_eq!(indexed.kind, EntryKind::File);
        assert_eq!(indexed.size_bytes, Some(indexed_bytes.len() as u64));
        let orphan = listed.iter().find(|entry| entry.id == orphan_id).unwrap();
        assert_eq!(
            orphan.original_location,
            Location::parse(orphan_name).unwrap()
        );
        assert_eq!(orphan.kind, EntryKind::File);
        assert_eq!(orphan.size_bytes, Some(orphan_bytes.len() as u64));
        assert!(listed.iter().all(|entry| entry.id != dangling_id));

        let after = files_root
            .with_active_root(|root| trash_tree_snapshot(&root))
            .expect("enter the active Files owner scope")
            .expect("read back persisted trash tree");
        assert_eq!(
            after, before,
            "listing trash must not write or rewrite storage"
        );

        drop(files_root);
        drop(owner);
        drop(data);
        drop(data_directory);
    }
}
