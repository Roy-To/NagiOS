use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(not(target_os = "linux"))]
use cap_std::fs::OpenOptions;
use cap_std::fs::{Dir, File as CapFile, MetadataExt};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as StdMetadataExt;

use crate::{
    CancellationToken, EntryAvailability, EntryKind, FileEntry, FileName, FilesError,
    FilesErrorKind, FilesystemProvider, Location, ProviderAvailability, ResourceId, TrashEntry,
};

#[cfg(target_os = "linux")]
mod owner_scoped;
#[cfg(target_os = "linux")]
pub use owner_scoped::{
    BorrowedFilesRootScope, C1SessionBoundFilesRootScope, OwnerScopedSandboxProvider,
};

const INTERNAL_DIR: &str = ".nagi-files";
const TRASH_DIR: &str = "trash";
const INDEX_FILE: &str = "trash-index-v1";
const TEMP_INDEX_FILE: &str = "trash-index-v1.tmp";
const TAG_INDEX_FILE: &str = "tags-v1";
const TEMP_TAG_INDEX_FILE: &str = "tags-v1.tmp";
const MAX_METADATA_INDEX_BYTES: usize = 1024 * 1024;
// Older Sandbox writers had no index limit. Keep a bounded read-only path
// for those indexes without letting them replace any committed metadata.
const MAX_LEGACY_INDEX_BYTES: usize = 8 * MAX_METADATA_INDEX_BYTES;

#[derive(Clone, Copy, Eq, PartialEq)]
enum IndexMode {
    Writable,
    LegacyReadOnly,
    OverRecoveryLimit,
}

impl IndexMode {
    fn require_writable(self) -> Result<(), FilesError> {
        if self != Self::Writable {
            return Err(FilesError::new(FilesErrorKind::ReadOnly));
        }
        Ok(())
    }
}

enum IndexText {
    Missing,
    Present(String),
    OverRecoveryLimit,
}

fn index_mode(contents: &str) -> IndexMode {
    if contents.len() > MAX_METADATA_INDEX_BYTES {
        IndexMode::LegacyReadOnly
    } else {
        IndexMode::Writable
    }
}

struct CopyActivity<'a> {
    cancellation: &'a CancellationToken,
    check_active: &'a mut dyn FnMut() -> Result<(), FilesError>,
}

impl CopyActivity<'_> {
    fn poll(&mut self) -> Result<(), FilesError> {
        if self.cancellation.is_cancelled() {
            return Err(FilesError::new(FilesErrorKind::Cancelled));
        }
        (self.check_active)()
    }
}

#[derive(Clone)]
struct StoredTrash {
    entry: TrashEntry,
    trash_name: String,
}

