//! Scoped, Linux-only filesystem operations for an A-issued User Files root.
//!
//! File descriptors, directory streams and iterators are created only for the
//! duration of a view method or its nested callback. Returned entries and
//! metadata are plain owned values.

use super::linux_data;
use rustix::fs::{flock, fsync, FlockOperation, Mode, OFlags};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

/// The metadata category for a Files root entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilesRootEntryKind {
    RegularFile,
    Directory,
    Symlink,
    Other,
}

/// Handle-free metadata for an entry on the owner-selected Data mount.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilesRootMetadata {
    pub kind: FilesRootEntryKind,
    pub device: u64,
    pub inode: u64,
    pub size_bytes: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub created_at_seconds: Option<i64>,
    pub modified_at_seconds: Option<i64>,
}

/// A plain directory entry value. No Rustix iterator or descriptor escapes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilesRootEntry {
    pub name: String,
    pub metadata: FilesRootMetadata,
}

/// A Files root view borrowed only for one FilesRootScope callback.
pub struct FilesRootView<'root> {
    directory: &'root OwnedFd,
}

impl FilesRootView<'_> {
    pub(crate) fn new<'root>(directory: &'root OwnedFd) -> FilesRootView<'root> {
        FilesRootView { directory }
    }

    /// Sync the owner-selected root directory without exposing its descriptor.
    pub fn sync_root(&self) -> io::Result<()> {
        fsync(self.directory).map_err(io::Error::from)
    }

    /// Use the existing private Files search-index directory under one
    /// exclusive, nonblocking lock. The callback uses the locked directory
    /// view, so it does not reopen the path for its reads or commit.
    /// Missing directories are left untouched.
    pub fn with_search_index_directory<R>(
        &self,
        effect: impl for<'index> FnOnce(FilesSearchIndexView<'index>) -> io::Result<R>,
    ) -> io::Result<R> {
        self.with_search_index(false, effect)
    }

    /// Provision the fixed private directories for an owner index update.
    /// Existing directories must meet the same constraints as readers.
    pub fn with_search_index_update<R>(
        &self,
        effect: impl for<'index> FnOnce(FilesSearchIndexView<'index>) -> io::Result<R>,
    ) -> io::Result<R> {
        self.with_search_index(true, effect)
    }

    fn with_search_index<R>(
        &self,
        provision: bool,
        effect: impl for<'index> FnOnce(FilesSearchIndexView<'index>) -> io::Result<R>,
    ) -> io::Result<R> {
        let internal =
            open_private_index_directory(self.directory, Path::new(".nagi-files"), provision)?;
        let index =
            open_private_index_directory(&internal, Path::new("search-index-v1"), provision)?;
        // Each call opens an independent description. Dropping it releases
        // the lock, including when the callback returns an error.
        flock(&index, FlockOperation::NonBlockingLockExclusive)?;
        if provision {
            // An earlier attempt may have created either name before its
            // parent sync failed. Settle both names before writing slots.
            fsync(&internal)?;
            fsync(self.directory)?;
        }
        let index: OwnedFd = index.into();
        effect(FilesSearchIndexView {
            root: FilesRootView::new(&index),
        })
    }

    /// Sync a directory beneath this root, or the root itself for empty or dot.
    pub fn sync_directory(&self, relative: &Path) -> io::Result<()> {
        linux_data::sync_files_directory(self.directory, relative)
    }

    /// Sync the parent directory of a relative entry.
    pub fn sync_parent(&self, relative: &Path) -> io::Result<()> {
        linux_data::sync_files_parent(self.directory, relative)
    }

    /// Return immediate child names and metadata as owned, handle-free values.
    pub fn read_directory(&self, relative: &Path) -> io::Result<Vec<FilesRootEntry>> {
        linux_data::read_files_directory(self.directory, relative)
    }

    /// Alias for read_directory, named for Files provider listing.
    pub fn list(&self, relative: &Path) -> io::Result<Vec<FilesRootEntry>> {
        self.read_directory(relative)
    }

    /// Visits immediate child entries without retaining the complete listing.
    /// The callback runs while this view is borrowed from its owner scope; no
    /// directory descriptor or iterator escapes the callback.
    pub fn visit_directory(
        &self,
        relative: &Path,
        visitor: impl FnMut(FilesRootEntry) -> io::Result<()>,
    ) -> io::Result<()> {
        linux_data::visit_files_directory(self.directory, relative, visitor)
    }

    /// Read metadata without following the final symlink.
    pub fn symlink_metadata(&self, relative: &Path) -> io::Result<FilesRootMetadata> {
        linux_data::files_symlink_metadata(self.directory, relative)
    }

    /// Alias for symlink_metadata for callers that already reject links.
    pub fn metadata(&self, relative: &Path) -> io::Result<FilesRootMetadata> {
        self.symlink_metadata(relative)
    }

    /// Observe the current entry and its durable identity together, after the
    /// caller has authorized the location. Metadata comes from the same opened
    /// entry as the identity. A caller cannot supply a legacy resource key.
    pub fn observe_durable_entry(&self, relative: &Path) -> io::Result<(FilesRootMetadata, u128)> {
        let expected = self.symlink_metadata(relative)?;
        self.observe_durable_entry_with_metadata(relative, expected)
    }

    /// Bind lazy ID assignment to the kind, device and inode previously
    /// observed by the owner. The identity check and attribute access use
    /// the same opened file.
    pub fn observe_durable_entry_with_metadata(
        &self,
        relative: &Path,
        expected: FilesRootMetadata,
    ) -> io::Result<(FilesRootMetadata, u128)> {
        linux_data::durable_files_entry_id(self.directory, relative, expected)
    }

    /// Read the existing identity of the observed entry without assigning one.
    pub fn existing_durable_entry(
        &self,
        relative: &Path,
        expected: FilesRootMetadata,
    ) -> io::Result<Option<(FilesRootMetadata, u128)>> {
        linux_data::existing_durable_files_entry(self.directory, relative, expected)
    }

    /// Read metadata only if the opened entry carries the supplied durable ID.
    /// Missing identities are never assigned by this operation.
    pub fn verify_durable_entry(
        &self,
        relative: &Path,
        id: u128,
    ) -> io::Result<Option<FilesRootMetadata>> {
        let expected = self.symlink_metadata(relative)?;
        linux_data::open_verified_files_entry(self.directory, relative, expected, id)
            .map(|entry| entry.map(|(_, metadata)| metadata))
    }

    /// Read a regular file from the same descriptor used to verify its
    /// existing durable identity. Mismatches never reach the read callback.
    pub fn with_verified_durable_file<R>(
        &self,
        relative: &Path,
        id: u128,
        effect: impl for<'file> FnOnce(&mut FilesRootFileView<'file>) -> io::Result<R>,
    ) -> io::Result<Option<R>> {
        let expected = self.symlink_metadata(relative)?;
        if expected.kind != FilesRootEntryKind::RegularFile {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let entry = linux_data::open_verified_files_entry(self.directory, relative, expected, id)?;
        if let Some((fd, _)) = entry {
            let mut file = File::from(fd);
            return effect(&mut FilesRootFileView { file: &mut file }).map(Some);
        }
        Ok(None)
    }

    /// Visit children relative to the exact open directory whose durable ID
    /// matched. Subsequent lookup must never reopen the original path.
    pub fn visit_verified_durable_directory(
        &self,
        relative: &Path,
        id: u128,
        visitor: impl FnMut(FilesRootEntry) -> io::Result<()>,
    ) -> io::Result<Option<()>> {
        self.visit_checked_durable_directory(relative, id, || Ok(()), visitor)
    }

    fn visit_checked_durable_directory(
        &self,
        relative: &Path,
        id: u128,
        before_visit: impl FnOnce() -> io::Result<()>,
        visitor: impl FnMut(FilesRootEntry) -> io::Result<()>,
    ) -> io::Result<Option<()>> {
        let expected = self.symlink_metadata(relative)?;
        if expected.kind != FilesRootEntryKind::Directory {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let entry = linux_data::open_verified_files_entry(self.directory, relative, expected, id)?;
        let Some((directory, _)) = entry else {
            return Ok(None);
        };
        before_visit()?;
        linux_data::visit_files_directory(&directory, Path::new(""), visitor).map(Some)
    }

    /// Create a new private file exclusively, write all bytes, sync it and its
    /// parent, and return only metadata.
    pub fn create_file_new(
        &self,
        relative: &Path,
        contents: &[u8],
    ) -> io::Result<FilesRootMetadata> {
        linux_data::create_files_file(self.directory, relative, contents)
    }

    /// Truncate and durably update an existing regular file after checking its
    /// identity has not changed between metadata lookup and open.
    pub fn write_existing_file(
        &self,
        relative: &Path,
        contents: &[u8],
    ) -> io::Result<FilesRootMetadata> {
        linux_data::write_existing_files_file(self.directory, relative, contents)
    }

    /// Create one directory and sync its parent.
    pub fn create_directory(&self, relative: &Path) -> io::Result<()> {
        linux_data::create_files_directory(self.directory, relative)
    }

    /// Atomically rename an entry without replacing an existing destination.
    /// Directory trees are checked for links and mount crossings first.
    pub fn rename_without_replacement(
        &self,
        source: &Path,
        destination: &Path,
    ) -> io::Result<FilesRootMetadata> {
        linux_data::rename_files_entry(self.directory, source, destination)
    }

    /// Unlink one file or symlink entry without following it, then sync its
    /// parent directory.
    pub fn unlink(&self, relative: &Path) -> io::Result<()> {
        linux_data::unlink_files_entry(self.directory, relative)
    }

    /// Remove one empty directory and sync its parent.
    pub fn rmdir(&self, relative: &Path) -> io::Result<()> {
        linux_data::remove_empty_files_directory(self.directory, relative)
    }

    /// Recursively remove a regular-file/directory tree without following
    /// symlinks or traversing another mount, then sync its parent.
    pub fn remove_path(&self, relative: &Path) -> io::Result<()> {
        linux_data::remove_files_path(self.directory, relative)
    }

    /// Admit a recursive deletion exactly once, just before its first unlink.
    /// The admission callback finishes before any mutation or sync.
    pub fn remove_path_with_admission(
        &self,
        relative: &Path,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        linux_data::remove_files_path_with_admission(self.directory, relative, admit)
    }

    /// Recursively copy a file or directory tree. Cancellation removes the
    /// partial destination; symlinks and cross-mount traversal fail closed.
    pub fn copy_path(
        &self,
        source: &Path,
        destination: &Path,
        is_cancelled: impl FnMut() -> bool,
    ) -> io::Result<FilesRootMetadata> {
        linux_data::copy_files_path(self.directory, source, destination, is_cancelled)
    }

    /// Check an entire subtree for symlinks and mount crossings.
    pub fn validate_tree_mounts(&self, relative: &Path) -> io::Result<()> {
        linux_data::validate_files_tree(self.directory, relative)
    }

    /// Write and sync a temporary file at one root-relative path, atomically
    /// replace another path in the same parent, and sync that parent. Existing
    /// temporary files or symlinks are removed first; other entry types fail
    /// closed. This supports both Files trash and tags indexes.
    pub fn write_temp_and_replace(
        &self,
        temporary: &Path,
        destination: &Path,
        contents: &[u8],
    ) -> io::Result<()> {
        self.write_temp_and_replace_with(temporary, destination, contents, |replace| replace())
    }

    fn write_temp_and_replace_with(
        &self,
        temporary: &Path,
        destination: &Path,
        contents: &[u8],
        publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
    ) -> io::Result<()> {
        if temporary == destination {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match self.symlink_metadata(temporary) {
            Ok(metadata)
                if matches!(
                    metadata.kind,
                    FilesRootEntryKind::RegularFile | FilesRootEntryKind::Symlink
                ) =>
            {
                self.unlink(temporary)?;
            }
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.create_file_new(temporary, contents)?;
        linux_data::replace_files_temp(self.directory, temporary, destination, publish)
    }

    /// Open a file under the root and expose only a scoped file-operation view.
    ///
    /// The file view cannot be returned from its callback:
    ///
    /// ```compile_fail
    /// use nagi_profile_volume_notes_owner::{FilesRootFileView, FilesRootScope};
    /// use rustix::fs::{Mode, OFlags};
    /// use std::path::Path;
    ///
    /// fn escape_file(
    ///     scope: &impl FilesRootScope,
    /// ) -> &'static mut FilesRootFileView<'static> {
    ///     scope.with_files_root(|view| {
    ///         view.with_open_file(Path::new("note"), OFlags::RDONLY, Mode::empty(), |file| {
    ///             Ok(file)
    ///         }).unwrap()
    ///     }).unwrap()
    /// }
    /// ```
    pub fn with_open_file<R>(
        &self,
        relative: &Path,
        flags: OFlags,
        mode: Mode,
        effect: impl for<'file> FnOnce(&mut FilesRootFileView<'file>) -> io::Result<R>,
    ) -> io::Result<R> {
        with_open_file(self.directory, relative, flags, mode, effect)
    }

    /// Open a directory under the root for one callback. The view offers list,
    /// metadata, nested opens and sync without returning a File, Dir or iterator.
    pub fn with_open_dir<R>(
        &self,
        relative: &Path,
        effect: impl for<'dir> FnOnce(FilesRootDirView<'dir>) -> io::Result<R>,
    ) -> io::Result<R> {
        if is_root_path(relative) {
            return effect(FilesRootDirView {
                directory: self.directory.as_fd(),
            });
        }
        let directory = linux_data::open_files_path(
            self.directory,
            relative,
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        effect(FilesRootDirView {
            directory: directory.as_fd(),
        })
    }
}

/// Index-only file operations on a directory held under its owner lock.
pub struct FilesSearchIndexView<'index> {
    root: FilesRootView<'index>,
}

impl FilesSearchIndexView<'_> {
    pub fn read_file(&self, name: &str, buffer: &mut [u8]) -> io::Result<Option<usize>> {
        let relative = search_index_file_name(name)?;
        match self.root.with_open_file(
            relative,
            OFlags::RDONLY | OFlags::NONBLOCK,
            Mode::empty(),
            |file| {
                let metadata = file.metadata()?;
                let length =
                    usize::try_from(metadata.len()).map_err(|_| io::ErrorKind::InvalidData)?;
                if !metadata.is_file() || length > buffer.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                file.read_exact(&mut buffer[..length])?;
                if file.read(&mut [0])? != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(length)
            },
        ) {
            Ok(length) => Ok(Some(length)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Atomically replace this index file, then sync its parent directory.
    pub fn write_file(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.write_file_with_publish(name, bytes, |replace| replace())
    }

    /// Stage the file before admission, then synchronize after publication.
    /// The callback wraps only the atomic replacement of the prepared file.
    pub fn write_file_with_publish(
        &self,
        name: &str,
        bytes: &[u8],
        publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
    ) -> io::Result<()> {
        let relative = search_index_file_name(name)?;
        let temporary_name = format!(".{name}.tmp");
        self.root
            .write_temp_and_replace_with(Path::new(&temporary_name), relative, bytes, publish)
    }

    pub fn remove_file(&self, name: &str) -> io::Result<()> {
        match self.root.unlink(search_index_file_name(name)?) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub fn sync(&self) -> io::Result<()> {
        self.root.sync_root()
    }
}

fn search_index_file_name(name: &str) -> io::Result<&Path> {
    // The snapshot slot names are alphanumeric. Temporary names occupy a
    // separate namespace in the same private directory.
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(Path::new(name))
}

/// A directory view borrowed only for one open-directory callback.
pub struct FilesRootDirView<'dir> {
    directory: BorrowedFd<'dir>,
}

impl FilesRootDirView<'_> {
    /// List immediate children as plain values. No iterator or handle escapes.
    pub fn entries(&self) -> io::Result<Vec<FilesRootEntry>> {
        linux_data::read_files_directory(&self.directory, Path::new("."))
    }

    /// Metadata for this opened directory.
    pub fn metadata(&self) -> io::Result<FilesRootMetadata> {
        linux_data::files_symlink_metadata(&self.directory, Path::new("."))
    }

    /// Sync this opened directory.
    pub fn sync(&self) -> io::Result<()> {
        fsync(self.directory).map_err(io::Error::from)
    }

    /// Open a child directory for one nested traversal callback.
    pub fn with_open_dir<R>(
        &self,
        relative: &Path,
        effect: impl for<'nested> FnOnce(FilesRootDirView<'nested>) -> io::Result<R>,
    ) -> io::Result<R> {
        if is_root_path(relative) {
            return effect(FilesRootDirView {
                directory: self.directory,
            });
        }
        let directory = linux_data::open_files_path(
            &self.directory,
            relative,
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        effect(FilesRootDirView {
            directory: directory.as_fd(),
        })
    }

    /// Open a file relative to this directory for one scoped file callback.
    pub fn with_open_file<R>(
        &self,
        relative: &Path,
        flags: OFlags,
        mode: Mode,
        effect: impl for<'file> FnOnce(&mut FilesRootFileView<'file>) -> io::Result<R>,
    ) -> io::Result<R> {
        with_open_file(&self.directory, relative, flags, mode, effect)
    }
}

/// A borrowed file handle scoped to one open-file callback. It exposes normal
/// file operations, but not the underlying descriptor or File.
pub struct FilesRootFileView<'file> {
    file: &'file mut File,
}

