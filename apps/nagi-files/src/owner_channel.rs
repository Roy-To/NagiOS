//! Product Files requests over the dedicated C3 child-to-owner channel.

use std::io::{self, Read, Write};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

mod dispatch;
pub use dispatch::{
    dispatch, dispatch_observing_full_storage, dispatch_search, dispatch_search_with_index_hints,
    dispatch_with_check, dispatch_with_directory_identity,
};

use crate::{
    EntryAvailability, EntryKind, FileEntry, FileName, ListingCursor, Location, ResourceId,
    TrashEntry,
};

pub const MAX_REQUEST: usize = 8192;
pub use crate::search::MAX_SEARCH_QUERY_BYTES;
pub const MAX_REPLY: usize = 5 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Consume the exact one-shot handoff on this child connection. There is
    /// deliberately no client-supplied path or ID.
    OpenHomeItem,
    List {
        directory: String,
        trash: bool,
        #[serde(default)]
        after: Option<PageCursor>,
        #[serde(default)]
        before: Option<PageCursor>,
    },
    Read {
        resource: Reference,
    },
    Search {
        query: String,
    },
    Create {
        parent: String,
        name: String,
    },
    Rename {
        resource: Reference,
        name: String,
    },
    Move {
        resource: Reference,
        destination: String,
        name: String,
    },
    Copy {
        resource: Reference,
        destination: String,
        name: String,
    },
    Duplicate {
        resource: Reference,
    },
    Trash {
        resource: Reference,
    },
    RequestPermanentDelete {
        trash_id: String,
    },
    Restore {
        trash_id: String,
        #[serde(default)]
        destination: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub location: String,
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    HomeFileOpened {
        name: String,
        contents: Vec<u8>,
    },
    HomeFolderOpened {
        directory: String,
        entries: Vec<Entry>,
        has_next: bool,
    },
    Listed {
        entries: Vec<Entry>,
        has_previous: bool,
        has_next: bool,
    },
    TrashListed {
        entries: Vec<TrashItem>,
    },
    Read {
        contents: Vec<u8>,
    },
    SearchResults {
        entries: Vec<Entry>,
    },
    Changed {
        entry: Entry,
    },
    Conflict,
    RestoreConflict {
        destination: Option<String>,
    },
    Trashed {
        id: String,
    },
    PermanentlyDeleted,
    ReconciliationRequired,
    Rejected,
}

/// A handle-free listing position. It affects enumeration order only and is
/// never used as an authority or resource identity.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageCursor {
    pub folder: bool,
    pub name: String,
}

impl PageCursor {
    pub fn from_file_entry(entry: &FileEntry) -> Self {
        Self {
            folder: entry.kind == EntryKind::Folder,
            name: entry.name.as_str().to_owned(),
        }
    }