fn next_trash_id(items: &[StoredTrash]) -> u64 {
    items
        .iter()
        .filter_map(|item| item.trash_name.split_once('-')?.0.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        .wrapping_add(1)
}

/// A cap-std FilesystemProvider with a host-preview path constructor and a
/// directory-FD entry point for a Data-issued profile root. It rejects
/// symlinks in traversed paths and refuses mount crossings. It does not supply
/// C1 authentication, Files grants, or persistent logical ResourceIds.
pub struct SandboxProvider {
    // Only the explicit-path preview constructor retains a display path. An
    // authorized-root provider is anchored solely by its owned directory FD.
    root_path: Option<PathBuf>,
    root_dir: Dir,
    internal_dir: Option<Dir>,
    trash_dir: Option<Dir>,
    root_device: Option<u64>,
    root_mount_id: Option<u64>,
    trash: Vec<StoredTrash>,
    trash_mode: IndexMode,
    next_trash_id: u64,
    tags: BTreeMap<ResourceId, Vec<String>>,
    tags_mode: IndexMode,
}

impl SandboxProvider {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, FilesError> {
        let requested_root = root.as_ref();
        let requested_metadata = fs::symlink_metadata(requested_root).map_err(map_io_error)?;
        if requested_metadata.file_type().is_symlink() || !requested_metadata.is_dir() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        let root = fs::canonicalize(requested_root).map_err(map_io_error)?;
        let root_metadata = fs::symlink_metadata(&root).map_err(map_io_error)?;
        if root_metadata.file_type().is_symlink() || !root_metadata.is_dir() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        let root_dir =
            Dir::open_ambient_dir(&root, cap_std::ambient_authority()).map_err(map_io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as StdMetadataExt;

            let opened_root_metadata = root_dir.dir_metadata().map_err(map_io_error)?;
            if opened_root_metadata.dev() != root_metadata.dev()
                || opened_root_metadata.ino() != root_metadata.ino()
            {
                return Err(FilesError::new(FilesErrorKind::Conflict));
            }
        }
        Self::from_root_dir(root_dir, Some(root))
    }

    /// Adopts a directory FD already issued for one authenticated User/Profile
    /// Files root. The caller must supply exactly that private root, opened by
    /// the Data owner without following a root symlink and with no group/other
    /// permission bits. This provider does not create a C1 session or Files
    /// grants; callers must still route each effect through the C1 live-session
    /// gate and a per-operation `CapabilityAuthorizer`. The FD is made
    /// close-on-exec before it is retained. The provider never resolves or
    /// records a host path for it.
    ///
    /// This cap-std adapter uses inode-based `ResourceId`s on Unix. Those IDs
    /// are useful for operations within the opened filesystem but are not
    /// stable logical IDs across reboot or inode reuse.
    #[cfg(unix)]
    pub fn from_authorized_root(root: File) -> Result<Self, FilesError> {
        ensure_close_on_exec(&root)?;
        let metadata = root.metadata().map_err(map_io_error)?;
        if !metadata.is_dir() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        if metadata.mode() & 0o077 != 0 {
            return Err(FilesError::new(FilesErrorKind::PermissionDenied));
        }
        Self::from_root_dir(Dir::from_std_file(root), None)
    }

    pub fn sandbox_root(&self) -> Option<&Path> {
        self.root_path.as_deref()
    }

    fn resource_id(&self, relative_path: &Path, metadata: &cap_std::fs::Metadata) -> ResourceId {
        let resource_path = self.root_path.as_ref().map_or_else(
            || relative_path.to_path_buf(),
            |root| root.join(relative_path),
        );
        resource_id(&resource_path, metadata)
    }

    fn read_file_with_expected_resource(
        &self,
        location: &Location,
        expected: Option<ResourceId>,
        max_bytes: usize,
    ) -> Result<Vec<u8>, FilesError> {
        let (parent, name) = self.public_parent(location)?;
        let metadata = parent.symlink_metadata(&name).map_err(map_io_error)?;
        let relative = Path::new(location.as_str());
        let listed_id = self.resource_id(relative, &metadata);
        if expected.is_some_and(|id| id != listed_id) {
            return Err(FilesError::new(FilesErrorKind::Conflict).at(location.clone()));
        }
        if metadata.file_type().is_symlink() {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(location.clone()));
        }
        self.ensure_path_mount(&parent, &name, &metadata)?;
        if !metadata.is_file() {
            return Err(FilesError::new(FilesErrorKind::IsDirectory).at(location.clone()));
        }
        if metadata.len() > max_bytes as u64 {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
        }
        let file = open_read_file(&parent, &name).map_err(|error| error.at(location.clone()))?;
        let opened = file.metadata().map_err(map_io_error)?;
        self.ensure_file_mount(&file)?;
        if !opened.is_file()
            || self.resource_id(relative, &opened) != listed_id
            || (expected.is_some() && !same_file_identity(&opened, &metadata))
        {
            return Err(FilesError::new(FilesErrorKind::Conflict).at(location.clone()));
        }
        let mut contents = Vec::new();
        file.take(max_bytes.saturating_add(1) as u64)
            .read_to_end(&mut contents)
            .map_err(map_io_error)?;
        if contents.len() > max_bytes {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
        }
        Ok(contents)
    }

    fn ensure_path_mount(
        &self,
        parent: &Dir,
        name: &str,
        metadata: &cap_std::fs::Metadata,
    ) -> Result<(), FilesError> {
        ensure_mount_path(self.root_device, self.root_mount_id, parent, name, metadata)
    }

    fn ensure_dir_mount(&self, directory: &Dir) -> Result<(), FilesError> {
        ensure_mount_handle(self.root_device, self.root_mount_id, directory)
    }

    fn ensure_file_mount(&self, file: &cap_std::fs::File) -> Result<(), FilesError> {
        let metadata = file.metadata().map_err(map_io_error)?;
        ensure_mount_metadata(self.root_device, &metadata)?;
        #[cfg(target_os = "linux")]
        if Some(linux_mount_id_for_handle(file)?) != self.root_mount_id {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
        Ok(())
    }

    fn validate_tree_mounts(&self, parent: &Dir, name: &str) -> Result<(), FilesError> {
        let metadata = parent.symlink_metadata(name).map_err(map_io_error)?;
        self.ensure_path_mount(parent, name, &metadata)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Ok(());
        }
        let directory = open_directory_relative(parent, name)?;
        self.ensure_dir_mount(&directory)?;
        for entry in directory.entries().map_err(map_io_error)? {
            let entry = entry.map_err(map_io_error)?;
            let child_name = entry
                .file_name()
                .into_string()
                .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
            self.validate_tree_mounts(&directory, &child_name)?;
        }
        Ok(())
    }

    fn remove_tree(&self, parent: &Dir, name: &str) -> Result<(), FilesError> {
        struct RemoveDirectory {
            directory: Dir,
            children: Vec<String>,
            next: usize,
        }

        let mut removed = false;
        let result = (|| -> Result<(), FilesError> {
            let metadata = match parent.symlink_metadata(name) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(map_io_error(error)),
            };
            self.ensure_path_mount(parent, name, &metadata)?;
            if metadata.file_type().is_symlink() || metadata.is_file() {
                parent.remove_file(name).map_err(map_io_error)?;
                removed = true;
                return Ok(());
            }
            if !metadata.is_dir() {
                return Err(FilesError::new(FilesErrorKind::UnsupportedEntry));
            }

            let directory = open_directory_relative(parent, name)?;
            self.ensure_dir_mount(&directory)?;
            let mut children = Vec::new();
            for entry in directory.entries().map_err(map_io_error)? {
                let entry = entry.map_err(map_io_error)?;
                let child_name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
                FileName::parse(&child_name)?;
                children.push(child_name);
            }
            let mut pending = vec![RemoveDirectory {
                directory,
                children,
                next: 0,
            }];
            while !pending.is_empty() {
                let frame = pending.last_mut().expect("checked non-empty");
                if frame.next == frame.children.len() {
                    let frame = pending.pop().expect("checked non-empty");
                    frame.directory.remove_open_dir().map_err(map_io_error)?;
                    removed = true;
                    continue;
                }
                let index = pending.len() - 1;
                let child_name = pending[index].children[pending[index].next].clone();
                pending[index].next += 1;
                let metadata = match pending[index].directory.symlink_metadata(&child_name) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(map_io_error(error)),
                };
                self.ensure_path_mount(&pending[index].directory, &child_name, &metadata)?;
                if metadata.file_type().is_symlink() || metadata.is_file() {
                    pending[index]
                        .directory
                        .remove_file(&child_name)
                        .map_err(map_io_error)?;
                    removed = true;
                    #[cfg(test)]
                    if save_crash_tests::FAIL_REMOVE_TREE_AFTER_FIRST
                        .with(|fault| fault.replace(false))
                    {
                        return Err(FilesError::new(FilesErrorKind::ProviderFailure));
                    }
                    continue;
                }
                if !metadata.is_dir() {
                    return Err(FilesError::new(FilesErrorKind::UnsupportedEntry));
                }
                let child = open_directory_relative(&pending[index].directory, &child_name)?;
                self.ensure_dir_mount(&child)?;
                let mut grandchildren = Vec::new();
                for entry in child.entries().map_err(map_io_error)? {
                    let entry = entry.map_err(map_io_error)?;
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
                    FileName::parse(&name)?;
                    grandchildren.push(name);
                }
                pending.push(RemoveDirectory {
                    directory: child,
                    children: grandchildren,
                    next: 0,
                });
            }
            Ok(())
        })();
        result.map_err(|error| {
            if removed {
                FilesError::new(FilesErrorKind::PartialFailure)
            } else {
                error
            }
        })
    }

    /// The tagged resources that deleting `name`, the trashed item `id`, would
    /// remove for good. On Unix their IDs come from inodes, which the
    /// filesystem gives to new files after a deletion. A file that also has a
    /// link outside the tree outlives it and is left out.
    #[cfg(unix)]
    fn tagged_only_in_tree(
        &self,
        tags: &BTreeMap<ResourceId, Vec<String>>,
        parent: &Dir,
        name: &str,
        _id: ResourceId,
    ) -> Result<BTreeSet<ResourceId>, FilesError> {
        // The links of each tagged resource that are not in the tree.
        let mut links_left = BTreeMap::new();
        if tags.is_empty() {
            return Ok(BTreeSet::new());
        }
        // Rows of earlier boots that disagree keep their own device numbers.
        let tagged: BTreeSet<_> = tags.keys().map(|id| id.0 as u64).collect();
        let mut visit = |name: &str, metadata: &cap_std::fs::Metadata| {
            let inode = self.resource_id(Path::new(name), metadata).0 as u64;
            if tagged.contains(&inode) {
                // A directory has one name; its count covers its children.
                let links = if metadata.is_dir() {
                    1
                } else {
                    metadata.nlink()
                };
                let left = links_left.entry(inode).or_insert(links);
                *left = left.saturating_sub(1);
            }
        };
        let metadata = match parent.symlink_metadata(name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeSet::new());
            }
            Err(error) => return Err(map_io_error(error)),
        };
        visit(name, &metadata);
        let mut directories = Vec::new();
        if metadata.is_dir() {
            directories.push(open_directory_relative(parent, name)?);
        }
        while let Some(directory) = directories.pop() {
            for entry in directory.entries().map_err(map_io_error)? {
                let name = entry
                    .map_err(map_io_error)?
                    .file_name()
                    .into_string()
                    .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
                let metadata = directory.symlink_metadata(&name).map_err(map_io_error)?;
                visit(&name, &metadata);
                if metadata.is_dir() {
                    directories.push(open_directory_relative(&directory, &name)?);
                }
            }
        }
        Ok(tags
            .keys()
            .copied()
            .filter(|id| links_left.get(&(id.0 as u64)) == Some(&0))
            .collect())
    }

    /// IDs come from paths here, so only the item itself had its ID.
    #[cfg(not(unix))]
    fn tagged_only_in_tree(
        &self,
        tags: &BTreeMap<ResourceId, Vec<String>>,
        parent: &Dir,
        name: &str,
        id: ResourceId,
    ) -> Result<BTreeSet<ResourceId>, FilesError> {
        match parent.symlink_metadata(name) {
            Ok(_) if tags.contains_key(&id) => Ok(BTreeSet::from([id])),
            Ok(_) => Ok(BTreeSet::new()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
            Err(error) => Err(map_io_error(error)),
        }
    }

    fn copy_file_tree(
        &self,
        source_parent: &Dir,
        source_name: &str,
        destination_parent: &Dir,
        destination_name: &str,
        metadata: &cap_std::fs::Metadata,
        activity: &mut CopyActivity<'_>,
    ) -> Result<(), FilesError> {
        let mut source_file = open_read_file(source_parent, source_name)?;
        let opened_metadata = source_file.metadata().map_err(map_io_error)?;
        self.ensure_file_mount(&source_file)?;
        if !opened_metadata.is_file()
            || self.resource_id(Path::new(source_name), metadata)
                != self.resource_id(Path::new(source_name), &opened_metadata)
        {
            return Err(FilesError::new(FilesErrorKind::Conflict));
        }
        let mut destination_file = create_new_write_file(destination_parent, destination_name)?;
        self.ensure_file_mount(&destination_file)?;
        let mut buffer = Box::new([0_u8; 64 * 1024]);
        loop {
            activity.poll()?;
            let read = source_file.read(buffer.as_mut()).map_err(map_io_error)?;
            if read == 0 {
                break;
            }
            destination_file
                .write_all(&buffer[..read])
                .map_err(map_io_error)?;
        }
        Ok(())
    }

    fn copy_tree(
        &self,
        source_parent: &Dir,
        source_name: &str,
        destination_parent: &Dir,
        destination_name: &str,
        activity: &mut CopyActivity<'_>,
    ) -> Result<(), FilesError> {
        struct CopyDirectory {
            source: Dir,
            destination: Dir,
            children: Vec<String>,
            next: usize,
        }

        let metadata = source_parent
            .symlink_metadata(source_name)
            .map_err(map_io_error)?;
        self.ensure_path_mount(source_parent, source_name, &metadata)?;
        if metadata.file_type().is_symlink() {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed));
        }
        if metadata.is_file() {
            return self.copy_file_tree(
                source_parent,
                source_name,
                destination_parent,
                destination_name,
                &metadata,
                activity,
            );
        }
        if !metadata.is_dir() {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry));
        }

        activity.poll()?;
        destination_parent
            .create_dir(destination_name)
            .map_err(map_io_error)?;
        let source_directory = open_directory_relative(source_parent, source_name)?;
        self.ensure_dir_mount(&source_directory)?;
        let opened_metadata = source_directory.dir_metadata().map_err(map_io_error)?;
        if self.resource_id(Path::new(source_name), &metadata)
            != self.resource_id(Path::new(source_name), &opened_metadata)
        {
            return Err(FilesError::new(FilesErrorKind::Conflict));
        }
        let destination_directory = open_directory_relative(destination_parent, destination_name)?;
        self.ensure_dir_mount(&destination_directory)?;
        let mut children = Vec::new();
        for entry in source_directory.entries().map_err(map_io_error)? {
            activity.poll()?;
            let entry = entry.map_err(map_io_error)?;
            let child_name = entry
                .file_name()
                .into_string()
                .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
            FileName::parse(&child_name)?;
            children.push(child_name);
        }
        let mut pending = vec![CopyDirectory {
            source: source_directory,
            destination: destination_directory,
            children,
            next: 0,
        }];

        while !pending.is_empty() {
            let frame = pending.last_mut().expect("checked non-empty");
            if frame.next == frame.children.len() {
                pending.pop();
                continue;
            }
            let child_name = frame.children[frame.next].clone();
            frame.next += 1;
            let frame_index = pending.len() - 1;
            activity.poll()?;
            let child_metadata = pending[frame_index]
                .source
                .symlink_metadata(&child_name)
                .map_err(map_io_error)?;
            self.ensure_path_mount(&pending[frame_index].source, &child_name, &child_metadata)?;
            if child_metadata.file_type().is_symlink() {
                return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed));
            }
            if child_metadata.is_file() {
                self.copy_file_tree(
                    &pending[frame_index].source,
                    &child_name,
                    &pending[frame_index].destination,
                    &child_name,
                    &child_metadata,
                    activity,
                )?;
                continue;
            }
            if !child_metadata.is_dir() {
                return Err(FilesError::new(FilesErrorKind::UnsupportedEntry));
            }
            pending[frame_index]
                .destination
                .create_dir(&child_name)
                .map_err(map_io_error)?;
            let child_source = open_directory_relative(&pending[frame_index].source, &child_name)?;
            self.ensure_dir_mount(&child_source)?;
            let opened_metadata = child_source.dir_metadata().map_err(map_io_error)?;
            if self.resource_id(Path::new(&child_name), &child_metadata)
                != self.resource_id(Path::new(&child_name), &opened_metadata)
            {
                return Err(FilesError::new(FilesErrorKind::Conflict));
            }
            let child_destination =
                open_directory_relative(&pending[frame_index].destination, &child_name)?;
            self.ensure_dir_mount(&child_destination)?;
            let mut grandchildren = Vec::new();
            for entry in child_source.entries().map_err(map_io_error)? {
                activity.poll()?;
                let entry = entry.map_err(map_io_error)?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
                FileName::parse(&name)?;
                grandchildren.push(name);
            }
            pending.push(CopyDirectory {
                source: child_source,
                destination: child_destination,
                children: grandchildren,
                next: 0,
            });
        }
        Ok(())
    }

    fn copy_checked(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<FileEntry, FilesError> {
        let mut activity = CopyActivity {
            cancellation,
            check_active,
        };
        activity.poll()?;
        let (source_parent, source_name) = self.public_parent(source)?;
        let source_metadata = source_parent
            .symlink_metadata(&source_name)
            .map_err(map_io_error)?;
        if source_metadata.file_type().is_symlink() {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(source.clone()));
        }
        self.ensure_path_mount(&source_parent, &source_name, &source_metadata)?;
        let (target_parent, target_location) = self.checked_destination(destination, name)?;
        match self.copy_tree(
            &source_parent,
            &source_name,
            &target_parent,
            name.as_str(),
            &mut activity,
        ) {
            Ok(()) => self.entry_after_change(destination, &target_parent, name),
            Err(error) => match self.remove_tree(&target_parent, name.as_str()) {
                Ok(()) => Err(error.at(target_location)),
                Err(_) => Err(FilesError::new(FilesErrorKind::PartialFailure).at(target_location)),
            },
        }
    }

    fn from_root_dir(root_dir: Dir, root_path: Option<PathBuf>) -> Result<Self, FilesError> {
        let root_metadata = root_dir.dir_metadata().map_err(map_io_error)?;
        if !root_metadata.is_dir() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        #[cfg(unix)]
        let root_device = Some(root_metadata.dev());
        #[cfg(not(unix))]
        let root_device = None;
        #[cfg(target_os = "linux")]
        let root_mount_id = Some(linux_mount_id_for_handle(&root_dir)?);
        #[cfg(not(target_os = "linux"))]
        let root_mount_id = None;

        // Opening a provider is read-only. Existing internal state is loaded
        // when present, while the metadata directories are created only by
        // an already-authorized mutation that needs them.
        let internal_dir =
            open_optional_directory_relative(&root_dir, INTERNAL_DIR, root_device, root_mount_id)?;
        let trash_dir = internal_dir
            .as_ref()
            .map(|internal| {
                open_optional_directory_relative(internal, TRASH_DIR, root_device, root_mount_id)
            })
            .transpose()?
            .flatten();
        let ((trash, trash_mode), (tags, tags_mode)) = match internal_dir.as_ref() {
            Some(internal) => (
                load_trash_index(internal, trash_dir.as_ref(), root_device, root_mount_id)?,
                load_tags_index(internal)?,
            ),
            None => (
                (Vec::new(), IndexMode::Writable),
                (BTreeMap::new(), IndexMode::Writable),
            ),
        };
        let next_trash_id = next_trash_id(&trash);
        Ok(Self {
            root_path,
            root_dir,
            internal_dir,
            trash_dir,
            root_device,
            root_mount_id,
            trash,
            trash_mode,
            next_trash_id,
            tags,
            tags_mode,
        })
    }

    fn public_directory(&self, location: &Location) -> Result<Dir, FilesError> {
        if location
            .components()
            .next()
            .is_some_and(is_internal_component)
        {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape).at(location.clone()));
        }

        #[cfg(target_os = "linux")]
        {
            let path = if location.is_root() {
                "."
            } else {
                location.as_str()
            };
            let directory = open_directory_relative(&self.root_dir, path)
                .map_err(|error| error.at(location.clone()))?;
            self.ensure_dir_mount(&directory)
                .map_err(|error| error.at(location.clone()))?;
            return Ok(directory);
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut current = open_directory_relative(&self.root_dir, ".")
                .map_err(|error| error.at(location.clone()))?;
            self.ensure_dir_mount(&current)?;
            for part in location.components() {
                let metadata = current.symlink_metadata(part).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        FilesError::new(FilesErrorKind::NotFound).at(location.clone())
                    } else {
                        map_io_error(error).at(location.clone())
                    }
                })?;
                if metadata.file_type().is_symlink() {
                    return Err(
                        FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(location.clone())
                    );
                }
                if !metadata.is_dir() {
                    return Err(FilesError::new(FilesErrorKind::NotDirectory).at(location.clone()));
                }
                self.ensure_path_mount(&current, part, &metadata)?;
                current = open_directory_relative(&current, part)
                    .map_err(|error| error.at(location.clone()))?;
                self.ensure_dir_mount(&current)?;
            }
            Ok(current)
        }
    }

    fn public_parent(&self, location: &Location) -> Result<(Dir, String), FilesError> {
        let name = location
            .file_name()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        if is_internal_component(name) {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape).at(location.clone()));
        }
        let parent = location
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        Ok((self.public_directory(&parent)?, name.to_owned()))
    }

    fn checked_destination(
        &self,
        parent: &Location,
        name: &FileName,
    ) -> Result<(Dir, Location), FilesError> {
        if parent
            .components()
            .next()
            .is_some_and(is_internal_component)
            || is_internal_component(name.as_str())
        {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
        let parent_dir = self.public_directory(parent)?;
        let target_location = parent.join(name);
        match parent_dir.symlink_metadata(name.as_str()) {
            Ok(_) => Err(FilesError::new(FilesErrorKind::Conflict).at(target_location)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok((parent_dir, target_location))
            }
            Err(error) => Err(map_io_error(error).at(target_location)),
        }
    }

    fn entry_after_change(
        &self,
        parent_location: &Location,
        parent: &Dir,
        name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        self.entry_from_directory(parent_location, parent, name)
            .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(parent_location.join(name)))
    }

    fn entry_from_directory(
        &self,
        parent_location: &Location,
        parent: &Dir,
        name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        #[cfg(test)]
        if save_crash_tests::FAIL_ENTRY_READBACK.with(|flag| flag.replace(false)) {
            return Err(FilesError::new(FilesErrorKind::NotFound).at(parent_location.join(name)));
        }
        let metadata = parent
            .symlink_metadata(name.as_str())
            .map_err(|error| map_io_error(error).at(parent_location.join(name)))?;
        self.ensure_path_mount(parent, name.as_str(), &metadata)?;
        Ok(self.entry_from_metadata(parent_location, name, &metadata))
    }

    fn entry_from_metadata(
        &self,
        parent_location: &Location,
        name: &FileName,
        metadata: &cap_std::fs::Metadata,
    ) -> FileEntry {
        let file_type = metadata.file_type();
        let kind = if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Folder
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Unsupported
        };
        let relative_path = Path::new(parent_location.as_str()).join(name.as_str());
        let id = self.resource_id(&relative_path, metadata);
        FileEntry {
            id,
            name: name.clone(),
            location: parent_location.clone(),
            kind,
            size_bytes: (kind == EntryKind::File || kind == EntryKind::Symlink)
                .then_some(metadata.len()),
            created_at: metadata
                .created()
                .ok()
                .map(|time| system_time_seconds(time.into_std())),
            modified_at: metadata
                .modified()
                .ok()
                .map(|time| system_time_seconds(time.into_std())),
            tags: self.tags.get(&id).cloned().unwrap_or_default(),
            availability: if metadata.permissions().readonly() {
                EntryAvailability::ReadOnly
            } else {
                EntryAvailability::Available
            },
        }
    }

    fn next_trash_name(&mut self) -> Result<String, FilesError> {
        let trash_dir = self
            .trash_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        loop {
            let id = self.next_trash_id;
            self.next_trash_id = self.next_trash_id.wrapping_add(1).max(1);
            let name = format!("{id}-{}", system_time_seconds(SystemTime::now()));
            match trash_dir.symlink_metadata(&name) {
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(name),
                Err(error) => return Err(map_io_error(error)),
            }
        }
    }

    fn ensure_internal_dir(&mut self) -> Result<(), FilesError> {
        if self.internal_dir.is_none() {
            ensure_internal_directory(&self.root_dir, INTERNAL_DIR)?;
            let internal_dir = open_optional_directory_relative(
                &self.root_dir,
                INTERNAL_DIR,
                self.root_device,
                self.root_mount_id,
            )?
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
            let trash_dir = open_optional_directory_relative(
                &internal_dir,
                TRASH_DIR,
                self.root_device,
                self.root_mount_id,
            )?;
            let (tags, tags_mode) = load_tags_index(&internal_dir)?;
            let (trash, trash_mode) = load_trash_index(
                &internal_dir,
                trash_dir.as_ref(),
                self.root_device,
                self.root_mount_id,
            )?;
            self.next_trash_id = next_trash_id(&trash);
            self.tags = tags;
            self.tags_mode = tags_mode;
            self.trash = trash;
            self.trash_mode = trash_mode;
            self.trash_dir = trash_dir;
            self.internal_dir = Some(internal_dir);
        }
        self.verify_internal_directory()
    }

    fn ensure_trash_dir(&mut self) -> Result<(), FilesError> {
        self.ensure_internal_dir()?;
        if self.trash_dir.is_none() {
            let internal_dir = self
                .internal_dir
                .as_ref()
                .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
            ensure_internal_directory(internal_dir, TRASH_DIR)?;
            let trash_dir = open_optional_directory_relative(
                internal_dir,
                TRASH_DIR,
                self.root_device,
                self.root_mount_id,
            )?
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
            let (trash, trash_mode) = load_trash_index(
                internal_dir,
                Some(&trash_dir),
                self.root_device,
                self.root_mount_id,
            )?;
            self.next_trash_id = next_trash_id(&trash);
            self.trash = trash;
            self.trash_mode = trash_mode;
            self.trash_dir = Some(trash_dir);
        }
        self.verify_internal_storage()
    }

    fn persist_index(&self, items: &[StoredTrash]) -> Result<(), FilesError> {
        self.trash_mode.require_writable()?;
        self.verify_internal_storage()?;
        let internal_dir = self
            .internal_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        match internal_dir.symlink_metadata(TEMP_INDEX_FILE) {
            Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                // Removing a symlink removes the link itself; create_new below
                // then refuses a raced replacement rather than following it.
                internal_dir
                    .remove_file(TEMP_INDEX_FILE)
                    .map_err(map_io_error)?;
            }
            Ok(_) => return Err(FilesError::new(FilesErrorKind::CorruptMetadata)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(map_io_error(error)),
        }
        let mut file = create_new_write_file(internal_dir, TEMP_INDEX_FILE)?;
        for item in items {
            let original = hex_encode(item.entry.original_location.as_str().as_bytes());
            let trash_name = hex_encode(item.trash_name.as_bytes());
            let kind = encode_kind(item.entry.kind);
            let size = item
                .entry
                .size_bytes
                .map_or_else(|| "-".to_owned(), |n| n.to_string());
            writeln!(
                file,
                "{}\t{}\t{}\t{}\t{}\t{}",
                item.entry.id, item.entry.deleted_at, kind, size, original, trash_name
            )
            .map_err(map_io_error)?;
        }
        check_metadata_index_write_size(&file)?;
        file.sync_all().map_err(map_io_error)?;
        internal_dir
            .rename(TEMP_INDEX_FILE, internal_dir, INDEX_FILE)
            .map_err(map_io_error)?;
        sync_directory_change(internal_dir, &Location::root())
    }

    fn persist_tags(&self) -> Result<(), FilesError> {
        self.tags_mode.require_writable()?;
        self.verify_internal_directory()?;
        let internal_dir = self
            .internal_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        match internal_dir.symlink_metadata(TEMP_TAG_INDEX_FILE) {
            Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                internal_dir
                    .remove_file(TEMP_TAG_INDEX_FILE)
                    .map_err(map_io_error)?;
            }
            Ok(_) => return Err(FilesError::new(FilesErrorKind::CorruptMetadata)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(map_io_error(error)),
        }
        let mut file = BufWriter::new(create_new_write_file(internal_dir, TEMP_TAG_INDEX_FILE)?);
        for (id, tags) in &self.tags {
            write!(file, "{id}\t").map_err(map_io_error)?;
            for (index, tag) in tags.iter().enumerate() {
                if index != 0 {
                    file.write_all(b",").map_err(map_io_error)?;
                }
                file.write_all(hex_encode(tag.as_bytes()).as_bytes())
                    .map_err(map_io_error)?;
            }
            file.write_all(b"\n").map_err(map_io_error)?;
        }
        file.flush().map_err(map_io_error)?;
        check_metadata_index_write_size(file.get_ref())?;
        file.get_ref().sync_all().map_err(map_io_error)?;
        drop(file);
        internal_dir
            .rename(TEMP_TAG_INDEX_FILE, internal_dir, TAG_INDEX_FILE)
            .map_err(map_io_error)?;
        sync_directory_change(internal_dir, &Location::root())
    }

    fn verify_internal_directory(&self) -> Result<(), FilesError> {
        let internal_dir = self
            .internal_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        let internal_metadata = self
            .root_dir
            .symlink_metadata(INTERNAL_DIR)
            .map_err(map_io_error)?;
        self.ensure_path_mount(&self.root_dir, INTERNAL_DIR, &internal_metadata)?;
        let internal_handle_metadata = internal_dir.dir_metadata().map_err(map_io_error)?;
        self.ensure_dir_mount(internal_dir)?;
        if internal_metadata.file_type().is_symlink()
            || !internal_metadata.is_dir()
            || self.resource_id(Path::new(INTERNAL_DIR), &internal_metadata)
                != self.resource_id(Path::new(INTERNAL_DIR), &internal_handle_metadata)
        {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }

        Ok(())
    }

    fn verify_internal_storage(&self) -> Result<(), FilesError> {
        self.verify_internal_directory()?;
        let internal_dir = self
            .internal_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        let trash_dir = self
            .trash_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        let trash_metadata = internal_dir
            .symlink_metadata(TRASH_DIR)
            .map_err(map_io_error)?;
        self.ensure_path_mount(internal_dir, TRASH_DIR, &trash_metadata)?;
        let trash_handle_metadata = trash_dir.dir_metadata().map_err(map_io_error)?;
        self.ensure_dir_mount(trash_dir)?;
        if trash_metadata.file_type().is_symlink()
            || !trash_metadata.is_dir()
            || self.resource_id(
                Path::new(INTERNAL_DIR).join(TRASH_DIR).as_path(),
                &trash_metadata,
            ) != self.resource_id(
                Path::new(INTERNAL_DIR).join(TRASH_DIR).as_path(),
                &trash_handle_metadata,
            )
        {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
        Ok(())
    }

    fn verify_trash_storage_if_present(&self) -> Result<(), FilesError> {
        match (&self.internal_dir, &self.trash_dir) {
            (None, None) => Ok(()),
            (Some(_), None) => self.verify_internal_directory(),
            (Some(_), Some(_)) => self.verify_internal_storage(),
            (None, Some(_)) => Err(FilesError::new(FilesErrorKind::SandboxEscape)),
        }
    }
}

