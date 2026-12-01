//! Notes requests over the dedicated C3 child-to-owner channel.
//!
//! The channel is a capability created for one child. It has no path, profile,
//! or ObjectId selector beyond the note IDs inside the owner-validated Notes
//! object. PID 1 dispatches each request through its C1-bound NoteStore.

use crate::domain::{NoteDocument, NoteSummary, Timestamp};
use crate::identity::HostObjectIdSource;
use crate::markdown::{decode_stored, encode_stored};
use crate::{NoteStore, StoreError};
use nagi_model::{ObjectId, WorkspaceId};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

pub const MAX_REQUEST: usize = 100 * 1024 * 1024;
pub const MAX_REPLY: usize = 100 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    List {
        include_deleted: bool,
    },
    Load {
        id: u64,
    },
    LoadRevision {
        id: u64,
        revision: u64,
    },
    Commit {
        expected_revision: u64,
        /// Canonical stored Notes document, decoded and validated by the owner.
        document: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Listed { notes: Vec<WireSummary> },
    Loaded { document: Option<String> },
    Committed { document: String },
    Rejected { error: WireStoreError },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSummary {
    pub id: u64,
    pub title: String,
    pub updated_at: u64,
    pub revision: u64,
    pub workspace_id: Option<u64>,
    pub workspace_ids: Vec<u64>,
    pub tags: Vec<String>,
    pub deleted: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireStoreError {
    Unavailable,
    RevisionConflict { expected: u64, actual: u64 },
    RevisionOverflow,
    InvalidDocument,
}

/// Client-side NoteStore for an inherited, one-child owner channel.
pub struct OwnerChannelNoteStore {
    stream: Mutex<UnixStream>,
}

impl OwnerChannelNoteStore {
    pub fn new(stream: UnixStream) -> io::Result<Self> {
        Ok(Self {
            stream: Mutex::new(stream),
        })
    }

    fn round_trip(&self, request: Request) -> Result<Reply, StoreError> {
        let mut stream = self
            .stream
            .lock()
            .map_err(|_| StoreError::Io("Notes owner channel lock poisoned".to_owned()))?;
        write_message(&mut *stream, &request, MAX_REQUEST).map_err(map_transport_error)?;
        read_message(&mut *stream, MAX_REPLY).map_err(map_transport_error)
    }
}

impl NoteStore for OwnerChannelNoteStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
        match self.round_trip(Request::List { include_deleted })? {
            Reply::Listed { notes } => Ok(notes.into_iter().map(Into::into).collect()),
            Reply::Rejected { error } => Err(error.into()),
            _ => Err(StoreError::Corrupt(
                "Notes owner returned the wrong reply for list".to_owned(),
            )),
        }
    }

    fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
        match self.round_trip(Request::Load { id: id.0 })? {
            Reply::Loaded { document } => document.map(decode_document).transpose(),
            Reply::Rejected { error } => Err(error.into()),
            _ => Err(StoreError::Corrupt(
                "Notes owner returned the wrong reply for load".to_owned(),
            )),
        }
    }

    fn load_revision(
        &self,
        id: ObjectId,
        revision: u64,
    ) -> Result<Option<NoteDocument>, StoreError> {
        match self.round_trip(Request::LoadRevision { id: id.0, revision })? {
            Reply::Loaded { document } => document.map(decode_document).transpose(),
            Reply::Rejected { error } => Err(error.into()),
            _ => Err(StoreError::Corrupt(
                "Notes owner returned the wrong reply for revision load".to_owned(),
            )),
        }
    }

    fn commit(
        &self,
        note: &NoteDocument,
        expected_revision: u64,
    ) -> Result<NoteDocument, StoreError> {
        if note.revision != expected_revision {
            return Err(StoreError::InvalidDocument(
                "candidate revision differs from expected revision",
            ));
        }
        let mut transfer = note.clone();
        if expected_revision == 0 {
            // The stored format correctly rejects revision zero. Encode a
            // new candidate as revision one, then the owner restores zero
            // before passing it to the NoteStore commit contract.
            transfer.revision = 1;
        }
        match self.round_trip(Request::Commit {
            expected_revision,
            document: encode_stored(&transfer),
        })? {
            Reply::Committed { document } => decode_document(document),
            Reply::Rejected { error } => Err(error.into()),
            _ => Err(StoreError::Corrupt(
                "Notes owner returned the wrong reply for commit".to_owned(),
            )),
        }
    }
}