impl FilesRootFileView<'_> {
    pub fn sync_all(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }

    pub fn sync_data(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }

    pub fn metadata(&self) -> io::Result<std::fs::Metadata> {
        self.file.metadata()
    }

    pub fn set_len(&self, size: u64) -> io::Result<()> {
        self.file.set_len(size)
    }
}

impl Read for FilesRootFileView<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        Read::read(self.file, buffer)
    }
}

impl Write for FilesRootFileView<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        Write::write(self.file, buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(self.file)
    }
}

impl Seek for FilesRootFileView<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        Seek::seek(self.file, position)
    }
}

fn with_open_file<R>(
    directory: &impl AsFd,
    relative: &Path,
    flags: OFlags,
    mode: Mode,
    effect: impl for<'file> FnOnce(&mut FilesRootFileView<'file>) -> io::Result<R>,
) -> io::Result<R> {
    let mut file = linux_data::open_files_path(directory, relative, flags, mode)?;
    effect(&mut FilesRootFileView { file: &mut file })
}

fn open_private_index_directory(
    parent: &impl AsFd,
    name: &Path,
    provision: bool,
) -> io::Result<File> {
    let open = || {
        linux_data::open_files_path(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )
    };
    let directory = match open() {
        Err(error) if provision && error.kind() == io::ErrorKind::NotFound => {
            match linux_data::create_files_directory(parent, name) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            open()?
        }
        result => result?,
    };
    require_private_index_directory(&directory)?;
    Ok(directory)
}