impl FilesystemProvider for SandboxProvider {
    fn availability(&self) -> ProviderAvailability {
        ProviderAvailability::Available
    }

    fn list(&self, location: &Location) -> Result<Vec<FileEntry>, FilesError> {
        let directory = self.public_directory(location)?;
        let mut entries = Vec::new();
        for child in directory.entries().map_err(map_io_error)? {
            let child = child.map_err(map_io_error)?;
            let file_name = child
                .file_name()
                .into_string()
                .map_err(|_| FilesError::new(FilesErrorKind::InvalidName))?;
            if location.is_root() && is_internal_component(&file_name) {
                continue;
            }
            let name = FileName::parse(&file_name)?;
            #[cfg(test)]
            if let Some(before_read) = save_crash_tests::BEFORE_LISTING_METADATA.take() {
                before_read(&name);
            }
            let child_location = location.join(&name);
            match self.entry_from_directory(location, &directory, &name) {
                Ok(entry) => entries.push(entry),
                Err(error) if error.kind == FilesErrorKind::NotFound => continue,
                Err(error) if error.location.is_none() => return Err(error.at(child_location)),
                Err(error) => return Err(error),
            }
        }
        crate::backend::sort_directory_entries(&mut entries);
        Ok(entries)
    }

    fn visit_entries(
        &self,
        location: &Location,
        visit: &mut dyn FnMut(FileEntry) -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        // Search includes tags. An unreadable index cannot prove no match.
        if self.tags_mode == IndexMode::OverRecoveryLimit {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
        }
        self.list(location)?.into_iter().try_for_each(visit)
    }

    fn metadata(&self, location: &Location) -> Result<FileEntry, FilesError> {
        let (parent, name) = self.public_parent(location)?;
        let name = FileName::parse(&name)?;
        let parent_location = location
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        self.entry_from_directory(&parent_location, &parent, &name)
    }