/// Execute exactly one request. The caller owns the C1 gate around this
/// dispatch; each NoteStore method performs one complete storage operation.
pub fn dispatch(store: &impl NoteStore, request: Request) -> Reply {
    match request {
        Request::List { include_deleted } => match store.list(include_deleted) {
            Ok(notes) => Reply::Listed {
                notes: notes.into_iter().map(Into::into).collect(),
            },
            Err(error) => rejected(error),
        },
        Request::Load { id } => match store.load(ObjectId(id)) {
            Ok(document) => Reply::Loaded {
                document: document.map(|note| encode_stored(&note)),
            },
            Err(error) => rejected(error),
        },
        Request::LoadRevision { id, revision } => {
            match store.load_revision(ObjectId(id), revision) {
                Ok(document) => Reply::Loaded {
                    document: document.map(|note| encode_stored(&note)),
                },
                Err(error) => rejected(error),
            }
        }
        Request::Commit {
            expected_revision,
            document,
        } => {
            let candidate = decode_document(document).map(|mut note| {
                // Stored documents require a nonzero revision, while the
                // NoteStore API represents a new candidate with revision 0.
                // The transfer encoding uses revision 1 only for that initial
                // candidate; the owner restores the API value before commit.
                if expected_revision == 0 && note.revision == 1 {
                    note.revision = 0;
                }
                note
            });
            match candidate.and_then(|note| store.commit(&note, expected_revision)) {
                Ok(note) => Reply::Committed {
                    document: encode_stored(&note),
                },
                Err(error) => rejected(error),
            }
        }
    }
}

pub fn read_request(reader: &mut impl Read) -> io::Result<Request> {
    read_message(reader, MAX_REQUEST)
}

pub fn write_reply(writer: &mut impl Write, reply: &Reply) -> io::Result<()> {
    write_message(writer, reply, MAX_REPLY)
}

fn read_message<T: DeserializeOwned>(reader: &mut impl Read, maximum: usize) -> io::Result<T> {
    let mut header = [0_u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > maximum {
        return Err(invalid_frame());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| invalid_frame())?;
    bytes.resize(length, 0);
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_frame())
}

fn write_message<T: Serialize>(
    writer: &mut impl Write,
    message: &T,
    maximum: usize,
) -> io::Result<()> {
    let mut counter = CountingWriter::default();
    serde_json::to_writer(&mut counter, message).map_err(|_| invalid_frame())?;
    if counter.bytes == 0 || counter.bytes > maximum || counter.bytes > u32::MAX as usize {
        return Err(invalid_frame());
    }
    let mut frame = Vec::new();
    frame
        .try_reserve_exact(counter.bytes.saturating_add(4))
        .map_err(|_| invalid_frame())?;
    frame.extend_from_slice(&(counter.bytes as u32).to_be_bytes());
    serde_json::to_writer(&mut frame, message).map_err(|_| invalid_frame())?;
    writer.write_all(&frame)
}

#[derive(Default)]
struct CountingWriter {
    bytes: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .ok_or_else(invalid_frame)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Notes owner message")
}

fn decode_document(input: String) -> Result<NoteDocument, StoreError> {
    decode_stored(&input, &HostObjectIdSource::new())
        .map_err(|error| StoreError::Corrupt(error.to_string()))
}

fn rejected(error: StoreError) -> Reply {
    Reply::Rejected {
        error: match error {
            StoreError::RevisionConflict { expected, actual } => {
                WireStoreError::RevisionConflict { expected, actual }
            }
            StoreError::RevisionOverflow => WireStoreError::RevisionOverflow,
            StoreError::InvalidDocument(_) => WireStoreError::InvalidDocument,
            StoreError::SessionGateRejected
            | StoreError::SandboxViolation(_)
            | StoreError::Io(_)
            | StoreError::Corrupt(_)
            | StoreError::Unavailable => WireStoreError::Unavailable,
        },
    }
}

