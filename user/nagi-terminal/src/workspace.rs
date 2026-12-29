//! Terminal's own storage area (design §2.3, D-3). Paths are logical: `/` is
//! the root of the area that PID 1 gives Terminal, and `..` never leaves it.
//! Host paths are never shown. Landlock and the mount namespace (design §7
//! unit 3) are the enforced boundary; the checks here only keep Terminal from
//! asking for anything outside its area, including through links. A link that
//! appears between the check and the open is not caught here; that window is
//! closed only by the enforced boundary.

use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_DEPTH: usize = 32;
/// Bytes shown by one `cat` of one file.
pub const READ_LIMIT: usize = 64 * 1024;
/// Entries shown by one `ls`.
pub const LIST_LIMIT: usize = 1000;
/// Largest file `cp` copies, so one command stays short.
pub const COPY_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceError {
    NotFound,
    NotADirectory,
    IsADirectory,
    AlreadyExists,
    TooLarge,
    /// A path component is a link; links are never followed.
    Link,
    PathTooLong,
    /// Not a regular file or folder, such as a named pipe; refused before
    /// anything is opened or written.
    NotAFile,
    /// Both paths name the same file, by name or through a hard link.
    SameFile,
    /// Any other failure. The host error text is not kept, so it cannot leak
    /// a host path.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Other,
}

pub type Result<T> = std::result::Result<T, WorkspaceError>;

/// Joins `input` onto the logical `cwd` and normalizes it. `..` at the root
/// stays at the root.
pub fn resolve(cwd: &str, input: &str) -> Result<String> {
    let mut parts = Vec::new();
    let mut pending_parents = 0;
    let mut path_bytes = 0;
    let base = if input.starts_with('/') { "" } else { cwd };
    // Walk backwards so canceled components never occupy the output budget.
    for part in input.rsplit('/').chain(base.rsplit('/')) {
        match part {
            "" | "." => {}
            ".." => pending_parents += 1,
            _ if pending_parents > 0 => pending_parents -= 1,
            name => {
                path_bytes += name.len() + 1;
                if parts.len() == MAX_DEPTH || path_bytes > MAX_PATH_BYTES {
                    return Err(WorkspaceError::PathTooLong);
                }
                parts.push(name);
            }
        }
    }
    parts.reverse();
    Ok(format!("/{}", parts.join("/")))
}

/// Operations on the storage area, given as normalized logical paths.
pub trait Workspace {
    fn kind(&self, path: &str) -> Result<Option<EntryKind>>;
    /// Up to [`LIST_LIMIT`] entries in the order the system returns them, then
    /// sorted by name, and whether more entries existed.
    fn list(&self, path: &str) -> Result<(Vec<(String, EntryKind)>, bool)>;
    /// At most [`READ_LIMIT`] bytes, and whether the file was longer.
    fn read(&self, path: &str) -> Result<(Vec<u8>, bool)>;
    fn create_dir(&self, path: &str) -> Result<()>;
    /// Creates an empty file; an existing file is left unchanged.
    fn create_file(&self, path: &str) -> Result<()>;
    /// Whether both paths name the same existing file, by name or through a
    /// hard link. A missing path is never the same file.
    fn same_file(&self, a: &str, b: &str) -> Result<bool>;
    /// Copies a regular file. An existing destination is replaced without
    /// asking; confirming that is the caller's job. Copying a file onto itself
    /// is refused as [`WorkspaceError::SameFile`] and a source that is not a
    /// regular file as [`WorkspaceError::NotAFile`], before the destination is
    /// touched. [`WorkspaceError::Failed`] means the copy failed part way.
    fn copy_file(&self, from: &str, to: &str) -> Result<()>;
    /// Moves or renames. An existing destination file is replaced without
    /// asking; confirming that is the caller's job.
    fn rename(&self, from: &str, to: &str) -> Result<()>;
    fn remove_file(&self, path: &str) -> Result<()>;
}

/// The area as a host directory given at launch.
pub struct DirWorkspace {
    root: PathBuf,
}

impl DirWorkspace {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Maps a logical path into the area and refuses links along that path.
    fn host(&self, path: &str) -> Result<PathBuf> {
        let path = resolve("/", path)?;
        let mut host = self.root.clone();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            host.push(part);
            match fs::symlink_metadata(&host) {
                Ok(meta) if meta.file_type().is_symlink() => return Err(WorkspaceError::Link),
                _ => {}
            }
        }
        Ok(host)
    }
}