    fn read_file(&self, location: &Location, max_bytes: usize) -> Result<Vec<u8>, FilesError> {
        self.read_file_with_expected_resource(location, None, max_bytes)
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
        let (parent, name) = self.public_parent(location)?;
        let metadata = parent.symlink_metadata(&name).map_err(map_io_error)?;
        if metadata.file_type().is_symlink() {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(location.clone()));
        }
        self.ensure_path_mount(&parent, &name, &metadata)?;
        if !metadata.is_file() {
            return Err(FilesError::new(FilesErrorKind::IsDirectory).at(location.clone()));
        }
        let mut file =
            open_write_file(&parent, &name).map_err(|error| error.at(location.clone()))?;
        let opened = file
            .metadata()
            .map_err(|error| map_io_error(error).at(location.clone()))?;
        self.ensure_file_mount(&file)?;
        if !opened.is_file() || !same_file_identity(&opened, &metadata) {
            return Err(FilesError::new(FilesErrorKind::Conflict).at(location.clone()));
        }
        let partial_write = || FilesError::new(FilesErrorKind::PartialFailure).at(location.clone());
        file.set_len(0).map_err(|_| partial_write())?;
        file.write_all(contents).map_err(|_| partial_write())?;
        file.sync_all().map_err(|_| partial_write())?;
        #[cfg(test)]
        if let Some(before_readback) = save_crash_tests::WRITE_READBACK.take() {
            before_readback();
        }
        let (current_parent, current_name) =
            self.public_parent(location).map_err(|_| partial_write())?;
        let readback = current_parent
            .symlink_metadata(&current_name)
            .map_err(|_| partial_write())?;
        self.ensure_path_mount(&current_parent, &current_name, &readback)
            .map_err(|_| partial_write())?;
        if !readback.is_file() || !same_file_identity(&opened, &readback) {
            return Err(partial_write());
        }
        let parent_location = location.parent().ok_or_else(partial_write)?;
        let name = FileName::parse(&current_name).map_err(|_| partial_write())?;
        Ok(self.entry_from_metadata(&parent_location, &name, &readback))
    }

    fn set_tags(&mut self, location: &Location, tags: &[String]) -> Result<FileEntry, FilesError> {
        let tags = crate::model::validated_provider_tags(tags)?;
        let entry = self.metadata(location)?;
        self.ensure_internal_dir()?;
        self.tags_mode.require_writable()?;
        let previous = self.tags.clone();
        self.tags.retain(|id, _| !same_inode(*id, entry.id));
        if !tags.is_empty() {
            self.tags.insert(entry.id, tags);
        }
        if let Err(error) = self.persist_tags() {
            // A failed directory sync follows the rename. Keep the visible index state.
            if error.kind == FilesErrorKind::PartialFailure {
                return Err(error.at(location.clone()));
            }
            self.tags = previous;
            return Err(error.at(location.clone()));
        }
        self.metadata(location)
    }

    fn create_folder(
        &mut self,
        parent: &Location,
        name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        let (parent_dir, target_location) = self.checked_destination(parent, name)?;
        parent_dir
            .create_dir(name.as_str())
            .map_err(|error| map_destination_error(error).at(target_location.clone()))?;
        sync_directory_change(&parent_dir, &target_location)?;
        self.entry_after_change(parent, &parent_dir, name)
    }

    fn rename(&mut self, source: &Location, name: &FileName) -> Result<FileEntry, FilesError> {
        if source.is_root() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        let (source_parent, source_name) = self.public_parent(source)?;
        let source_metadata = source_parent
            .symlink_metadata(&source_name)
            .map_err(map_io_error)?;
        if source_metadata.file_type().is_symlink() {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(source.clone()));
        }
        self.ensure_path_mount(&source_parent, &source_name, &source_metadata)?;
        if source_metadata.is_dir() {
            self.validate_tree_mounts(&source_parent, &source_name)?;
        }
        let parent = source.parent().expect("non-root location has parent");
        let (target_parent, target_location) = self.checked_destination(&parent, name)?;
        rename_without_replace(&source_parent, &source_name, &target_parent, name.as_str())
            .map_err(|error| map_destination_error(error).at(target_location.clone()))?;
        sync_directory_change(&target_parent, &target_location)?;
        self.entry_after_change(&parent, &target_parent, name)
    }

    fn copy(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
    ) -> Result<FileEntry, FilesError> {
        let mut check_active = || Ok(());
        self.copy_checked(source, destination, name, cancellation, &mut check_active)
    }

    fn copy_cancellable(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<FileEntry, FilesError> {
        self.copy_checked(source, destination, name, cancellation, check_active)
    }

    fn move_item(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
    ) -> Result<FileEntry, FilesError> {
        let (source_parent, source_name) = self.public_parent(source)?;
        let source_metadata = source_parent
            .symlink_metadata(&source_name)
            .map_err(map_io_error)?;
        if source_metadata.file_type().is_symlink() {
            return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed).at(source.clone()));
        }
        self.ensure_path_mount(&source_parent, &source_name, &source_metadata)?;
        if source_metadata.is_dir() {
            self.validate_tree_mounts(&source_parent, &source_name)?;
        }
        if source.is_root()
            || destination.join(name) == *source
            || destination.join(name).is_within(source)
        {
            return Err(FilesError::new(FilesErrorKind::DestinationInsideSource));
        }
        let (target_parent, target_location) = self.checked_destination(destination, name)?;
        match rename_without_replace(&source_parent, &source_name, &target_parent, name.as_str()) {
            Ok(()) => {
                sync_directory_change(&target_parent, &target_location)?;
                sync_directory_change(&source_parent, source)?;
                self.entry_after_change(destination, &target_parent, name)
            }
            #[cfg(not(target_os = "linux"))]
            Err(error) if is_cross_device(&error) => {
                let mut check_active = || Ok(());
                let cancellation = CancellationToken::new();
                let mut activity = CopyActivity {
                    cancellation: &cancellation,
                    check_active: &mut check_active,
                };
                match self.copy_tree(
                    &source_parent,
                    &source_name,
                    &target_parent,
                    name.as_str(),
                    &mut activity,
                ) {
                    Ok(()) => {
                        if self.remove_tree(&source_parent, &source_name).is_err() {
                            // Keep the complete destination if source removal
                            // partially fails; deleting both copies could lose
                            // data. Surface the partial move for user review.
                            return Err(
                                FilesError::new(FilesErrorKind::PartialFailure).at(source.clone())
                            );
                        }
                        self.entry_after_change(destination, &target_parent, name)
                    }
                    Err(copy_error) => {
                        if self.remove_tree(&target_parent, name.as_str()).is_err() {
                            Err(FilesError::new(FilesErrorKind::PartialFailure).at(target_location))
                        } else {
                            Err(copy_error.at(target_location))
                        }
                    }
                }
            }
            Err(error) => Err(map_destination_error(error).at(target_location)),
        }
    }

    fn trash(&mut self, source: &Location) -> Result<TrashEntry, FilesError> {
        if source.is_root() {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation));
        }
        let (source_parent, source_name) = self.public_parent(source)?;
        let metadata = source_parent
            .symlink_metadata(&source_name)
            .map_err(map_io_error)?;
        self.ensure_path_mount(&source_parent, &source_name, &metadata)?;
        if metadata.file_type().is_symlink() || !metadata.is_file() && !metadata.is_dir() {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.clone()));
        }
        if metadata.is_dir() {
            self.validate_tree_mounts(&source_parent, &source_name)?;
        }
        let entry = self.metadata(source)?;
        let deleted_at = system_time_seconds(SystemTime::now());
        self.ensure_trash_dir()?;
        self.trash_mode.require_writable()?;
        if self.trash.iter().any(|item| item.entry.id == entry.id) {
            return Err(FilesError::new(FilesErrorKind::Conflict).at(source.clone()));
        }
        let trash_name = self.next_trash_name()?;
        let stored = StoredTrash {
            entry: TrashEntry {
                id: entry.id,
                original_location: source.clone(),
                kind: entry.kind,
                size_bytes: entry.size_bytes,
                deleted_at,
            },
            trash_name: trash_name.clone(),
        };
        let trash_dir = self
            .trash_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        let entry = stored.entry.clone();
        let mut next = self.trash.clone();
        next.push(stored);
        // A row without a payload is ignored on reopen. Persist it before the
        // move so that a moved payload always has its original location.
        self.persist_index(&next)
            .map_err(|error| error.at(source.clone()))?;
        #[cfg(test)]
        save_crash_tests::interrupt_at("before trash move");
        rename_without_replace(&source_parent, &source_name, trash_dir, &trash_name)
            .map_err(|error| map_destination_error(error).at(source.clone()))?;
        #[cfg(test)]
        save_crash_tests::interrupt_at("after trash move");
        self.trash = next;
        sync_directory_change(trash_dir, source)?;
        sync_directory_change(&source_parent, source)?;
        Ok(entry)
    }

    fn list_trash(&self) -> Result<Vec<TrashEntry>, FilesError> {
        if self.trash_mode == IndexMode::OverRecoveryLimit {
            return Err(FilesError::new(FilesErrorKind::FileTooLarge));
        }
        self.verify_trash_storage_if_present()?;
        Ok(self.trash.iter().map(|item| item.entry.clone()).collect())
    }

    fn restore(&mut self, id: ResourceId) -> Result<FileEntry, FilesError> {
        let item = self
            .list_trash()?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        let destination = self.restore_destination(&item)?;
        self.restore_to(id, &destination)
    }

    fn restore_destination(&self, item: &TrashEntry) -> Result<Location, FilesError> {
        let original = &item.original_location;
        let parent = original
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        match self.public_directory(&parent) {
            Ok(_) => Ok(original.clone()),
            Err(error) if error.kind == FilesErrorKind::NotFound => {
                let name = original
                    .file_name()
                    .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
                Location::parse(name)
            }
            Err(error) => Err(error),
        }
    }

    fn restore_to(
        &mut self,
        id: ResourceId,
        destination: &Location,
    ) -> Result<FileEntry, FilesError> {
        self.trash_mode.require_writable()?;
        self.verify_trash_storage_if_present()?;
        let index = self
            .trash
            .iter()
            .position(|item| item.entry.id == id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        let item = self.trash[index].clone();
        let trash_dir = self
            .trash_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        let trash_metadata = trash_dir
            .symlink_metadata(&item.trash_name)
            .map_err(map_io_error)?;
        self.ensure_path_mount(trash_dir, &item.trash_name, &trash_metadata)?;
        if trash_metadata.is_dir() {
            self.validate_tree_mounts(trash_dir, &item.trash_name)?;
        }
        let (destination_parent, destination_name) =
            self.checked_restore_destination(destination)?;
        rename_without_replace(
            trash_dir,
            &item.trash_name,
            &destination_parent,
            &destination_name,
        )
        .map_err(|error| map_destination_error(error).at(destination.clone()))?;
        self.trash.remove(index);
        sync_directory_change(&destination_parent, destination)?;
        sync_directory_change(trash_dir, destination)?;
        self.persist_index(&self.trash)
            .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(destination.clone()))?;
        self.metadata(destination)
            .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(destination.clone()))
    }

    fn permanently_delete(&mut self, id: ResourceId) -> Result<(), FilesError> {
        self.trash_mode.require_writable()?;
        self.tags_mode.require_writable()?;
        self.verify_trash_storage_if_present()?;
        let index = self
            .trash
            .iter()
            .position(|item| item.entry.id == id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        let item = self.trash[index].clone();
        let trash_dir = self
            .trash_dir
            .as_ref()
            .ok_or_else(|| FilesError::new(FilesErrorKind::ProviderUnavailable))?;
        self.validate_tree_mounts(trash_dir, &item.trash_name)?;
        let gone = self.tagged_only_in_tree(&self.tags, trash_dir, &item.trash_name, id)?;
        // Forget the tags before the files: once a file is gone, a tag still
        // saved for its inode could show up on a new file.
        let previous_tags = self.tags.clone();
        if !gone.is_empty() {
            self.tags.retain(|id, _| !gone.contains(id));
            if let Err(error) = self.persist_tags() {
                self.tags = previous_tags;
                // The new index may be in place although its sync failed.
                let _ = self.persist_tags();
                return Err(error.at(item.entry.original_location));
            }
        }
        if let Err(error) = self.remove_tree(trash_dir, &item.trash_name) {
            // Part of the tree may be gone. Give back the tags of what is left.
            let left = if error.kind == FilesErrorKind::PartialFailure {
                self.tagged_only_in_tree(&previous_tags, trash_dir, &item.trash_name, id)
                    .unwrap_or_default()
            } else {
                gone
            };
            if !left.is_empty() {
                self.tags.extend(
                    previous_tags
                        .into_iter()
                        .filter(|(id, _)| left.contains(id)),
                );
                let _ = self.persist_tags();
            }
            return Err(error.at(item.entry.original_location));
        }
        let mut next = self.trash.clone();
        next.remove(index);
        self.trash = next;
        if self.persist_index(&self.trash).is_err() {
            return Err(
                FilesError::new(FilesErrorKind::PartialFailure).at(item.entry.original_location)
            );
        }
        Ok(())
    }
}

impl SandboxProvider {
    fn checked_restore_destination(
        &self,
        location: &Location,
    ) -> Result<(Dir, String), FilesError> {
        if location.is_root()
            || location.file_name().is_some_and(is_internal_component)
            || location
                .components()
                .next()
                .is_some_and(is_internal_component)
        {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation).at(location.clone()));
        }
        let parent = location
            .parent()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        let parent_dir = self.public_directory(&parent)?;
        let name = location
            .file_name()
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
        match parent_dir.symlink_metadata(name) {
            Ok(_) => Err(FilesError::new(FilesErrorKind::Conflict).at(location.clone())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok((parent_dir, name.to_owned()))
            }
            Err(error) => Err(map_io_error(error).at(location.clone())),
        }
    }
}

fn rename_without_replace(
    source_parent: &Dir,
    source_name: &str,
    destination_parent: &Dir,
    destination_name: &str,
) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        rustix::fs::renameat_with(
            source_parent,
            source_name,
            destination_parent,
            destination_name,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(std::io::Error::from)
    }
    #[cfg(not(target_os = "linux"))]
    {
        source_parent.rename(source_name, destination_parent, destination_name)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_rename_tests {
    use super::*;
    use crate::tests::TempSandbox;

    #[test]
    fn rename_refuses_a_destination_created_after_the_absence_check() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("source"), b"source").unwrap();
        let parent = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority()).unwrap();
        assert_eq!(
            parent.symlink_metadata("target").unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        fs::write(temp.path().join("target"), b"created after check").unwrap();

        let error = rename_without_replace(&parent, "source", &parent, "target").unwrap_err();
        assert_eq!(map_destination_error(error).kind, FilesErrorKind::Conflict);
        assert_eq!(fs::read(temp.path().join("source")).unwrap(), b"source");
        assert_eq!(
            fs::read(temp.path().join("target")).unwrap(),
            b"created after check"
        );
    }

    #[test]
    fn failed_parent_fsync_reports_partial_failure_at_the_changed_location() {
        let temp = TempSandbox::new();
        let parent = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority()).unwrap();
        parent.create_dir("new-folder").unwrap();
        let location = Location::parse("new-folder").unwrap();
        let error = sync_directory_change_with(&parent, &location, |_| {
            Err(std::io::Error::other("injected fsync failure"))
        })
        .unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(error.location, Some(location));
        assert!(temp.path().join("new-folder").is_dir());
    }
}

#[cfg(test)]
mod save_crash_tests {
    use super::*;
    use crate::tests::TempSandbox;
    use std::cell::{Cell, RefCell};

    type ListingReadHook = Box<dyn FnOnce(&FileName)>;

    thread_local! {
        pub(super) static BEFORE_LISTING_METADATA: RefCell<Option<ListingReadHook>> =
            const { RefCell::new(None) };
        pub(super) static FAIL_DIRECTORY_SYNC: Cell<bool> = const { Cell::new(false) };
        pub(super) static FAIL_ENTRY_READBACK: Cell<bool> = const { Cell::new(false) };
        pub(super) static FAIL_REMOVE_TREE_AFTER_FIRST: Cell<bool> = const { Cell::new(false) };
        pub(super) static WRITE_READBACK: RefCell<Option<Box<dyn FnOnce()>>> =
            const { RefCell::new(None) };
        pub(super) static INTERRUPT_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn save_readback_does_not_return_a_new_file_that_reuses_the_saved_path() {
        let temp = TempSandbox::new();
        let original = Location::parse("report.txt").unwrap();
        let moved = Location::parse("moved.txt").unwrap();
        let original_path = temp.path().join(original.as_str());
        let moved_path = temp.path().join(moved.as_str());
        fs::write(&original_path, b"old body").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        #[cfg(unix)]
        let before = provider.metadata(&original).unwrap();
        WRITE_READBACK.set(Some(Box::new(move || {
            fs::rename(&original_path, moved_path).unwrap();
            fs::write(original_path, b"new object").unwrap();
        })));

        let error = provider.write_file(&original, b"saved body").unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(error.location, Some(original.clone()));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        #[cfg(unix)]
        assert_ne!(reopened.metadata(&original).unwrap().id, before.id);
        assert_eq!(reopened.read_file(&original, 32).unwrap(), b"new object");
        #[cfg(unix)]
        assert_eq!(reopened.metadata(&moved).unwrap().id, before.id);
        assert_eq!(reopened.read_file(&moved, 32).unwrap(), b"saved body");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn save_readback_succeeds_when_the_written_file_is_still_at_its_path() {
        let temp = TempSandbox::new();
        let location = Location::parse("report.txt").unwrap();
        fs::write(temp.path().join(location.as_str()), b"old").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let before = provider.metadata(&location).unwrap();
        let saved = provider.write_file(&location, b"new body").unwrap();
        assert_eq!(saved.id, before.id);
        assert_eq!(saved.size_bytes, Some(8));
        assert_eq!(provider.read_file(&location, 32).unwrap(), b"new body");
    }

    #[test]
    fn save_with_no_readback_does_not_record_a_successful_activity() {
        use crate::{
            ActivityEvent, ActivityOutcome, ActivitySink, Actor, CapabilityGrant, CapabilityRight,
            CapabilitySet, FilesService,
        };
        use std::sync::{Arc, Mutex};

        struct RecordedActivity(Arc<Mutex<Vec<ActivityOutcome>>>);

        impl ActivitySink for RecordedActivity {
            fn record(&mut self, event: &ActivityEvent) -> Result<(), String> {
                self.0.lock().unwrap().push(event.result.clone());
                Ok(())
            }
        }

        let temp = TempSandbox::new();
        let original = Location::parse("report.txt").unwrap();
        let from = temp.path().join(original.as_str());
        let to = temp.path().join("moved.txt");
        fs::write(&from, b"old").unwrap();
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let selected = provider.metadata(&original).unwrap();
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Write,
        )]);
        let results = Arc::new(Mutex::new(Vec::new()));
        let mut service = FilesService::new(provider, rights)
            .with_activity_sink(RecordedActivity(results.clone()));
        let moved = to.clone();
        WRITE_READBACK.set(Some(Box::new(move || fs::rename(from, moved).unwrap())));