fn require_private_index_directory(directory: &File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let metadata = directory.metadata()?;
    if metadata.uid() != 0 || metadata.mode() & 0o7777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn is_root_path(relative: &Path) -> bool {
    relative.as_os_str().is_empty() || relative == Path::new(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            loop {
                let id = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir()
                    .join(format!("nagi-files-root-visit-{}-{id}", std::process::id()));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create test directory: {error}"),
                }
            }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    #[ignore = "requires a root-owned Linux Files index fixture"]
    fn files_search_index_lock_is_shared_across_independent_owner_views() {
        let directory = TestDir::new();
        let first: OwnedFd = File::open(&directory.0).unwrap().into();
        let second: OwnedFd = File::open(&directory.0).unwrap().into();
        let first = FilesRootView::new(&first);
        let second = FilesRootView::new(&second);
        let internal = Path::new(".nagi-files");
        let index = internal.join("search-index-v1");

        assert_eq!(
            first
                .with_search_index_directory(|_| Ok(()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert!(!directory.0.join(internal).exists());
        first
            .with_search_index_update(|index_view| {
                assert_eq!(index_view.read_file("am", &mut [0; 16])?, None);
                index_view.write_file("am", b"generation-one")?;
                assert_eq!(
                    second
                        .with_search_index_directory(|_| Ok(()))
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::WouldBlock
                );
                Ok(())
            })
            .unwrap();
        second
            .with_search_index_update(|index_view| {
                let mut buffer = [0; 32];
                let length = index_view.read_file("am", &mut buffer)?.unwrap();
                assert_eq!(&buffer[..length], b"generation-one");
                assert_eq!(
                    index_view.read_file("am", &mut [0; 1]).unwrap_err().kind(),
                    io::ErrorKind::InvalidData
                );
                index_view.write_file("am", b"generation-two")?;
                let length = index_view.read_file("am", &mut buffer)?.unwrap();
                assert_eq!(&buffer[..length], b"generation-two");
                index_view.remove_file("am")?;
                index_view.sync()?;
                assert_eq!(index_view.read_file("am", &mut buffer)?, None);
                Ok(())
            })
            .unwrap();

        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory.0.join(&index), fs::Permissions::from_mode(0o750)).unwrap();
        assert_eq!(
            first
                .with_search_index_update::<()>(|_| panic!("unvalidated index directory"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    #[ignore = "requires Linux CAP_SYS_ADMIN and a filesystem supporting trusted attributes"]
    fn durable_entry_id_survives_rename_and_reopen_without_aliasing_a_copy() {
        let directory = TestDir::new();
        let file = Path::new("file");
        let moved = Path::new("moved");
        let copy = Path::new("copy");
        let old_id = {
            let root: OwnedFd = File::open(&directory.0).unwrap().into();
            let view = FilesRootView::new(&root);
            view.create_file_new(file, b"persisted").unwrap();
            let metadata = view.metadata(file).unwrap();
            assert_eq!(view.existing_durable_entry(file, metadata).unwrap(), None);
            assert_eq!(
                rustix::fs::fgetxattr(
                    &File::open(directory.0.join(file)).unwrap(),
                    "trusted.nagi.files.identity",
                    &mut [0u8; 32][..],
                ),
                Err(rustix::io::Errno::NODATA),
            );
            let id = view.observe_durable_entry(file).unwrap().1;
            let metadata = view.metadata(file).unwrap();
            assert_eq!(
                view.existing_durable_entry(file, metadata).unwrap(),
                Some((metadata, id))
            );
            view.rename_without_replacement(file, moved).unwrap();
            view.copy_path(moved, copy, || false).unwrap();
            id
        };
        let root: OwnedFd = File::open(&directory.0).unwrap().into();
        let view = FilesRootView::new(&root);
        let (opened, moved_id) = view.observe_durable_entry(moved).unwrap();
        assert_eq!(opened, view.metadata(moved).unwrap());
        assert_eq!(moved_id, old_id);
        assert_ne!(view.observe_durable_entry(copy).unwrap().1, old_id);
        view.unlink(moved).unwrap();
        view.create_file_new(moved, b"replacement").unwrap();
        assert_ne!(view.observe_durable_entry(moved).unwrap().1, old_id);
    }

    #[test]
    #[ignore = "requires Linux CAP_SYS_ADMIN and a filesystem supporting trusted attributes"]
    fn concurrent_legacy_entry_reads_publish_one_durable_id() {
        let directory = TestDir::new();
        let relative = Path::new("legacy");
        fs::create_dir(directory.0.join(relative)).unwrap();
        let start = std::sync::Barrier::new(2);
        let read = || {
            let root: OwnedFd = File::open(&directory.0).unwrap().into();
            let view = FilesRootView::new(&root);
            start.wait();
            view.observe_durable_entry(relative).unwrap().1
        };
        let pair = std::thread::scope(|threads| {
            let first = threads.spawn(&read);
            let second = read();
            (first.join().unwrap(), second)
        });
        assert_eq!(pair.0, pair.1);
        assert_ne!(pair.0, 0);
    }

    #[test]
    fn durable_entry_id_rejects_non_file_and_non_directory_entries() {
        let directory = TestDir::new();
        let original = directory.0.join("original");
        fs::write(&original, b"legacy").unwrap();
        std::os::unix::fs::symlink("original", directory.0.join("symlink")).unwrap();
        fs::hard_link(&original, directory.0.join("hardlink")).unwrap();
        let root: OwnedFd = File::open(&directory.0).unwrap().into();
        let view = FilesRootView::new(&root);
        assert_eq!(
            view.observe_durable_entry(Path::new("symlink"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            view.observe_durable_entry(Path::new("hardlink"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn durable_entry_id_rejects_replacement_of_the_checked_entry() {
        let directory = TestDir::new();
        let relative = Path::new("entry");
        fs::write(directory.0.join(relative), b"old").unwrap();
        let root: OwnedFd = File::open(&directory.0).unwrap().into();
        let view = FilesRootView::new(&root);
        let expected = view.metadata(relative).unwrap();
        fs::rename(directory.0.join(relative), directory.0.join("old")).unwrap();
        fs::write(directory.0.join(relative), b"replacement").unwrap();
        assert_eq!(
            linux_data::durable_files_entry_id(&root, relative, expected)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    #[ignore = "requires Linux CAP_SYS_ADMIN and a filesystem supporting trusted attributes"]
    fn verified_durable_directory_visits_the_open_directory_after_rename() {
        let directory = TestDir::new();
        let selected = Path::new("projects");
        fs::create_dir(directory.0.join(selected)).unwrap();
        fs::write(directory.0.join("projects/original.txt"), b"original").unwrap();
        fs::create_dir(directory.0.join("standby")).unwrap();
        fs::write(directory.0.join("standby/replacement.txt"), b"replacement").unwrap();
        let root: OwnedFd = File::open(&directory.0).unwrap().into();
        let view = FilesRootView::new(&root);
        let (_, id) = view.observe_durable_entry(selected).unwrap();

        let mut names = Vec::new();
        assert_eq!(
            view.visit_checked_durable_directory(
                selected,
                id,
                || {
                    fs::rename(directory.0.join(selected), directory.0.join("original"))?;
                    fs::rename(directory.0.join("standby"), directory.0.join(selected))
                },
                |entry| {
                    names.push(entry.name);
                    Ok(())
                },
            )
            .unwrap(),
            Some(()),
        );
        assert_eq!(names, ["original.txt"]);
        let current = view.list(selected).unwrap();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].name, "replacement.txt");
    }

    #[test]
    fn visit_directory_streams_entries_and_stops_when_the_callback_cancels() {
        let directory = TestDir::new();
        for index in 0..150 {
            fs::write(directory.0.join(format!("item-{index:03}")), b"x").unwrap();
        }
        let root: OwnedFd = File::open(&directory.0).unwrap().into();
        let view = FilesRootView::new(&root);

        let mut total = 0;
        view.visit_directory(Path::new(""), |_| {
            total += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(total, 150);

        let mut cancelled_after = 0;
        let result = view.visit_directory(Path::new(""), |_| {
            cancelled_after += 1;
            if cancelled_after == 7 {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(cancelled_after, 7);
    }
}