/// Metadata of a regular file, without following a final link. Folders and
/// other kinds (such as a named pipe, which could block an open) are refused.
fn regular_file(host: &std::path::Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(host).map_err(map)?;
    match kind_of(&meta) {
        EntryKind::File => Ok(meta),
        EntryKind::Directory => Err(WorkspaceError::IsADirectory),
        EntryKind::Other => Err(WorkspaceError::NotAFile),
    }
}

fn kind_of(meta: &fs::Metadata) -> EntryKind {
    if meta.is_dir() {
        EntryKind::Directory
    } else if meta.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

fn map(error: std::io::Error) -> WorkspaceError {
    match error.kind() {
        ErrorKind::NotFound => WorkspaceError::NotFound,
        ErrorKind::AlreadyExists => WorkspaceError::AlreadyExists,
        ErrorKind::NotADirectory => WorkspaceError::NotADirectory,
        ErrorKind::IsADirectory => WorkspaceError::IsADirectory,
        _ => WorkspaceError::Failed,
    }
}

impl Workspace for DirWorkspace {
    fn kind(&self, path: &str) -> Result<Option<EntryKind>> {
        match fs::symlink_metadata(self.host(path)?) {
            Ok(meta) => Ok(Some(kind_of(&meta))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(map(error)),
        }
    }

    fn list(&self, path: &str) -> Result<(Vec<(String, EntryKind)>, bool)> {
        let mut entries = Vec::new();
        let mut more = false;
        for entry in fs::read_dir(self.host(path)?).map_err(map)? {
            if entries.len() == LIST_LIMIT {
                more = true;
                break;
            }
            let entry = entry.map_err(map)?;
            let kind = entry.file_type().map_err(map)?;
            let kind = if kind.is_dir() {
                EntryKind::Directory
            } else if kind.is_file() {
                EntryKind::File
            } else {
                EntryKind::Other
            };
            entries.push((entry.file_name().to_string_lossy().into_owned(), kind));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok((entries, more))
    }

    fn read(&self, path: &str) -> Result<(Vec<u8>, bool)> {
        let host = self.host(path)?;
        regular_file(&host)?;
        let mut bytes = Vec::new();
        let file = fs::File::open(host).map_err(map)?;
        file.take(READ_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(map)?;
        let more = bytes.len() > READ_LIMIT;
        bytes.truncate(READ_LIMIT);
        Ok((bytes, more))
    }

    fn create_dir(&self, path: &str) -> Result<()> {
        let host = self.host(path)?;
        fs::create_dir(&host).map_err(map)?;
        #[cfg(target_os = "linux")]
        {
            // The Linux product needs both the inode and its directory entry
            // synced before reporting successful creation.
            let parent = host.parent().ok_or(WorkspaceError::Failed)?;
            fs::File::open(&host)
                .and_then(|dir| dir.sync_all())
                .map_err(map)?;
            fs::File::open(parent)
                .and_then(|dir| dir.sync_all())
                .map_err(map)?;
        }
        Ok(())
    }

    fn create_file(&self, path: &str) -> Result<()> {
        let host = self.host(path)?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&host)
        {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                regular_file(&host).map(|_| ())
            }
            Err(error) => Err(map(error)),
        }
    }

    fn same_file(&self, a: &str, b: &str) -> Result<bool> {
        if resolve("/", a)? == resolve("/", b)? {
            return Ok(true);
        }
        let (a, b) = (self.host(a)?, self.host(b)?);
        match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
            (Ok(a), Ok(b)) => Ok(a.dev() == b.dev() && a.ino() == b.ino()),
            _ => Ok(false),
        }
    }

    fn copy_file(&self, from: &str, to: &str) -> Result<()> {
        // `fs::copy` empties the destination before reading the source, so a
        // copy onto the same file would lose it while reporting success.
        if resolve("/", from)? == resolve("/", to)? {
            return Err(WorkspaceError::SameFile);
        }
        let (from, to) = (self.host(from)?, self.host(to)?);
        let meta = regular_file(&from)?;
        if meta.len() > COPY_LIMIT {
            return Err(WorkspaceError::TooLarge);
        }
        if let Ok(existing) = fs::symlink_metadata(&to) {
            if existing.dev() == meta.dev() && existing.ino() == meta.ino() {
                return Err(WorkspaceError::SameFile);
            }
        }
        fs::copy(from, to).map(|_| ()).map_err(map)
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        fs::rename(self.host(from)?, self.host(to)?).map_err(map)
    }

    fn remove_file(&self, path: &str) -> Result<()> {
        let host = self.host(path)?;
        if fs::symlink_metadata(&host).map_err(map)?.is_dir() {
            return Err(WorkspaceError::IsADirectory);
        }
        fs::remove_file(host).map_err(map)
    }
}