        let error = service.write_file(&selected, b"new", Actor::User).unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(
            *results.lock().unwrap(),
            [ActivityOutcome::Failed(FilesErrorKind::PartialFailure)]
        );
        assert_eq!(fs::read(to).unwrap(), b"new");
    }

    #[test]
    fn create_with_missing_readback_reports_partial_failure_and_keeps_the_folder() {
        let temp = TempSandbox::new();
        let name = FileName::parse("new-folder").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        FAIL_ENTRY_READBACK.set(true);
        let failure = provider.create_folder(&Location::root(), &name).unwrap_err();
        assert_eq!(failure.kind, FilesErrorKind::PartialFailure);
        assert_eq!(failure.location, Some(Location::root().join(&name)));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(
            reopened.metadata(&Location::root().join(&name)).unwrap().kind,
            EntryKind::Folder
        );
    }

    pub(super) fn interrupt_at(step: &'static str) {
        INTERRUPT_AT.with(|selected| {
            if selected.get() == Some(step) {
                selected.set(None);
                panic!("simulated interruption at {step}");
            }
        });
    }

    #[test]
    fn sandbox_list_skips_an_entry_that_moves_after_enumeration() {
        let temp = TempSandbox::new();
        let holding = TempSandbox::new();
        let source = temp.path().join("report.txt");
        let destination = holding.path().join("report.txt");
        fs::write(&source, b"report").unwrap();
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let moved = destination.clone();
        BEFORE_LISTING_METADATA.set(Some(Box::new(move |name| {
            assert_eq!(name.as_str(), "report.txt");
            fs::rename(source, moved).unwrap();
        })));
        assert!(provider.list(&Location::root()).unwrap().is_empty());
        assert_eq!(fs::read(destination).unwrap(), b"report");
        assert_eq!(
            provider.list(&Location::parse("missing").unwrap()).unwrap_err().kind,
            FilesErrorKind::NotFound
        );
    }

    #[test]
    fn partially_applied_restore_retires_only_its_delete_confirmations() {
        use crate::{Actor, CapabilityGrant, CapabilityRight, CapabilitySet, FilesService};

        let temp = TempSandbox::new();
        fs::write(temp.path().join("restore.txt"), b"restore").unwrap();
        fs::write(temp.path().join("other.txt"), b"other").unwrap();
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let grants = CapabilitySet::from_grants(
            [CapabilityRight::Delete, CapabilityRight::Restore, CapabilityRight::PermanentDelete]
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut service = FilesService::new(provider, grants);
        let restore = Location::parse("restore.txt").unwrap();
        let source = service.provider().metadata(&restore).unwrap();
        let other = service
            .provider()
            .metadata(&Location::parse("other.txt").unwrap())
            .unwrap();
        let (trash, _) = service.trash(&source, Actor::User).unwrap();
        let (other_trash, _) = service.trash(&other, Actor::User).unwrap();
        let stale = [
            service.request_permanent_delete(trash.id).unwrap(),
            service.request_permanent_delete(trash.id).unwrap(),
        ];
        let other_confirmation = service.request_permanent_delete(other_trash.id).unwrap();

        FAIL_DIRECTORY_SYNC.with(|fault| fault.set(true));
        let result = service.restore(trash.id, Actor::User);
        FAIL_DIRECTORY_SYNC.with(|fault| fault.set(false));

        let error = result.unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(error.location, Some(restore.clone()));
        assert_eq!(service.provider().metadata(&restore).unwrap().id, source.id);
        assert_eq!(service.provider().list_trash().unwrap(), vec![other_trash]);
        for challenge in stale {
            assert_eq!(
                service
                    .confirm_permanent_delete(challenge, Actor::User)
                    .unwrap_err()
                    .kind,
                FilesErrorKind::InvalidConfirmation
            );
        }
        service
            .confirm_permanent_delete(other_confirmation, Actor::User)
            .unwrap();
        assert!(service.provider().list_trash().unwrap().is_empty());
        assert_eq!(service.provider().read_file(&restore, 32).unwrap(), b"restore");
    }

    #[test]
    fn partially_applied_permanent_delete_retires_only_its_confirmations() {
        use crate::{Actor, CapabilityGrant, CapabilityRight, CapabilitySet, FilesService};

        let temp = TempSandbox::new();
        fs::write(temp.path().join("delete.txt"), b"delete").unwrap();
        fs::write(temp.path().join("keep.txt"), b"keep").unwrap();
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let grants = CapabilitySet::from_grants(
            [CapabilityRight::Delete, CapabilityRight::PermanentDelete]
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut service = FilesService::new(provider, grants);
        let target = Location::parse("delete.txt").unwrap();
        let keep = Location::parse("keep.txt").unwrap();
        let target_entry = service.provider().metadata(&target).unwrap();
        let keep_entry = service.provider().metadata(&keep).unwrap();
        let (target_trash, _) = service.trash(&target_entry, Actor::User).unwrap();
        let (keep_trash, _) = service.trash(&keep_entry, Actor::User).unwrap();
        let used = service.request_permanent_delete(target_trash.id).unwrap();
        let stale = service.request_permanent_delete(target_trash.id).unwrap();
        let keep_confirmation = service.request_permanent_delete(keep_trash.id).unwrap();
        let stored = service
            .provider()
            .trash
            .iter()
            .find(|item| item.entry.id == target_trash.id)
            .unwrap();
        let payload = temp
            .path()
            .join(INTERNAL_DIR)
            .join(TRASH_DIR)
            .join(&stored.trash_name);
        assert!(payload.is_file());

        FAIL_DIRECTORY_SYNC.with(|fault| fault.set(true));
        let result = service.confirm_permanent_delete(used, Actor::User);
        let sync_attempted = FAIL_DIRECTORY_SYNC.with(|fault| !fault.replace(false));

        assert!(sync_attempted);
        let error = result.unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(error.location, Some(target));
        assert!(!payload.exists());
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.list_trash().unwrap(), vec![keep_trash]);
        assert_eq!(
            service
                .confirm_permanent_delete(stale, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation,
        );
        service
            .confirm_permanent_delete(keep_confirmation, Actor::User)
            .unwrap();
        assert!(service.provider().list_trash().unwrap().is_empty());
    }

    // IDs come from inodes only on Unix.
    #[cfg(unix)]
    #[test]
    fn permanently_deleting_a_folder_forgets_the_tags_inside_it() {
        let temp = TempSandbox::new();
        fs::create_dir_all(temp.path().join("folder/inner")).unwrap();
        for file in ["folder/a.txt", "folder/inner/b.txt", "kept.txt"] {
            fs::write(temp.path().join(file), file).unwrap();
        }
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        for path in ["folder", "folder/a.txt", "folder/inner/b.txt", "kept.txt"] {
            let location = Location::parse(path).unwrap();
            provider.set_tags(&location, &["private".into()]).unwrap();
        }
        let kept = Location::parse("kept.txt").unwrap();
        let kept_id = provider.metadata(&kept).unwrap().id;
        let trashed = provider.trash(&Location::parse("folder").unwrap()).unwrap();
        provider.permanently_delete(trashed.id).unwrap();

        // A new file may get any inode that the folder used.
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.tags.keys().copied().collect::<Vec<_>>(), [kept_id]);
        assert_eq!(reopened.metadata(&kept).unwrap().tags, ["private"]);
    }

    /// A tagged folder in the trash, with a tagged file in it and another one
    /// that stays outside.
    #[cfg(unix)]
    fn tagged_folder_in_trash(temp: &TempSandbox) -> (SandboxProvider, ResourceId) {
        fs::create_dir(temp.path().join("folder")).unwrap();
        for file in ["folder/inside.txt", "outside.txt"] {
            fs::write(temp.path().join(file), file).unwrap();
        }
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        for path in ["folder", "folder/inside.txt", "outside.txt"] {
            let location = Location::parse(path).unwrap();
            provider.set_tags(&location, &["private".into()]).unwrap();
        }
        let folder = Location::parse("folder").unwrap();
        let trashed = provider.trash(&folder).unwrap().id;
        (provider, trashed)
    }

    #[cfg(unix)]
    #[test]
    fn a_permanent_delete_keeps_the_tags_of_a_file_linked_from_elsewhere() {
        let temp = TempSandbox::new();
        fs::create_dir(temp.path().join("folder")).unwrap();
        fs::write(temp.path().join("linked.txt"), b"linked").unwrap();
        fs::hard_link(
            temp.path().join("linked.txt"),
            temp.path().join("folder/linked.txt"),
        )
        .unwrap();
        // Both links of this one go with the folder.
        fs::write(temp.path().join("folder/a.txt"), b"twice").unwrap();
        fs::hard_link(
            temp.path().join("folder/a.txt"),
            temp.path().join("folder/b.txt"),
        )
        .unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        for path in ["linked.txt", "folder/a.txt"] {
            let location = Location::parse(path).unwrap();
            provider.set_tags(&location, &["private".into()]).unwrap();
        }
        let linked = Location::parse("linked.txt").unwrap();
        let linked_id = provider.metadata(&linked).unwrap().id;
        let trashed = provider.trash(&Location::parse("folder").unwrap()).unwrap();
        provider.permanently_delete(trashed.id).unwrap();

        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(
            reopened.tags.keys().copied().collect::<Vec<_>>(),
            [linked_id]
        );
        assert_eq!(reopened.metadata(&linked).unwrap().tags, ["private"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_permanent_delete_removes_nothing_if_the_tags_cannot_be_saved() {
        let temp = TempSandbox::new();
        let (mut provider, trashed) = tagged_folder_in_trash(&temp);
        let tags = provider.tags.clone();
        let blocker = temp.path().join(INTERNAL_DIR).join(TEMP_TAG_INDEX_FILE);
        fs::create_dir(&blocker).unwrap();
        provider.permanently_delete(trashed).unwrap_err();
        assert_eq!(provider.tags, tags);
        fs::remove_dir(&blocker).unwrap();

        let mut reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.tags, tags);
        reopened.restore(trashed).unwrap();
        for path in ["folder", "folder/inside.txt", "outside.txt"] {
            let entry = reopened.metadata(&Location::parse(path).unwrap()).unwrap();
            assert_eq!(entry.tags, ["private"], "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn deleted_files_leave_no_tags_if_the_trash_index_cannot_be_saved() {
        let temp = TempSandbox::new();
        let (mut provider, trashed) = tagged_folder_in_trash(&temp);
        let outside = Location::parse("outside.txt").unwrap();
        let outside_id = provider.metadata(&outside).unwrap().id;
        let blocker = temp.path().join(INTERNAL_DIR).join(TEMP_INDEX_FILE);
        fs::create_dir(&blocker).unwrap();
        let error = provider.permanently_delete(trashed).unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        fs::remove_dir(&blocker).unwrap();

        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(
            reopened.tags.keys().copied().collect::<Vec<_>>(),
            [outside_id]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_partial_permanent_delete_keeps_only_the_tags_of_what_is_left() {
        let temp = TempSandbox::new();
        let folder = Location::parse("folder").unwrap();
        fs::create_dir(temp.path().join("folder")).unwrap();
        fs::write(temp.path().join("folder/body.txt"), b"body").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        for path in ["folder", "folder/body.txt"] {
            let location = Location::parse(path).unwrap();
            provider.set_tags(&location, &["private".into()]).unwrap();
        }
        let trashed = provider.trash(&folder).unwrap();
        FAIL_REMOVE_TREE_AFTER_FIRST.with(|fault| fault.set(true));
        let error = provider.permanently_delete(trashed.id).unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PartialFailure);

        let mut reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(
            reopened.tags.keys().copied().collect::<Vec<_>>(),
            [trashed.id]
        );
        assert_eq!(reopened.restore(trashed.id).unwrap().tags, ["private"]);
    }

    #[test]
    fn partial_folder_permanent_delete_reports_partial_failure() {
        use crate::{Actor, CapabilityGrant, CapabilityRight, CapabilitySet, FilesService};

        let temp = TempSandbox::new();
        let folder = Location::parse("folder").unwrap();
        let folder_path = temp.path().join(folder.as_str());
        fs::create_dir(&folder_path).unwrap();
        fs::write(folder_path.join("body.txt"), b"body").unwrap();
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let grants = CapabilitySet::from_grants(
            [CapabilityRight::Delete, CapabilityRight::PermanentDelete]
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut service = FilesService::new(provider, grants);
        let folder_entry = service.provider().metadata(&folder).unwrap();
        let (folder_trash, _) = service.trash(&folder_entry, Actor::User).unwrap();
        let used = service.request_permanent_delete(folder_trash.id).unwrap();
        let stale = service.request_permanent_delete(folder_trash.id).unwrap();
        let stored = service
            .provider()
            .trash
            .iter()
            .find(|item| item.entry.id == folder_trash.id)
            .unwrap();
        let payload = temp
            .path()
            .join(INTERNAL_DIR)
            .join(TRASH_DIR)
            .join(&stored.trash_name);

        FAIL_REMOVE_TREE_AFTER_FIRST.with(|fault| fault.set(true));
        let result = service.confirm_permanent_delete(used, Actor::User);
        let injection_not_consumed =
            FAIL_REMOVE_TREE_AFTER_FIRST.with(|fault| fault.replace(false));
        assert!(
            !injection_not_consumed,
            "injected failure did not run: {result:?}"
        );
        let error = result.unwrap_err();

        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(error.location, Some(folder));
        assert!(payload.is_dir());
        assert!(!payload.join("body.txt").exists());
        assert_eq!(service.provider().list_trash().unwrap(), vec![folder_trash]);
        assert_eq!(
            service
                .confirm_permanent_delete(stale, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation,
        );
    }

    #[test]
    fn restore_readback_failure_reports_partial_failure_at_target() {
        let target = Location::parse("restored.txt").unwrap();
        let failure = FilesError::new(FilesErrorKind::ProviderFailure).at(target.clone());

        let error = restore_readback(Err(failure), &target).unwrap_err();

        assert_eq!(error.kind, FilesErrorKind::PartialFailure);
        assert_eq!(error.location, Some(target));
    }

    #[test]
    fn rename_with_missing_readback_reports_partial_failure_and_retains_identity() {
        let temp = TempSandbox::new();
        let source = Location::parse("before.txt").unwrap();
        let new_name = FileName::parse("after.txt").unwrap();
        let target = Location::root().join(&new_name);
        fs::write(temp.path().join(source.as_str()), b"original bytes").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        #[cfg(unix)]
        let original = provider.metadata(&source).unwrap().id;
        FAIL_ENTRY_READBACK.set(true);
        let failure = provider.rename(&source, &new_name).unwrap_err();
        assert_eq!(failure.kind, FilesErrorKind::PartialFailure);
        assert_eq!(failure.location, Some(target.clone()));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(
            reopened.metadata(&source).unwrap_err().kind,
            FilesErrorKind::NotFound
        );
        #[cfg(unix)]
        assert_eq!(reopened.metadata(&target).unwrap().id, original);
        assert_eq!(reopened.read_file(&target, 32).unwrap(), b"original bytes");
    }

    #[test]
    fn move_with_missing_readback_reports_partial_failure_at_the_new_parent() {
        let temp = TempSandbox::new();
        let source = Location::parse("source.txt").unwrap();
        let parent = Location::parse("archive").unwrap();
        let name = FileName::parse("moved.txt").unwrap();
        let target = parent.join(&name);
        fs::write(temp.path().join(source.as_str()), b"move fixture").unwrap();
        fs::create_dir(temp.path().join(parent.as_str())).unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        #[cfg(unix)]
        let original = provider.metadata(&source).unwrap().id;
        FAIL_ENTRY_READBACK.set(true);
        let failure = provider.move_item(&source, &parent, &name).unwrap_err();
        assert_eq!(failure.kind, FilesErrorKind::PartialFailure);
        assert_eq!(failure.location, Some(target.clone()));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(
            reopened.metadata(&source).unwrap_err().kind,
            FilesErrorKind::NotFound
        );
        #[cfg(unix)]
        assert_eq!(reopened.metadata(&target).unwrap().id, original);
        assert_eq!(reopened.read_file(&target, 32).unwrap(), b"move fixture");
    }

    #[test]
    fn copy_with_missing_readback_reports_partial_failure_and_preserves_both_files() {
        let temp = TempSandbox::new();
        let source = Location::parse("before.txt").unwrap();
        let name = FileName::parse("copy.txt").unwrap();
        let target = Location::root().join(&name);
        fs::write(temp.path().join(source.as_str()), b"copy fixture").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let original = provider.metadata(&source).unwrap().id;
        FAIL_ENTRY_READBACK.set(true);
        let failure = provider
            .copy(&source, &Location::root(), &name, &CancellationToken::new())
            .unwrap_err();
        assert_eq!(failure.kind, FilesErrorKind::PartialFailure);
        assert_eq!(failure.location, Some(target.clone()));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.metadata(&source).unwrap().id, original);
        assert_ne!(reopened.metadata(&target).unwrap().id, original);
        assert_eq!(reopened.read_file(&source, 32).unwrap(), b"copy fixture");
        assert_eq!(reopened.read_file(&target, 32).unwrap(), b"copy fixture");
    }

    #[test]
    fn restore_as_with_missing_readback_keeps_the_restored_file() {
        let temp = TempSandbox::new();
        let source = Location::parse("before.txt").unwrap();
        let target = Location::parse("archive/restored.txt").unwrap();
        fs::write(temp.path().join(source.as_str()), b"restore fixture").unwrap();
        fs::create_dir(temp.path().join("archive")).unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let trashed = provider.trash(&source).unwrap();
        FAIL_ENTRY_READBACK.set(true);
        let failure = provider.restore_to(trashed.id, &target).unwrap_err();
        assert_eq!(failure.kind, FilesErrorKind::PartialFailure);
        assert_eq!(failure.location, Some(target.clone()));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert!(reopened.list_trash().unwrap().is_empty());
        #[cfg(unix)]
        assert_eq!(reopened.metadata(&target).unwrap().id, trashed.id);
        assert_eq!(reopened.read_file(&target, 32).unwrap(), b"restore fixture");
    }

    #[test]
    fn legacy_metadata_index_read_limit_keeps_ordinary_files_available() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"fixture").unwrap();
        let internal_path = temp.path().join(INTERNAL_DIR);
        fs::create_dir(&internal_path).unwrap();
        let internal = Dir::open_ambient_dir(&internal_path, cap_std::ambient_authority()).unwrap();
        for name in [INDEX_FILE, TAG_INDEX_FILE] {
            internal
                .write(name, vec![b'x'; MAX_LEGACY_INDEX_BYTES])
                .unwrap();
            let IndexText::Present(contents) = read_metadata_index(&internal, name).unwrap() else {
                panic!("exact legacy limit must be readable");
            };
            assert_eq!(contents.len(), MAX_LEGACY_INDEX_BYTES);
            assert!(index_mode(&contents) == IndexMode::LegacyReadOnly);
            fs::OpenOptions::new()
                .write(true)
                .open(internal_path.join(name))
                .unwrap()
                .set_len(MAX_LEGACY_INDEX_BYTES as u64 + 1)
                .unwrap();
            assert!(matches!(
                read_metadata_index(&internal, name).unwrap(),
                IndexText::OverRecoveryLimit
            ));
        }
        let provider = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(provider.list(&Location::root()).unwrap().len(), 1);
        assert_eq!(
            provider
                .read_file(&Location::parse("item").unwrap(), 32)
                .unwrap(),
            b"fixture"
        );
        assert_eq!(
            provider.list_trash().unwrap_err().kind,
            FilesErrorKind::FileTooLarge
        );
    }

    #[test]
    fn search_reports_unavailable_legacy_tags_without_hiding_ordinary_files() {
        use std::fmt::Write as _;

        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"fixture").unwrap();
        let location = Location::parse("item").unwrap();
        let root = Location::root();
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let entry = provider.metadata(&location).unwrap();
        drop(provider);

        let internal = temp.path().join(INTERNAL_DIR);
        fs::create_dir(&internal).unwrap();
        let tags_path = internal.join(TAG_INDEX_FILE);
        let mut index = format!("{}\t{}\n", entry.id, hex_encode(b"legacy-only"));
        let mut id = 1u128 << 120;
        while index.len() <= MAX_LEGACY_INDEX_BYTES {
            writeln!(index, "{id:032x}\t6f6c64").unwrap();
            id += 1;
        }
        fs::write(&tags_path, &index).unwrap();

        let provider = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(provider.list(&root).unwrap().len(), 1);
        assert_eq!(provider.read_file(&location, 32).unwrap(), b"fixture");
        let search = crate::FilesSearchProvider::default();
        let mut denied = crate::FilesService::new(provider, crate::CapabilitySet::default());
        assert!(search.search(&mut denied, &root, "legacy-only", 1).unwrap().is_empty());

        let provider = SandboxProvider::new(temp.path()).unwrap();
        let grants = crate::CapabilitySet::from_grants([
            crate::CapabilityGrant::allow(root.clone(), crate::CapabilityRight::Enumerate),
            crate::CapabilityGrant::allow(root.clone(), crate::CapabilityRight::Read),
        ]);
        let mut service = crate::FilesService::new(provider, grants);
        assert_eq!(
            search.search(&mut service, &root, "legacy-only", 1)
                .unwrap_err()
                .kind,
            FilesErrorKind::FileTooLarge,
        );
        assert_eq!(fs::read_to_string(tags_path).unwrap(), index);
    }

    #[test]
    fn oversized_legacy_metadata_keeps_the_workspace_and_indexes_readable() {
        use std::fmt::Write as _;

        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"fixture").unwrap();
        fs::write(temp.path().join("old"), b"trash fixture").unwrap();
        let location = Location::parse("item").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let item = provider.metadata(&location).unwrap();
        let trash = provider.trash(&Location::parse("old").unwrap()).unwrap();
        drop(provider);

        let internal = temp.path().join(INTERNAL_DIR);
        let tags_path = internal.join(TAG_INDEX_FILE);
        let trash_path = internal.join(INDEX_FILE);
        let tags = (0..33)
            .map(|index| format!("old-tag-{index}"))
            .collect::<Vec<_>>();
        let encoded = tags
            .iter()
            .map(|tag| hex_encode(tag.as_bytes()))
            .collect::<Vec<_>>()
            .join(",");
        let mut tags_index = format!("{}\t{encoded}\n", item.id);
        let mut trash_index = fs::read_to_string(&trash_path).unwrap();
        let mut id = 1u128 << 120;
        while tags_index.len() <= MAX_METADATA_INDEX_BYTES
            || trash_index.len() <= MAX_METADATA_INDEX_BYTES
        {
            writeln!(tags_index, "{id:032x}\t6f6c64").unwrap();
            let name = hex_encode(format!("{id}-0").as_bytes());
            writeln!(trash_index, "{id:032x}\t0\tf\t1\t6974656d\t{name}").unwrap();
            id += 1;
        }
        fs::write(&tags_path, &tags_index).unwrap();
        fs::write(&trash_path, &trash_index).unwrap();

        let mut reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.list(&Location::root()).unwrap().len(), 1);
        assert_eq!(reopened.metadata(&location).unwrap().tags, tags);
        assert_eq!(reopened.list_trash().unwrap(), vec![trash.clone()]);
        for rejected in [
            reopened.set_tags(&location, &["new".into()]).unwrap_err(),
            reopened.trash(&location).unwrap_err(),
            reopened.restore(trash.id).unwrap_err(),
            reopened.permanently_delete(trash.id).unwrap_err(),
        ] {
            assert_eq!(rejected.kind, FilesErrorKind::ReadOnly);
        }
        assert_eq!(reopened.read_file(&location, 32).unwrap(), b"fixture");
        assert_eq!(fs::read_to_string(tags_path).unwrap(), tags_index);
        assert_eq!(fs::read_to_string(trash_path).unwrap(), trash_index);
    }

    #[test]
    fn new_tag_update_above_the_write_limit_keeps_the_committed_index() {
        use std::fmt::Write as _;

        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"fixture").unwrap();
        let internal = temp.path().join(INTERNAL_DIR);
        fs::create_dir(&internal).unwrap();
        let index_path = internal.join(TAG_INDEX_FILE);
        let mut original = String::new();
        // Inodes that no fixture file has.
        let mut id = 1u128 << 63;
        while original.len() < MAX_METADATA_INDEX_BYTES - 64 {
            writeln!(original, "{id:032x}\t6f6c64").unwrap();
            id += 1;
        }
        fs::write(&index_path, &original).unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let location = Location::parse("item").unwrap();

        let failure = provider.set_tags(&location, &["x".repeat(64)]).unwrap_err();
        assert_eq!(failure.kind, FilesErrorKind::ProviderFailure);
        assert!(provider.metadata(&location).unwrap().tags.is_empty());
        assert_eq!(fs::read_to_string(index_path).unwrap(), original);
    }

    #[test]
    fn sandbox_tag_validation_preserves_previously_saved_tags() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"fixture").unwrap();
        let location = Location::parse("item").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let tags = (0..crate::model::MAX_TAGS_PER_RESOURCE)
            .map(|index| format!("tag-{index}"))
            .collect::<Vec<_>>();
        provider.set_tags(&location, &tags).unwrap();
        let mut too_many = tags.clone();
        too_many.push("extra".into());
        let duplicates = ["tag-0".into(), " tag-0 ".into()];
        for invalid in [too_many.as_slice(), duplicates.as_slice()] {
            assert_eq!(
                provider.set_tags(&location, invalid).unwrap_err().kind,
                FilesErrorKind::InvalidName
            );
        }
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.metadata(&location).unwrap().tags, tags);
    }

    #[test]
    fn tag_index_reopens_a_crlf_row_and_a_final_row_without_a_newline() {
        let temp = TempSandbox::new();
        let internal = temp.path().join(INTERNAL_DIR);
        fs::create_dir(&internal).unwrap();
        fs::write(internal.join(TAG_INDEX_FILE), b"1\t616263\r\n2\t646566").unwrap();
        let internal = Dir::open_ambient_dir(&internal, cap_std::ambient_authority()).unwrap();
        let (index, _) = load_tags_index(&internal).unwrap();
        let tags = index.values().collect::<Vec<_>>();
        assert_eq!(tags, [&["abc"], &["def"]]);
    }

    #[test]
    fn buffered_tag_index_writer_preserves_v1_bytes_and_reopens_japanese_tags() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"item").unwrap();
        let location = Location::parse("item").unwrap();
        let tags = ["日本語".into(), "work".into()];
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let entry = provider.set_tags(&location, &tags).unwrap();
        let index = temp.path().join(INTERNAL_DIR).join(TAG_INDEX_FILE);
        assert_eq!(
            fs::read_to_string(index).unwrap(),
            format!("{}\te697a5e69cace8aa9e,776f726b\n", entry.id)
        );
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.metadata(&location).unwrap().tags, tags);
    }

    /// The tag index as a boot that numbered the volume `device` saved it.
    #[cfg(unix)]
    fn renumber_saved_tags(path: &Path, device: u64) -> String {
        let renumbered = fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|row| format!("{device:016x}{}\n", &row[16..]))
            .collect::<String>();
        fs::write(path, &renumbered).unwrap();
        renumbered
    }

    #[cfg(unix)]
    #[test]
    fn saved_tags_survive_a_new_device_number_and_stay_editable() {
        let temp = TempSandbox::new();
        let locations = ["first", "second"].map(|name| {
            fs::write(temp.path().join(name), name).unwrap();
            Location::parse(name).unwrap()
        });
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        for location in &locations {
            provider.set_tags(location, &["before".into()]).unwrap();
        }
        let device = (provider.metadata(&locations[0]).unwrap().id.0 >> 64) as u64;
        drop(provider);
        let index = temp.path().join(INTERNAL_DIR).join(TAG_INDEX_FILE);
        let saved = renumber_saved_tags(&index, device.wrapping_add(1));

        let mut reopened = SandboxProvider::new(temp.path()).unwrap();
        for location in &locations {
            assert_eq!(reopened.metadata(location).unwrap().tags, ["before"]);
        }
        // Reading alone does not rewrite the saved index.
        assert_eq!(fs::read_to_string(&index).unwrap(), saved);

        // Removing one tag removes the earlier boot's row with it.
        reopened.set_tags(&locations[0], &[]).unwrap();
        renumber_saved_tags(&index, device.wrapping_add(2));
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert!(reopened.metadata(&locations[0]).unwrap().tags.is_empty());
        assert_eq!(reopened.metadata(&locations[1]).unwrap().tags, ["before"]);
    }

    #[cfg(unix)]
    #[test]
    fn deleting_trash_from_before_a_new_device_number_forgets_its_tags() {
        let temp = TempSandbox::new();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        for name in ["gone", "kept"] {
            fs::write(temp.path().join(name), name).unwrap();
            let location = Location::parse(name).unwrap();
            provider.set_tags(&location, &["private".into()]).unwrap();
        }
        let id = provider
            .trash(&Location::parse("gone").unwrap())
            .unwrap()
            .id;
        drop(provider);
        // The tags move to the current number when read; the trash row does not.
        let earlier_device = ((id.0 >> 64) as u64).wrapping_add(1);
        let internal = temp.path().join(INTERNAL_DIR);
        for index in [TAG_INDEX_FILE, INDEX_FILE] {
            renumber_saved_tags(&internal.join(index), earlier_device);
        }

        let mut reopened = SandboxProvider::new(temp.path()).unwrap();
        let trashed = reopened.list_trash().unwrap()[0].id;
        assert_ne!(trashed, id);
        reopened.permanently_delete(trashed).unwrap();
        // A new file may get the deleted file's inode, and would show its tag.
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        let kept = reopened
            .metadata(&Location::parse("kept").unwrap())
            .unwrap();
        assert_eq!(kept.tags, ["private"]);
        assert_eq!(reopened.tags.keys().copied().collect::<Vec<_>>(), [kept.id]);
    }

    #[cfg(unix)]
    #[test]
    fn tags_saved_under_the_current_device_number_win_over_earlier_ones() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"item").unwrap();
        let location = Location::parse("item").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let entry = provider.set_tags(&location, &["now".into()]).unwrap();
        drop(provider);
        let index = temp.path().join(INTERNAL_DIR).join(TAG_INDEX_FILE);
        let current = fs::read_to_string(&index).unwrap();
        // An earlier version left one row for each device number.
        for device in [0, u64::MAX] {
            let earlier = ResourceId((u128::from(device) << 64) | u128::from(entry.id.0 as u64));
            let row = format!("{earlier}\t{}\n", hex_encode(b"earlier"));
            for rows in [format!("{row}{current}"), format!("{current}{row}")] {
                fs::write(&index, rows).unwrap();
                let reopened = SandboxProvider::new(temp.path()).unwrap();
                assert_eq!(reopened.metadata(&location).unwrap().tags, ["now"]);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn tags_that_differ_between_earlier_device_numbers_are_kept_until_set_or_deleted() {
        let temp = TempSandbox::new();
        let locations = ["unclear", "agreed", "other"].map(|name| {
            fs::write(temp.path().join(name), name).unwrap();
            Location::parse(name).unwrap()
        });
        let [unclear, agreed, other] = &locations;
        let provider = SandboxProvider::new(temp.path()).unwrap();
        let ids = [unclear, agreed].map(|item| provider.metadata(item).unwrap().id);
        drop(provider);
        let row = |device: u64, id: ResourceId, tag: &str| {
            let id = ResourceId((u128::from(device) << 64) | u128::from(id.0 as u64));
            format!("{id}\t{}\n", hex_encode(tag.as_bytes()))
        };
        let differing = [row(1, ids[0], "one"), row(u64::MAX, ids[0], "two")];
        let agreeing = [row(1, ids[1], "same"), row(u64::MAX, ids[1], "same")];
        let saved = [differing.concat(), agreeing.concat()].concat();
        let index = temp.path().join(INTERNAL_DIR).join(TAG_INDEX_FILE);
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        fs::write(&index, &saved).unwrap();
        let has_row = |row: &String| fs::read_to_string(&index).unwrap().contains(row.as_str());

        // Neither row is chosen, and editing another file keeps both.
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        assert!(provider.metadata(unclear).unwrap().tags.is_empty());
        assert_eq!(provider.metadata(agreed).unwrap().tags, ["same"]);
        provider.set_tags(other, &["new".into()]).unwrap();
        assert!(differing.iter().all(has_row));
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        assert!(provider.metadata(unclear).unwrap().tags.is_empty());

        // Setting the tags settles it, for later device numbers too.
        provider.set_tags(unclear, &["set".into()]).unwrap();
        assert!(!differing.iter().any(has_row));
        drop(provider);

        // Deleting the file forgets both rows, or a new file could show one.
        fs::write(&index, &saved).unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let id = provider.trash(unclear).unwrap().id;
        provider.permanently_delete(id).unwrap();
        assert!(!differing.iter().any(has_row));
        let provider = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(provider.metadata(agreed).unwrap().tags, ["same"]);
    }

    #[test]
    fn save_crash_tags_require_directory_sync_after_index_replacement() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("item"), b"item").unwrap();
        let location = Location::parse("item").unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        provider.set_tags(&location, &["old".into()]).unwrap();

        FAIL_DIRECTORY_SYNC.with(|flag| flag.set(true));
        let result = provider.set_tags(&location, &["new".into()]);
        let sync_attempted = FAIL_DIRECTORY_SYNC.with(|flag| !flag.replace(false));
        assert!(sync_attempted);
        assert_eq!(result.unwrap_err().kind, FilesErrorKind::PartialFailure);
        assert_eq!(provider.metadata(&location).unwrap().tags, ["new"]);
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.metadata(&location).unwrap().tags, ["new"]);
    }

    #[test]
    fn trash_index_reopens_legacy_line_endings_without_rewriting_the_index() {
        let temp = TempSandbox::new();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let mut trashed = Vec::new();
        for (name, contents) in [("first", b"first".as_slice()), ("記録", b"second")] {
            fs::write(temp.path().join(name), contents).unwrap();
            let source = Location::parse(name).unwrap();
            trashed.push((provider.trash(&source).unwrap(), contents));
        }
        drop(provider);

        let index = temp.path().join(INTERNAL_DIR).join(INDEX_FILE);
        let legacy = fs::read_to_string(&index)
            .unwrap()
            .lines()
            .collect::<Vec<_>>()
            .join("\r\n");
        fs::write(&index, &legacy).unwrap();
        let mut reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.list_trash().unwrap().len(), trashed.len());
        assert_eq!(fs::read_to_string(&index).unwrap(), legacy);
        for (item, contents) in trashed {
            let entry = reopened.restore(item.id).unwrap();
            assert_eq!(entry.id, item.id);
            assert_eq!(
                reopened.read_file(&entry.child_location(), 32).unwrap(),
                contents
            );
        }
    }

    #[test]
    fn save_crash_trash_index_failure_leaves_original_in_place() {
        let temp = TempSandbox::new();
        fs::create_dir(temp.path().join("folder")).unwrap();
        fs::write(temp.path().join("folder/item"), b"original").unwrap();
        let internal = temp.path().join(INTERNAL_DIR);
        fs::create_dir_all(internal.join(TRASH_DIR)).unwrap();
        fs::create_dir(internal.join(TEMP_INDEX_FILE)).unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();
        let location = Location::parse("folder/item").unwrap();

        assert!(provider.trash(&location).is_err());
        drop(provider);
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert!(reopened.list_trash().unwrap().is_empty());
        assert_eq!(
            fs::read(temp.path().join("folder/item")).unwrap(),
            b"original"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_crash_trash_rejects_a_second_link_before_writing_a_duplicate_row() {
        let temp = TempSandbox::new();
        fs::write(temp.path().join("first"), b"original").unwrap();
        fs::hard_link(temp.path().join("first"), temp.path().join("second")).unwrap();
        let mut provider = SandboxProvider::new(temp.path()).unwrap();

        let original = provider.trash(&Location::parse("first").unwrap()).unwrap();
        let error = provider
            .trash(&Location::parse("second").unwrap())
            .unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::Conflict);
        assert_eq!(fs::read(temp.path().join("second")).unwrap(), b"original");
        let reopened = SandboxProvider::new(temp.path()).unwrap();
        assert_eq!(reopened.list_trash().unwrap(), [original]);
    }

    #[test]
    fn save_crash_trash_move_keeps_index_and_payload_consistent_on_reopen() {
        for (step, moved) in [("before trash move", false), ("after trash move", true)] {
            let temp = TempSandbox::new();
            fs::create_dir(temp.path().join("folder")).unwrap();
            fs::write(temp.path().join("folder/item"), b"original").unwrap();
            let location = Location::parse("folder/item").unwrap();
            let mut provider = SandboxProvider::new(temp.path()).unwrap();
            let original = provider.metadata(&location).unwrap();

            INTERRUPT_AT.with(|selected| selected.set(Some(step)));
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                provider.trash(&location)
            }));
            assert!(result.is_err(), "{step}");
            drop(provider);

            let mut reopened = SandboxProvider::new(temp.path()).unwrap();
            let entries = reopened.list_trash().unwrap();
            if moved {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].original_location, location);
                assert_eq!(entries[0].id, original.id);
                reopened.restore(entries[0].id).unwrap();
            } else {
                assert!(entries.is_empty());
            }
            assert_eq!(
                fs::read(temp.path().join("folder/item")).unwrap(),
                b"original"
            );
        }
    }
}