    pub(crate) fn into_listing_cursor(self) -> io::Result<ListingCursor> {
        let name = FileName::parse(&self.name).map_err(|_| invalid())?;
        Ok(ListingCursor {
            is_folder: self.folder,
            name: name.as_str().to_owned(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub parent: String,
    pub kind: Kind,
    pub size: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrashItem {
    pub id: String,
    pub original: String,
    pub kind: Kind,
    pub size: Option<u64>,
    pub deleted_at: i64,
}

impl TryFrom<TrashItem> for TrashEntry {
    type Error = io::Error;
    fn try_from(item: TrashItem) -> io::Result<Self> {
        Ok(Self {
            id: parse_id(&item.id).ok_or_else(invalid)?,
            original_location: Location::parse(&item.original).map_err(|_| invalid())?,
            kind: item.kind.into(),
            size_bytes: item.size,
            deleted_at: item.deleted_at,
        })
    }
}

impl From<TrashEntry> for TrashItem {
    fn from(entry: TrashEntry) -> Self {
        Self {
            id: entry.id.to_string(),
            original: entry.original_location.as_str().to_owned(),
            kind: entry.kind.into(),
            size: entry.size_bytes,
            deleted_at: entry.deleted_at,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Folder,
    Symlink,
    Unsupported,
}

impl From<EntryKind> for Kind {
    fn from(kind: EntryKind) -> Self {
        match kind {
            EntryKind::File => Self::File,
            EntryKind::Folder => Self::Folder,
            EntryKind::Symlink => Self::Symlink,
            EntryKind::Unsupported => Self::Unsupported,
        }
    }
}

impl From<Kind> for EntryKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::File => Self::File,
            Kind::Folder => Self::Folder,
            Kind::Symlink => Self::Symlink,
            Kind::Unsupported => Self::Unsupported,
        }
    }
}

impl From<FileEntry> for Entry {
    fn from(entry: FileEntry) -> Self {
        Self {
            id: entry.id.to_string(),
            name: entry.name.as_str().to_owned(),
            parent: entry.location.as_str().to_owned(),
            kind: entry.kind.into(),
            size: entry.size_bytes,
        }
    }
}

impl Entry {
    pub fn into_file(self) -> io::Result<FileEntry> {
        Ok(FileEntry {
            id: parse_id(&self.id).ok_or_else(invalid)?,
            name: FileName::parse(&self.name).map_err(|_| invalid())?,
            location: Location::parse(&self.parent).map_err(|_| invalid())?,
            kind: self.kind.into(),
            size_bytes: self.size,
            created_at: None,
            modified_at: None,
            tags: Vec::new(),
            availability: EntryAvailability::Available,
        })
    }
}

/// A disconnected exact owner may not start work or receive its result.
pub fn complete_request(
    request: Request,
    mut check_channel: impl FnMut() -> io::Result<()>,
    dispatch: impl FnOnce(Request) -> Reply,
) -> io::Result<Reply> {
    check_channel()?;
    let reply = dispatch(request);
    check_channel()?;
    Ok(reply)
}

pub fn parse_id(encoded: &str) -> Option<ResourceId> {
    if encoded.len() != 32
        || !encoded
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    u128::from_str_radix(encoded, 16).ok().map(ResourceId)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Files owner message")
}

pub fn read_message<T: DeserializeOwned>(mut input: impl Read, limit: usize) -> io::Result<T> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > limit {
        return Err(invalid());
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

pub fn encode_message<T: Serialize>(message: &T, limit: usize) -> io::Result<Vec<u8>> {
    let mut frame = BoundedFrame {
        limit,
        bytes: vec![0; 4],
    };
    serde_json::to_writer(&mut frame, message).map_err(|_| invalid())?;
    let length = u32::try_from(frame.bytes.len() - 4).map_err(|_| invalid())?;
    frame.bytes[..4].copy_from_slice(&length.to_be_bytes());
    Ok(frame.bytes)
}

struct BoundedFrame {
    limit: usize,
    bytes: Vec<u8>,
}

impl Write for BoundedFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len() - 4) {
            return Err(invalid());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn exchange(
    stream: &mut std::os::unix::net::UnixStream,
    request: &Request,
) -> io::Result<Reply> {
    stream.write_all(&encode_message(request, MAX_REQUEST)?)?;
    read_message(stream, MAX_REPLY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_child_prevents_dispatch_or_a_reply() {
        let request = || Request::List {
            directory: String::new(),
            trash: false,
            after: None,
            before: None,
        };
        let disconnected = || io::Error::from(io::ErrorKind::BrokenPipe);
        assert!(complete_request(
            request(),
            || Err(disconnected()),
            |_| { panic!("an unbound request must not enter the service") }
        )
        .is_err());

        let live = std::cell::Cell::new(true);
        let result = complete_request(
            request(),
            || {
                if live.get() {
                    Ok(())
                } else {
                    Err(disconnected())
                }
            },
            |_| {
                live.set(false);
                Reply::Listed {
                    entries: Vec::new(),
                    has_previous: false,
                    has_next: false,
                }
            },
        );
        assert!(result.is_err());
    }

    #[test]
    fn only_defined_operations_and_fields_decode() {
        for invalid in [
            br#"{"operation":"permanent_delete","trash_id":"00000000000000000000000000000001"}"#
                .as_slice(),
            br#"{"operation":"list","directory":"","trash":false,"session":1}"#,
        ] {
            let mut frame = (invalid.len() as u32).to_be_bytes().to_vec();
            frame.extend_from_slice(invalid);
            assert!(read_message::<Request>(&frame[..], MAX_REQUEST).is_err());
        }
        let request = Request::List {
            directory: String::new(),
            trash: false,
            after: None,
            before: None,
        };
        let frame = encode_message(&request, MAX_REQUEST).unwrap();
        assert!(matches!(
            read_message::<Request>(&frame[..], MAX_REQUEST).unwrap(),
            Request::List { trash: false, .. }
        ));
    }

    #[test]
    fn frames_reject_oversized_and_truncated_payloads() {
        let request = Request::List {
            directory: "abc".repeat(MAX_REQUEST),
            trash: false,
            after: None,
            before: None,
        };
        assert!(encode_message(&request, MAX_REQUEST).is_err());
        assert!(read_message::<Request>(&[0, 1, 0, 0][..], MAX_REQUEST).is_err());
        assert!(read_message::<Request>(&[0, 0, 0, 2, b'{'][..], MAX_REQUEST).is_err());
    }
}