fn map_transport_error(error: io::Error) -> StoreError {
    if matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
    ) {
        StoreError::SessionGateRejected
    } else {
        StoreError::Io("Notes owner channel failed".to_owned())
    }
}

impl From<WireStoreError> for StoreError {
    fn from(error: WireStoreError) -> Self {
        match error {
            WireStoreError::Unavailable => Self::Unavailable,
            WireStoreError::RevisionConflict { expected, actual } => {
                Self::RevisionConflict { expected, actual }
            }
            WireStoreError::RevisionOverflow => Self::RevisionOverflow,
            WireStoreError::InvalidDocument => Self::InvalidDocument("owner rejected document"),
        }
    }
}

impl From<NoteSummary> for WireSummary {
    fn from(note: NoteSummary) -> Self {
        Self {
            id: note.id.0,
            title: note.title,
            updated_at: note.updated_at.0,
            revision: note.revision,
            workspace_id: note.workspace_id.map(|id| id.0),
            workspace_ids: note.workspace_ids.into_iter().map(|id| id.0).collect(),
            tags: note.tags,
            deleted: note.deleted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InMemoryNoteStore, NoteDocument};
    use std::thread;

    #[test]
    fn owner_channel_roundtrips_list_load_revision_and_commit() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let server_store = InMemoryNoteStore::new();
        let server_thread = thread::spawn(move || {
            for _ in 0..4 {
                let request = read_request(&mut server).unwrap();
                let reply = dispatch(&server_store, request);
                write_reply(&mut server, &reply).unwrap();
            }
        });

        let client_store = OwnerChannelNoteStore::new(client).unwrap();
        let input = NoteDocument::new(ObjectId(0x2401), "owner channel".to_owned(), Timestamp(9));
        let mut transfer = input.clone();
        transfer.revision = 1;
        assert!(decode_document(encode_stored(&transfer)).is_ok());
        let saved = client_store.commit(&input, 0).unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(client_store.load(saved.id).unwrap(), Some(saved.clone()));
        assert_eq!(
            client_store.load_revision(saved.id, 1).unwrap(),
            Some(saved.clone())
        );
        assert_eq!(
            client_store.list(false).unwrap(),
            vec![NoteSummary {
                id: saved.id,
                title: saved.title.clone(),
                updated_at: saved.updated_at,
                revision: saved.revision,
                workspace_id: saved.workspace_id,
                workspace_ids: saved.workspace_ids.clone(),
                tags: saved.tags.clone(),
                deleted: saved.deleted,
            }]
        );
        server_thread.join().unwrap();
    }

    #[test]
    fn owner_channel_reports_closed_peer_without_falling_back_to_host_storage() {
        let (client, peer) = UnixStream::pair().unwrap();
        drop(peer);
        let store = OwnerChannelNoteStore::new(client).unwrap();
        assert_eq!(store.list(false), Err(StoreError::SessionGateRejected));
    }

    #[test]
    fn owner_channel_rejects_oversized_frames_before_allocating_them() {
        let request = Request::Commit {
            expected_revision: 0,
            document: "x".repeat(1024),
        };
        let mut encoded = Vec::new();
        write_message(&mut encoded, &request, 64).unwrap_err();
        assert!(encoded.is_empty());
    }
}

impl From<WireSummary> for NoteSummary {
    fn from(note: WireSummary) -> Self {
        Self {
            id: ObjectId(note.id),
            title: note.title,
            updated_at: Timestamp(note.updated_at),
            revision: note.revision,
            workspace_id: note.workspace_id.map(WorkspaceId),
            workspace_ids: note.workspace_ids.into_iter().map(WorkspaceId).collect(),
            tags: note.tags,
            deleted: note.deleted,
        }
    }
}