fn sync_directory_change(directory: &Dir, location: &Location) -> Result<(), FilesError> {
    #[cfg(test)]
    if save_crash_tests::FAIL_DIRECTORY_SYNC.with(|flag| flag.replace(false)) {
        return Err(FilesError::new(FilesErrorKind::PartialFailure).at(location.clone()));
    }
    #[cfg(target_os = "linux")]
    {
        sync_directory_change_with(directory, location, File::sync_all)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (directory, location);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn sync_directory_change_with(
    directory: &Dir,
    location: &Location,
    sync: impl FnOnce(&File) -> std::io::Result<()>,
) -> Result<(), FilesError> {
    open_directory_relative(directory, ".")
        .and_then(|opened| sync(&opened.into_std_file()).map_err(map_io_error))
        .map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(location.clone()))
}

fn is_internal_component(value: &str) -> bool {
    value.eq_ignore_ascii_case(INTERNAL_DIR)
}

#[cfg(unix)]
pub(crate) fn ensure_close_on_exec(root: &File) -> Result<(), FilesError> {
    let flags = rustix::io::fcntl_getfd(root).map_err(map_rustix_error)?;
    if !flags.contains(rustix::io::FdFlags::CLOEXEC) {
        rustix::io::fcntl_setfd(root, flags | rustix::io::FdFlags::CLOEXEC)
            .map_err(map_rustix_error)?;
    }
    Ok(())
}

fn ensure_mount_metadata(
    root_device: Option<u64>,
    metadata: &cap_std::fs::Metadata,
) -> Result<(), FilesError> {
    #[cfg(unix)]
    if root_device.is_some_and(|device| metadata.dev() != device) {
        return Err(FilesError::new(FilesErrorKind::SandboxEscape));
    }
    #[cfg(not(unix))]
    let _ = (root_device, metadata);
    Ok(())
}

fn ensure_mount_path(
    root_device: Option<u64>,
    root_mount_id: Option<u64>,
    parent: &Dir,
    name: &str,
    metadata: &cap_std::fs::Metadata,
) -> Result<(), FilesError> {
    ensure_mount_metadata(root_device, metadata)?;
    #[cfg(target_os = "linux")]
    if Some(linux_mount_id_at(parent, name)?) != root_mount_id {
        return Err(FilesError::new(FilesErrorKind::SandboxEscape));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (root_mount_id, parent, name);
    Ok(())
}

fn ensure_mount_handle(
    root_device: Option<u64>,
    root_mount_id: Option<u64>,
    directory: &Dir,
) -> Result<(), FilesError> {
    let metadata = directory.dir_metadata().map_err(map_io_error)?;
    ensure_mount_metadata(root_device, &metadata)?;
    #[cfg(target_os = "linux")]
    if Some(linux_mount_id_for_handle(directory)?) != root_mount_id {
        return Err(FilesError::new(FilesErrorKind::SandboxEscape));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = root_mount_id;
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_mount_id_for_handle<Fd: rustix::fd::AsFd>(fd: Fd) -> Result<u64, FilesError> {
    let stat = rustix::fs::statx(
        fd,
        "",
        rustix::fs::AtFlags::EMPTY_PATH,
        rustix::fs::StatxFlags::MNT_ID,
    )
    .map_err(map_rustix_error)?;
    if stat.stx_mask & rustix::fs::StatxFlags::MNT_ID.bits() == 0 {
        return Err(FilesError::new(FilesErrorKind::ProviderUnavailable));
    }
    Ok(stat.stx_mnt_id)
}

#[cfg(target_os = "linux")]
fn linux_mount_id_at(parent: &Dir, name: &str) -> Result<u64, FilesError> {
    let stat = rustix::fs::statx(
        parent,
        name,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        rustix::fs::StatxFlags::MNT_ID,
    )
    .map_err(map_rustix_error)?;
    if stat.stx_mask & rustix::fs::StatxFlags::MNT_ID.bits() == 0 {
        return Err(FilesError::new(FilesErrorKind::ProviderUnavailable));
    }
    Ok(stat.stx_mnt_id)
}

#[cfg(target_os = "linux")]
const LINUX_FILES_RESOLVE: rustix::fs::ResolveFlags = rustix::fs::ResolveFlags::BENEATH
    .union(rustix::fs::ResolveFlags::NO_MAGICLINKS)
    .union(rustix::fs::ResolveFlags::NO_SYMLINKS)
    .union(rustix::fs::ResolveFlags::NO_XDEV);

// Fail closed on Linux when openat2 is unavailable; cap-std's fallback does
// not request the same no-symlink/no-mount resolution constraints.
#[cfg(target_os = "linux")]
fn open_linux_relative(
    parent: &Dir,
    path: &str,
    flags: rustix::fs::OFlags,
    mode: rustix::fs::Mode,
) -> Result<File, FilesError> {
    let file = rustix::fs::openat2(
        parent,
        path,
        flags | rustix::fs::OFlags::CLOEXEC,
        mode,
        LINUX_FILES_RESOLVE,
    )
    .map_err(map_linux_openat2_error)?;
    Ok(File::from(file))
}

#[cfg(target_os = "linux")]
fn map_linux_openat2_error(error: rustix::io::Errno) -> FilesError {
    let kind = match error {
        rustix::io::Errno::LOOP => FilesErrorKind::SymlinkNotAllowed,
        rustix::io::Errno::XDEV => FilesErrorKind::SandboxEscape,
        rustix::io::Errno::NOENT => FilesErrorKind::NotFound,
        rustix::io::Errno::NOTDIR => FilesErrorKind::NotDirectory,
        rustix::io::Errno::NOSYS | rustix::io::Errno::INVAL => FilesErrorKind::ProviderUnavailable,
        other => return map_rustix_error(other),
    };
    FilesError::new(kind)
}

fn open_directory_relative(parent: &Dir, path: &str) -> Result<Dir, FilesError> {
    #[cfg(target_os = "linux")]
    {
        let file = open_linux_relative(
            parent,
            path,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
            rustix::fs::Mode::empty(),
        )?;
        Ok(Dir::from_std_file(file))
    }
    #[cfg(not(target_os = "linux"))]
    {
        parent.open_dir(path).map_err(map_io_error)
    }
}

fn open_read_file(parent: &Dir, path: &str) -> Result<CapFile, FilesError> {
    #[cfg(target_os = "linux")]
    {
        let file = open_linux_relative(
            parent,
            path,
            rustix::fs::OFlags::RDONLY,
            rustix::fs::Mode::empty(),
        )?;
        Ok(CapFile::from_std(file))
    }
    #[cfg(not(target_os = "linux"))]
    {
        parent.open(path).map_err(map_io_error)
    }
}

fn open_write_file(parent: &Dir, path: &str) -> Result<CapFile, FilesError> {
    #[cfg(target_os = "linux")]
    {
        let file = open_linux_relative(
            parent,
            path,
            rustix::fs::OFlags::WRONLY,
            rustix::fs::Mode::empty(),
        )?;
        Ok(CapFile::from_std(file))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut options = OpenOptions::new();
        options.write(true);
        parent.open_with(path, &options).map_err(map_io_error)
    }
}

fn create_new_write_file(parent: &Dir, path: &str) -> Result<CapFile, FilesError> {
    #[cfg(target_os = "linux")]
    {
        let file = open_linux_relative(
            parent,
            path,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::CREATE | rustix::fs::OFlags::EXCL,
            rustix::fs::Mode::from_raw_mode(0o666),
        )?;
        Ok(CapFile::from_std(file))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        parent.open_with(path, &options).map_err(map_io_error)
    }
}

#[cfg(unix)]
fn map_rustix_error(error: rustix::io::Errno) -> FilesError {
    map_io_error(std::io::Error::from(error))
}

fn open_optional_directory_relative(
    parent: &Dir,
    name: &str,
    root_device: Option<u64>,
    root_mount_id: Option<u64>,
) -> Result<Option<Dir>, FilesError> {
    let metadata = match parent.symlink_metadata(name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(map_io_error(error)),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed));
    }
    ensure_mount_path(root_device, root_mount_id, parent, name, &metadata)?;
    let directory = open_directory_relative(parent, name)?;
    ensure_mount_handle(root_device, root_mount_id, &directory)?;
    #[cfg(unix)]
    {
        let opened_metadata = directory.dir_metadata().map_err(map_io_error)?;
        if metadata.dev() != opened_metadata.dev() || metadata.ino() != opened_metadata.ino() {
            return Err(FilesError::new(FilesErrorKind::SandboxEscape));
        }
    }
    Ok(Some(directory))
}

fn ensure_internal_directory(parent: &Dir, name: &str) -> Result<(), FilesError> {
    match parent.symlink_metadata(name) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            Err(FilesError::new(FilesErrorKind::SymlinkNotAllowed))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            parent.create_dir(name).map_err(map_io_error)?;
            sync_directory_change(parent, &Location::root())
        }
        Err(error) => Err(map_io_error(error)),
    }
}

