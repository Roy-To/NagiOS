//! Terminal's own storage area (design §2.3, D-3). Paths are logical: `/` is
//! the root of the area that PID 1 gives Terminal, and `..` never leaves it.
//! Host paths are never shown. Landlock and the mount namespace (design §7
//! unit 3) are the enforced boundary; the checks here only keep Terminal from
//! asking for anything outside its area, including through links.

use std::fs;
use std::io::{ErrorKind, Read};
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
    let mut parts: Vec<&str> = Vec::new();
    let base = if input.starts_with('/') { "" } else { cwd };
    for part in base.split('/').chain(input.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    let path = format!("/{}", parts.join("/"));
    if parts.len() > MAX_DEPTH || path.len() > MAX_PATH_BYTES {
        return Err(WorkspaceError::PathTooLong);
    }
    Ok(path)
}

/// Operations on the storage area, given as normalized logical paths.
pub trait Workspace {
    fn kind(&self, path: &str) -> Result<Option<EntryKind>>;
    /// Sorted names, and whether more than [`LIST_LIMIT`] entries existed.
    fn list(&self, path: &str) -> Result<(Vec<(String, EntryKind)>, bool)>;
    /// At most [`READ_LIMIT`] bytes, and whether the file was longer.
    fn read(&self, path: &str) -> Result<(Vec<u8>, bool)>;
    fn create_dir(&self, path: &str) -> Result<()>;
    /// Creates an empty file; an existing file is left unchanged.
    fn create_file(&self, path: &str) -> Result<()>;
    fn copy_file(&self, from: &str, to: &str) -> Result<()>;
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

    /// The host path, refusing any existing component that is a link.
    fn host(&self, path: &str) -> Result<PathBuf> {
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
        if fs::metadata(&host).map_err(map)?.is_dir() {
            return Err(WorkspaceError::IsADirectory);
        }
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
        fs::create_dir(self.host(path)?).map_err(map)
    }

    fn create_file(&self, path: &str) -> Result<()> {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.host(path)?)
        {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(map(error)),
        }
    }

    fn copy_file(&self, from: &str, to: &str) -> Result<()> {
        let from = self.host(from)?;
        let meta = fs::metadata(&from).map_err(map)?;
        if meta.is_dir() {
            return Err(WorkspaceError::IsADirectory);
        }
        if meta.len() > COPY_LIMIT {
            return Err(WorkspaceError::TooLarge);
        }
        fs::copy(from, self.host(to)?).map(|_| ()).map_err(map)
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