fn load_trash_index(
    internal: &Dir,
    trash: Option<&Dir>,
    root_device: Option<u64>,
    root_mount_id: Option<u64>,
) -> Result<(Vec<StoredTrash>, IndexMode), FilesError> {
    let mut dangling = 0;
    let (mut items, mode) = read_trash_index(internal, trash, &mut dangling)?;
    if mode == IndexMode::OverRecoveryLimit {
        return Ok((items, mode));
    }
    let live_count = items.len();
    let Some(trash) = trash else {
        report_trash_recovery(0, dangling);
        return Ok((items, mode));
    };
    let names: BTreeSet<_> = items.iter().map(|item| item.trash_name.clone()).collect();
    let mut ids: BTreeSet<_> = items.iter().map(|item| item.entry.id).collect();
    for entry in trash.entries().map_err(map_io_error)? {
        let entry = entry.map_err(map_io_error)?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| valid_trash_name(name)) else {
            continue;
        };
        if names.contains(name) {
            continue;
        }
        let metadata = trash.symlink_metadata(name).map_err(map_io_error)?;
        let kind = if metadata.is_dir() {
            EntryKind::Folder
        } else if metadata.is_file() {
            EntryKind::File
        } else {
            continue;
        };
        ensure_mount_path(root_device, root_mount_id, trash, name, &metadata)?;
        let id = resource_id(Path::new(name), &metadata);
        if !ids.insert(id) {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
        items.push(StoredTrash {
            entry: TrashEntry {
                id,
                original_location: Location::parse(name)?,
                kind,
                size_bytes: metadata.is_file().then_some(metadata.len()),
                deleted_at: name
                    .split_once('-')
                    .and_then(|(_, time)| time.parse().ok())
                    .unwrap_or(0),
            },
            trash_name: name.to_owned(),
        });
    }
    report_trash_recovery(items.len() - live_count, dangling);
    Ok((items, mode))
}

fn report_trash_recovery(recovered: usize, dangling: usize) {
    #[cfg(target_os = "linux")]
    {
        if recovered != 0 {
            let _ = writeln!(
                std::io::stderr().lock(),
                "NAGI_FILES_TRASH_ORPHAN_RECOVERED count={recovered}"
            );
        }
        if dangling != 0 {
            let _ = writeln!(
                std::io::stderr().lock(),
                "NAGI_FILES_TRASH_INDEX_DANGLING count={dangling}"
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (recovered, dangling);
}

fn check_metadata_index_write_size(file: &CapFile) -> Result<(), FilesError> {
    if file.metadata().map_err(map_io_error)?.len() > MAX_METADATA_INDEX_BYTES as u64 {
        return Err(FilesError::new(FilesErrorKind::ProviderFailure));
    }
    Ok(())
}

fn read_metadata_index(internal: &Dir, name: &str) -> Result<IndexText, FilesError> {
    let metadata = match internal.symlink_metadata(name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(IndexText::Missing)
        }
        Err(error) => return Err(map_io_error(error)),
    };
    if !metadata.is_file() {
        return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
    }
    if metadata.len() > MAX_LEGACY_INDEX_BYTES as u64 {
        return Ok(IndexText::OverRecoveryLimit);
    }
    let mut contents = Vec::new();
    open_read_file(internal, name)?
        .take(MAX_LEGACY_INDEX_BYTES as u64 + 1)
        .read_to_end(&mut contents)
        .map_err(map_io_error)?;
    if contents.len() > MAX_LEGACY_INDEX_BYTES {
        return Ok(IndexText::OverRecoveryLimit);
    }
    String::from_utf8(contents)
        .map(IndexText::Present)
        .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))
}

fn read_trash_index(
    internal: &Dir,
    trash: Option<&Dir>,
    dangling: &mut usize,
) -> Result<(Vec<StoredTrash>, IndexMode), FilesError> {
    let contents = match read_metadata_index(internal, INDEX_FILE)? {
        IndexText::Missing => return Ok((Vec::new(), IndexMode::Writable)),
        IndexText::Present(contents) => contents,
        IndexText::OverRecoveryLimit => return Ok((Vec::new(), IndexMode::OverRecoveryLimit)),
    };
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
        let Some(trash) = trash else {
            // A missing directory cannot contain a live trashed object. As in
            // the prior eager-empty-directory behavior, stale rows stay out
            // of the in-memory view and the manifest is not rewritten here.
            *dangling += 1;
            continue;
        };
        let metadata = match trash.symlink_metadata(&trash_name) {
            Ok(metadata) => metadata,
            // A crash after confirmed permanent deletion but before the index
            // update leaves a stale manifest row; omit the missing object.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                *dangling += 1;
                continue;
            }
            Err(error) => return Err(map_io_error(error)),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() && !metadata.is_dir() {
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
    Ok((items, index_mode(&contents)))
}

type TagsIndex = BTreeMap<ResourceId, Vec<String>>;

fn load_tags_index(internal: &Dir) -> Result<(TagsIndex, IndexMode), FilesError> {
    let contents = match read_metadata_index(internal, TAG_INDEX_FILE)? {
        IndexText::Missing => return Ok((BTreeMap::new(), IndexMode::Writable)),
        IndexText::Present(contents) => contents,
        IndexText::OverRecoveryLimit => return Ok((BTreeMap::new(), IndexMode::OverRecoveryLimit)),
    };
    let mut tags_by_id = BTreeMap::new();
    for line in contents.lines() {
        let (id, encoded_tags) = line
            .split_once('\t')
            .ok_or_else(|| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        let id = u128::from_str_radix(id, 16)
            .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
        let mut tags = Vec::new();
        if !encoded_tags.is_empty() {
            for encoded_tag in encoded_tags.split(',') {
                let value = String::from_utf8(hex_decode(encoded_tag)?)
                    .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
                let tag = crate::Tag::parse(&value)
                    .map_err(|_| FilesError::new(FilesErrorKind::CorruptMetadata))?;
                if tags
                    .iter()
                    .any(|existing: &String| existing == tag.as_str())
                {
                    return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
                }
                tags.push(tag.as_str().to_owned());
            }
        }
        if tags_by_id.insert(ResourceId(id), tags).is_some() {
            return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
        }
    }
    #[cfg(unix)]
    let tags_by_id = tags_on_device(
        tags_by_id,
        internal.dir_metadata().map_err(map_io_error)?.dev(),
    );
    Ok((tags_by_id, index_mode(&contents)))
}

/// Saved tags under the number this boot gave the volume that holds them.
///
/// A `ResourceId` starts with the device number, which another disk or kernel
/// can change while the inodes stay. The index and the files it describes are
/// on one volume, so only the inode tells whose tags a row holds. Where earlier
/// boots left several rows for one inode, the row of the current number wins.
/// Without one, rows that agree become one, and rows that differ stay as they
/// are: nothing tells which is newest, so the file shows no tags until its
/// tags are set again.
#[cfg(unix)]
fn tags_on_device(saved: TagsIndex, device: u64) -> TagsIndex {
    let mut rows_by_inode = BTreeMap::<u64, Vec<(ResourceId, Vec<String>)>>::new();
    for (id, values) in saved {
        rows_by_inode
            .entry(id.0 as u64)
            .or_default()
            .push((id, values));
    }
    let mut tags = TagsIndex::new();
    for (inode, mut rows) in rows_by_inode {
        let current = ResourceId((u128::from(device) << 64) | u128::from(inode));
        if let Some(index) = rows.iter().position(|(id, _)| *id == current) {
            tags.insert(current, rows.swap_remove(index).1);
        } else if rows.iter().all(|(_, values)| *values == rows[0].1) {
            tags.insert(current, rows.swap_remove(0).1);
        } else {
            tags.extend(rows);
        }
    }
    tags
}

/// Whether two IDs name one file, whatever number its volume had.
#[cfg(unix)]
fn same_inode(left: ResourceId, right: ResourceId) -> bool {
    left.0 as u64 == right.0 as u64
}

/// IDs come from paths here and hold no device number.
#[cfg(not(unix))]
fn same_inode(left: ResourceId, right: ResourceId) -> bool {
    left == right
}

/// A path-based resource ID is insufficient to prove that two Windows file
/// handles refer to the same object. Missing identity data never compares equal.
fn same_file_identity(left: &cap_std::fs::Metadata, right: &cap_std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(windows)]
    {
        let identity = |metadata: &cap_std::fs::Metadata| {
            metadata.volume_serial_number().zip(metadata.file_index())
        };
        matches!((identity(left), identity(right)), (Some(left), Some(right)) if left == right)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (left, right);
        false
    }
}

fn resource_id(_path: &Path, metadata: &cap_std::fs::Metadata) -> ResourceId {
    #[cfg(unix)]
    {
        ResourceId((u128::from(metadata.dev()) << 64) | u128::from(metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let mut hash = 0xcbf2_9ce4_8422_2325_u128;
        for byte in _path.to_string_lossy().as_bytes() {
            hash ^= u128::from(*byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        ResourceId(hash)
    }
}

fn map_io_error(error: std::io::Error) -> FilesError {
    let kind = match error.kind() {
        std::io::ErrorKind::NotFound => FilesErrorKind::NotFound,
        std::io::ErrorKind::AlreadyExists => FilesErrorKind::AlreadyExists,
        std::io::ErrorKind::PermissionDenied => FilesErrorKind::PermissionDenied,
        std::io::ErrorKind::NotADirectory => FilesErrorKind::NotDirectory,
        std::io::ErrorKind::StorageFull => FilesErrorKind::StorageFull,
        _ => FilesErrorKind::ProviderFailure,
    };
    FilesError::new(kind)
}

#[cfg(all(test, unix))]
#[test]
fn a_full_storage_keeps_its_own_error_kind() {
    let kind = |errno| map_destination_error(std::io::Error::from_raw_os_error(errno)).kind;
    assert_eq!(kind(28), FilesErrorKind::StorageFull); // ENOSPC
    assert_eq!(kind(5), FilesErrorKind::ProviderFailure); // EIO
}

#[cfg(any(target_os = "linux", test))]
fn restore_readback(
    result: Result<FileEntry, FilesError>,
    target: &Location,
) -> Result<FileEntry, FilesError> {
    result.map_err(|_| FilesError::new(FilesErrorKind::PartialFailure).at(target.clone()))
}

fn system_time_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

fn encode_kind(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "f",
        EntryKind::Folder => "d",
        EntryKind::Symlink => "l",
        EntryKind::Unsupported => "u",
    }
}

fn decode_kind(value: &str) -> Result<EntryKind, FilesError> {
    match value {
        "f" => Ok(EntryKind::File),
        "d" => Ok(EntryKind::Folder),
        "l" => Ok(EntryKind::Symlink),
        "u" => Ok(EntryKind::Unsupported),
        _ => Err(FilesError::new(FilesErrorKind::CorruptMetadata)),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(char::from(HEX[(byte >> 4) as usize]));
        encoded.push(char::from(HEX[(byte & 0xf) as usize]));
    }
    encoded
}

fn hex_decode(value: &str) -> Result<Vec<u8>, FilesError> {
    if !value.len().is_multiple_of(2) {
        return Err(FilesError::new(FilesErrorKind::CorruptMetadata));
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|chunk| {
            let hi = hex_nibble(chunk[0])?;
            let lo = hex_nibble(chunk[1])?;
            Ok((hi << 4) | lo)
        })
        .collect()
}

fn hex_nibble(value: u8) -> Result<u8, FilesError> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'a'..=b'f' => Ok(value - b'a' + 10),
        _ => Err(FilesError::new(FilesErrorKind::CorruptMetadata)),
    }
}

fn valid_trash_name(value: &str) -> bool {
    if value.len() > 48 {
        return false;
    }
    let mut parts = value.split('-');
    let Some(sequence) = parts.next() else {
        return false;
    };
    let Some(timestamp) = parts.next() else {
        return false;
    };
    sequence.bytes().all(|byte| byte.is_ascii_digit())
        && timestamp.bytes().all(|byte| byte.is_ascii_digit())
        && !sequence.is_empty()
        && !timestamp.is_empty()
        && parts.next().is_none()
}

fn map_destination_error(error: std::io::Error) -> FilesError {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        return FilesError::new(FilesErrorKind::Conflict);
    }
    #[cfg(target_os = "linux")]
    if error.raw_os_error() == Some(rustix::io::Errno::XDEV.raw_os_error()) {
        return FilesError::new(FilesErrorKind::SandboxEscape);
    }
    map_io_error(error)
}

#[cfg(not(target_os = "linux"))]
fn is_cross_device(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(18)
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(17)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}
