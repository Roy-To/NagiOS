//! Notes requests over the dedicated C3 child-to-owner channel.
//!
//! The channel is a capability created for one child. It has no path, profile,
//! or ObjectId selector beyond the note IDs inside the owner-validated Notes
//! object. PID 1 dispatches each request through its C1-bound NoteStore.

use crate::domain::{NoteDocument, NoteSummary, Timestamp};
use crate::identity::HostObjectIdSource;
use crate::markdown::{decode_stored, encode_stored, encode_stored_checked};
use crate::{NoteStore, StoreError};
use nagi_model::{ObjectId, WorkspaceId};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Maximum complete wire frame, including the four-byte length prefix.
pub const MAX_REQUEST: usize = 16 * 1024 * 1024;
/// Maximum complete wire frame, including the four-byte length prefix.
pub const MAX_REPLY: usize = 16 * 1024 * 1024;
const OWNER_ROUND_TRIP_BUDGET: Duration = Duration::from_secs(60);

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
    RestoreRevision {
        id: u64,
        saved_revision: u64,
        expected_revision: u64,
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
    Listed {
        notes: Vec<WireSummary>,
    },
    Loaded {
        document: Option<String>,
    },
    Committed {
        document: String,
    },
    Restored {
        document: String,
        activity_recorded: bool,
    },
    Rejected {
        error: WireStoreError,
    },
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
    SnapshotConflict { current_revision: Option<u64> },
    SnapshotNotApplied,
    OutcomeUnknown,
    RevisionOverflow,
    InvalidDocument,
}

/// Client-side NoteStore for an inherited, one-child owner channel.
pub struct OwnerChannelNoteStore {
    stream: Mutex<Option<UnixStream>>,
    round_trip_budget: Duration,
}

impl OwnerChannelNoteStore {
    pub fn new(stream: UnixStream) -> io::Result<Self> {
        Ok(Self {
            stream: Mutex::new(Some(stream)),
            round_trip_budget: OWNER_ROUND_TRIP_BUDGET,
        })
    }

    /// Restore one exact revision through the existing child owner.
    pub fn restore_saved_revision(
        &self,
        id: ObjectId,
        saved_revision: u64,
        expected_revision: u64,
    ) -> Result<(NoteDocument, bool), StoreError> {
        match self.round_trip(Request::RestoreRevision {
            id: id.0,
            saved_revision,
            expected_revision,
        })? {
            Reply::Restored {
                document,
                activity_recorded,
            } => {
                let note = decode_document(document).map_err(|_| StoreError::OutcomeUnknown)?;
                if note.id != id
                    || Some(note.revision) != expected_revision.checked_add(1)
                    || note.deleted
                {
                    return Err(StoreError::OutcomeUnknown);
                }
                Ok((note, activity_recorded))
            }
            Reply::Rejected { error } => Err(error.into()),
            _ => Err(StoreError::OutcomeUnknown),
        }
    }

    fn round_trip(&self, request: Request) -> Result<Reply, StoreError> {
        let mut stream = self
            .stream
            .lock()
            .map_err(|_| StoreError::Io("Notes owner channel lock poisoned".to_owned()))?;
        let frame = encode_message(&request, MAX_REQUEST).map_err(map_transport_error)?;
        let reply = {
            let channel = stream.as_ref().ok_or(StoreError::Unavailable)?;
            let mut io = DeadlineIo {
                stream: channel,
                deadline: Instant::now() + self.round_trip_budget,
            };
            io.write_all(&frame)
                .and_then(|()| read_message::<Reply>(&mut io, MAX_REPLY))
                .and_then(|reply| {
                    io.remaining()?;
                    match (&request, &reply) {
                        (_, Reply::Rejected { .. })
                        | (Request::List { .. }, Reply::Listed { .. })
                        | (
                            Request::Load { .. } | Request::LoadRevision { .. },
                            Reply::Loaded { .. },
                        )
                        | (Request::Commit { .. }, Reply::Committed { .. })
                        | (Request::RestoreRevision { .. }, Reply::Restored { .. }) => Ok(reply),
                        _ => Err(invalid_frame()),
                    }
                })
        };
        match reply {
            Ok(reply) => Ok(reply),
            Err(error) => {
                // A partial transfer leaves reply framing unusable.
                *stream = None;
                if matches!(
                    request,
                    Request::Commit { .. } | Request::RestoreRevision { .. }
                ) {
                    Err(StoreError::OutcomeUnknown)
                } else {
                    Err(map_transport_error(error))
                }
            }
        }
    }
}

// The entire frame exchange shares one deadline, including short reads and writes.
struct DeadlineIo<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl DeadlineIo<'_> {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }

    fn configure_timeout(&self, configured: io::Result<()>) -> io::Result<()> {
        match configured {
            // macOS can reject timeout setup after the peer closes. The
            // exchange can still read queued bytes or observe EOF immediately.
            Err(error)
                if cfg!(target_os = "macos")
                    && error.kind() == io::ErrorKind::InvalidInput
                    && self.stream.peer_addr().is_err_and(|error| {
                        matches!(
                            error.kind(),
                            io::ErrorKind::InvalidInput | io::ErrorKind::NotConnected
                        )
                    }) =>
            {
                Ok(())
            }
            result => result,
        }
    }
}

impl Read for DeadlineIo<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.configure_timeout(self.stream.set_read_timeout(Some(self.remaining()?)))?;
        self.stream.read(bytes)
    }
}

impl Write for DeadlineIo<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.configure_timeout(self.stream.set_write_timeout(Some(self.remaining()?)))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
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
        let document = encode_stored_checked(&transfer).map_err(StoreError::InvalidDocument)?;
        match self.round_trip(Request::Commit {
            expected_revision,
            document,
        })? {
            Reply::Committed { document } => {
                decode_document(document).map_err(|_| StoreError::OutcomeUnknown)
            }
            Reply::Rejected { error } => Err(error.into()),
            _ => Err(StoreError::Corrupt(
                "Notes owner returned the wrong reply for commit".to_owned(),
            )),
        }
    }
}

/// Size of the longest request that commits this stored document. Quoting makes
/// it larger than the document, so a note can reach this limit first.
pub(crate) fn commit_frame_length(document: String) -> io::Result<usize> {
    message_frame_length(&Request::Commit {
        expected_revision: u64::MAX,
        document,
    })
}

/// Execute exactly one request. The caller owns the C1 gate around this
/// dispatch; each NoteStore method performs one complete storage operation.
pub fn dispatch(store: &impl NoteStore, request: Request) -> Reply {
    dispatch_observing_commit(store, request, |_, _| {})
}

/// Observe a successful commit after the store operation has returned.
pub fn dispatch_observing_commit(
    store: &impl NoteStore,
    request: Request,
    committed: impl FnOnce(u64, &crate::NoteDocument),
) -> Reply {
    match request {
        Request::RestoreRevision { .. } => rejected(StoreError::Unavailable),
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
                Ok(note) => {
                    committed(expected_revision, &note);
                    Reply::Committed {
                        document: encode_stored(&note),
                    }
                }
                Err(error) => rejected(error),
            }
        }
    }
}

pub fn restored(note: &NoteDocument, activity_recorded: bool) -> Reply {
    Reply::Restored {
        document: encode_stored(note),
        activity_recorded,
    }
}

pub fn read_request(reader: &mut impl Read) -> io::Result<Request> {
    read_message(reader, MAX_REQUEST)
}

pub fn write_reply(writer: &mut impl Write, reply: &Reply) -> io::Result<()> {
    write_message(writer, reply, MAX_REPLY)
}

/// Encode a bounded reply frame. A result that cannot fit is unavailable
/// for a read. For a completed mutation the caller must read back the
/// document to resolve what was saved.
pub fn encode_reply_frame_or_unavailable(reply: &Reply) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    match write_reply(&mut frame, reply) {
        Ok(()) => Ok(frame),
        Err(error) if error.kind() == io::ErrorKind::InvalidData && frame.is_empty() => {
            let error = match reply {
                Reply::Committed { .. } | Reply::Restored { .. } => WireStoreError::OutcomeUnknown,
                _ => WireStoreError::Unavailable,
            };
            write_reply(&mut frame, &Reply::Rejected { error })?;
            Ok(frame)
        }
        Err(error) => Err(error),
    }
}

/// Retry an I/O operation after `EINTR`. A caller with an absolute deadline
/// must check that same deadline inside the operation closure on every retry.
pub fn retry_interrupted<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match operation() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

/// Classify one bounded `poll` slice. An interrupted slice is reported as no
/// readiness so the caller can recheck its owner and absolute deadline.
pub fn poll_slice_result(result: io::Result<i32>) -> io::Result<Option<i32>> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(None),
        Err(error) => Err(error),
        Ok(result) => Ok(Some(result)),
    }
}

/// Run one decoded request after fresh owner checks. The callback must be
/// bound to the same live C3 child and C1 Session. It is checked immediately
/// after decode, before lazy initialization, and again before dispatch.
pub fn dispatch_after_owner_revalidation(
    request: Request,
    initialized: &mut bool,
    mut revalidate_owner: impl FnMut() -> io::Result<()>,
    initialize: impl FnOnce() -> Result<(), StoreError>,
    dispatch: impl FnOnce(Request) -> Reply,
) -> io::Result<Reply> {
    revalidate_owner()?;
    if !*initialized {
        revalidate_owner()?;
        if initialize().is_err() {
            return Ok(Reply::Rejected {
                error: WireStoreError::Unavailable,
            });
        }
        *initialized = true;
    }
    revalidate_owner()?;
    Ok(dispatch(request))
}

fn read_message<T: DeserializeOwned>(reader: &mut impl Read, maximum: usize) -> io::Result<T> {
    let mut header = [0_u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    let frame_length = length.checked_add(header.len()).ok_or_else(invalid_frame)?;
    if length == 0 || frame_length > maximum {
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
    writer.write_all(&encode_message(message, maximum)?)
}

fn message_frame_length<T: Serialize>(message: &T) -> io::Result<usize> {
    let mut counter = CountingWriter::default();
    serde_json::to_writer(&mut counter, message).map_err(|_| invalid_frame())?;
    counter.bytes.checked_add(4).ok_or_else(invalid_frame)
}

fn encode_message<T: Serialize>(message: &T, maximum: usize) -> io::Result<Vec<u8>> {
    let frame_length = message_frame_length(message)?;
    let message_length = frame_length - 4;
    if message_length == 0 || frame_length > maximum || message_length > u32::MAX as usize {
        return Err(invalid_frame());
    }
    let mut frame = Vec::new();
    frame
        .try_reserve_exact(frame_length)
        .map_err(|_| invalid_frame())?;
    frame.extend_from_slice(&(message_length as u32).to_be_bytes());
    serde_json::to_writer(&mut frame, message).map_err(|_| invalid_frame())?;
    Ok(frame)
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

pub fn rejected(error: StoreError) -> Reply {
    Reply::Rejected {
        error: match error {
            StoreError::RevisionConflict { expected, actual } => {
                WireStoreError::RevisionConflict { expected, actual }
            }
            StoreError::SnapshotConflict { current_revision } => {
                WireStoreError::SnapshotConflict { current_revision }
            }
            StoreError::SnapshotNotApplied => WireStoreError::SnapshotNotApplied,
            StoreError::OutcomeUnknown => WireStoreError::OutcomeUnknown,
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
            WireStoreError::SnapshotConflict { current_revision } => {
                Self::SnapshotConflict { current_revision }
            }
            WireStoreError::SnapshotNotApplied => Self::SnapshotNotApplied,
            WireStoreError::OutcomeUnknown => Self::OutcomeUnknown,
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
    use crate::domain::{Block, BlockKind};
    use crate::{InMemoryNoteStore, NoteDocument};
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn restore_reply_keeps_document_success_separate_from_activity() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        let id = ObjectId(7);
        let mut note = NoteDocument::new(id, "Restored".to_owned(), Timestamp(3));
        note.revision = 4;
        let expected = note.clone();
        let responder = std::thread::spawn(move || {
            assert!(matches!(
                read_request(&mut peer).unwrap(),
                Request::RestoreRevision {
                    id: 7,
                    saved_revision: 1,
                    expected_revision: 3
                }
            ));
            write_reply(&mut peer, &restored(&note, false)).unwrap();
        });
        let store = OwnerChannelNoteStore::new(client).unwrap();
        assert_eq!(
            store.restore_saved_revision(id, 1, 3),
            Ok((expected, false))
        );
        responder.join().unwrap();
    }

    #[test]
    fn lost_restore_reply_is_unknown() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        let responder = std::thread::spawn(move || {
            assert!(matches!(
                read_request(&mut peer).unwrap(),
                Request::RestoreRevision { .. }
            ));
        });
        let store = OwnerChannelNoteStore::new(client).unwrap();
        assert_eq!(
            store.restore_saved_revision(ObjectId(7), 1, 3),
            Err(StoreError::OutcomeUnknown)
        );
        responder.join().unwrap();
    }

    #[test]
    fn owner_channel_bounds_silent_owner_round_trip() {
        use std::sync::mpsc;

        let (client, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut store = OwnerChannelNoteStore::new(client).unwrap();
        store.round_trip_budget = Duration::from_millis(100);
        let (done, result) = mpsc::channel();
        let caller = thread::spawn(move || {
            let first = store.list(false);
            let second = store.list(false);
            done.send((first, second)).unwrap();
        });

        assert!(matches!(
            read_request(&mut peer).unwrap(),
            Request::List {
                include_deleted: false
            },
        ));
        let bounded = result.recv_timeout(Duration::from_secs(2));
        drop(peer);
        caller.join().unwrap();

        let (first, second) = bounded.expect("silent Notes owner blocked the request");
        assert!(matches!(first, Err(StoreError::Io(_))));
        assert!(matches!(second, Err(StoreError::Unavailable)));
    }

    #[test]
    fn owner_channel_times_out_after_a_partial_reply() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let peer = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut peer).unwrap(),
                Request::List { .. }
            ));
            peer.write_all(&[0]).unwrap();
            let mut byte = [0];
            assert_eq!(peer.read(&mut byte).unwrap(), 0);
        });
        let mut store = OwnerChannelNoteStore::new(client).unwrap();
        store.round_trip_budget = Duration::from_millis(100);

        assert!(matches!(store.list(false), Err(StoreError::Io(_))));
        assert!(matches!(store.list(false), Err(StoreError::Unavailable)));
        peer.join().unwrap();
    }

    #[test]
    fn owner_channel_timeout_leaves_a_sent_commit_outcome_unknown() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let peer = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut peer).unwrap(),
                Request::Commit { .. }
            ));
            let mut byte = [0];
            assert_eq!(peer.read(&mut byte).unwrap(), 0);
        });
        let mut store = OwnerChannelNoteStore::new(client).unwrap();
        store.round_trip_budget = Duration::from_millis(100);
        let mut note = NoteDocument::new(ObjectId(0x2401), "commit".to_owned(), Timestamp(1));
        note.blocks.push(Block::new(
            ObjectId(0x2402),
            BlockKind::Paragraph("body".into()),
        ));

        assert!(matches!(
            store.commit(&note, 0),
            Err(StoreError::OutcomeUnknown)
        ));
        assert!(matches!(store.load(note.id), Err(StoreError::Unavailable)));
        peer.join().unwrap();
    }

    #[test]
    fn owner_channel_roundtrips_list_load_revision_and_commit() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let server_store = Arc::new(InMemoryNoteStore::new());
        let server_store_for_thread = Arc::clone(&server_store);
        let server_thread = thread::spawn(move || {
            for _ in 0..4 {
                let request = read_request(&mut server).unwrap();
                let reply = dispatch(server_store_for_thread.as_ref(), request);
                write_reply(&mut server, &reply).unwrap();
            }
            let mut unexpected = [0_u8; 1];
            assert_eq!(server.read(&mut unexpected).unwrap(), 0);
        });

        let client_store = OwnerChannelNoteStore::new(client).unwrap();
        let mut input =
            NoteDocument::new(ObjectId(0x2401), "owner channel".to_owned(), Timestamp(9));
        input.blocks.push(Block::new(
            ObjectId(0x2402),
            BlockKind::Paragraph(String::new()),
        ));
        let saved = client_store.commit(&input, 0).unwrap();
        let mut expected = input.clone();
        expected.revision = 1;
        assert_eq!(saved, expected);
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

        let mut empty_after_body = saved.clone();
        empty_after_body.blocks = vec![
            Block::new(
                ObjectId(0x2402),
                BlockKind::Paragraph("body paragraph".to_owned()),
            ),
            Block::new(ObjectId(0x2403), BlockKind::Paragraph(String::new())),
        ];
        assert_eq!(
            client_store.commit(&empty_after_body, saved.revision),
            Err(StoreError::InvalidDocument(
                "stored Markdown cannot reproduce this Notes document"
            )),
            "the product client must reject the unreadable update before sending it"
        );
        assert_eq!(
            server_store.load(saved.id).unwrap(),
            Some(saved.clone()),
            "a rejected update must leave the owner document untouched"
        );

        let mut marker_text = NoteDocument::new(
            ObjectId(0x2411),
            "marker-looking paragraph".to_owned(),
            Timestamp(10),
        );
        marker_text.blocks.push(Block::new(
            ObjectId(0x2412),
            BlockKind::Paragraph(
                "paragraph text\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
            ),
        ));
        assert_eq!(
            client_store.commit(&marker_text, 0),
            Err(StoreError::InvalidDocument(
                "stored Markdown cannot reproduce this Notes document"
            ))
        );
        marker_text.blocks[0].kind = BlockKind::Paragraph(
            "paragraph text\n\n\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
        );
        assert_eq!(
            client_store.commit(&marker_text, 0),
            Err(StoreError::InvalidDocument(
                "stored Markdown cannot reproduce this Notes document"
            )),
            "ambiguous marker text must be rejected before OwnerChannel dispatch"
        );
        drop(client_store);
        server_thread.join().unwrap();
    }

    #[test]
    fn lost_commit_reply_is_unknown_and_closes_the_connection() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        let owner = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut peer).unwrap(),
                Request::Commit { .. }
            ));
            // A reply of the wrong shape must never satisfy another request.
            write_reply(&mut peer, &Reply::Listed { notes: Vec::new() }).unwrap();
            assert_eq!(peer.read(&mut [0_u8; 1]).unwrap(), 0);
        });
        let store = OwnerChannelNoteStore::new(client).unwrap();
        let note = NoteDocument::new(ObjectId(1), "Draft".to_owned(), Timestamp(1));
        assert_eq!(store.commit(&note, 0), Err(StoreError::OutcomeUnknown));
        assert_eq!(store.load(note.id), Err(StoreError::Unavailable));
        owner.join().unwrap();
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

    #[test]
    fn owner_channel_rejects_oversized_request_and_reply_sends_before_writing() {
        let oversized = "x".repeat(MAX_REQUEST);
        let request = Request::Commit {
            expected_revision: 0,
            document: oversized.clone(),
        };
        let mut request_frame = Vec::new();
        assert_eq!(
            write_message(&mut request_frame, &request, MAX_REQUEST)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert!(request_frame.is_empty());

        let reply = Reply::Committed {
            document: oversized,
        };
        let mut reply_frame = Vec::new();
        assert_eq!(
            write_message(&mut reply_frame, &reply, MAX_REPLY)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert!(reply_frame.is_empty());
    }

    #[test]
    fn owner_channel_returns_bounded_rejection_for_oversized_reply_and_keeps_channel_open() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let server_thread = std::thread::spawn(move || {
            assert!(matches!(
                read_request(&mut server).unwrap(),
                Request::Load { id: 0x2401 }
            ));

            let oversized = Reply::Loaded {
                document: Some("x".repeat(MAX_REPLY)),
            };
            let frame = encode_reply_frame_or_unavailable(&oversized).unwrap();
            assert!(frame.len() <= MAX_REPLY);
            server.write_all(&frame).unwrap();

            assert!(matches!(
                read_request(&mut server).unwrap(),
                Request::List {
                    include_deleted: false
                }
            ));
            write_reply(&mut server, &Reply::Listed { notes: Vec::new() }).unwrap();
        });

        let store = OwnerChannelNoteStore::new(client).unwrap();
        assert_eq!(store.load(ObjectId(0x2401)), Err(StoreError::Unavailable));
        assert!(store.list(false).unwrap().is_empty());
        server_thread.join().unwrap();
    }

    #[test]
    fn owner_channel_oversized_completed_mutations_require_readback() {
        let document = "x".repeat(MAX_REPLY);
        for reply in [
            Reply::Committed {
                document: document.clone(),
            },
            Reply::Restored {
                document,
                activity_recorded: true,
            },
        ] {
            let frame = encode_reply_frame_or_unavailable(&reply).unwrap();
            assert!(matches!(
                read_message::<Reply>(&mut frame.as_slice(), MAX_REPLY).unwrap(),
                Reply::Rejected {
                    error: WireStoreError::OutcomeUnknown
                }
            ));
        }
    }

    #[test]
    fn owner_channel_retries_interrupted_io_without_masking_other_errors() {
        let mut attempts = 0;
        let result = retry_interrupted(|| {
            attempts += 1;
            if attempts == 1 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(7)
            }
        })
        .unwrap();
        assert_eq!(result, 7);
        assert_eq!(attempts, 2);

        let error =
            retry_interrupted(|| Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied)))
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

        let mut stopped = false;
        let mut attempts = 0;
        let error = retry_interrupted(|| {
            attempts += 1;
            if attempts == 1 {
                stopped = true;
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else if stopped {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(attempts, 2);

        let mut deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let mut attempts = 0;
        let error = retry_interrupted(|| {
            attempts += 1;
            if attempts == 1 {
                deadline = std::time::Instant::now();
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else if std::time::Instant::now() >= deadline {
                Err(io::Error::from(io::ErrorKind::TimedOut))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(attempts, 2);
    }

    #[test]
    fn owner_channel_treats_interrupted_poll_as_an_empty_slice() {
        assert_eq!(
            poll_slice_result(Err(io::Error::from(io::ErrorKind::Interrupted))).unwrap(),
            None
        );
        assert_eq!(poll_slice_result(Ok(0)).unwrap(), Some(0));

        let error =
            poll_slice_result(Err(io::Error::from(io::ErrorKind::PermissionDenied))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn owner_channel_accepts_a_frame_at_the_complete_sixteen_mibibyte_limit() {
        let value = "x".repeat(MAX_REQUEST - 4 - 2);
        let mut frame = Vec::new();
        write_message(&mut frame, &value, MAX_REQUEST).unwrap();

        assert_eq!(frame.len(), MAX_REQUEST);
        assert_eq!(
            read_message::<String>(&mut frame.as_slice(), MAX_REQUEST).unwrap(),
            value
        );
    }

    #[test]
    fn owner_channel_rechecks_after_decode_before_initialize_and_dispatch() {
        let events = RefCell::new(vec!["decoded"]);
        let mut initialized = false;
        let reply = dispatch_after_owner_revalidation(
            Request::List {
                include_deleted: false,
            },
            &mut initialized,
            || {
                events.borrow_mut().push("same-child-session-live");
                Ok(())
            },
            || {
                events.borrow_mut().push("initialize");
                Ok(())
            },
            |_| {
                events.borrow_mut().push("dispatch");
                Reply::Listed { notes: Vec::new() }
            },
        )
        .unwrap();

        assert!(initialized);
        assert!(matches!(reply, Reply::Listed { notes } if notes.is_empty()));
        assert_eq!(
            events.into_inner(),
            [
                "decoded",
                "same-child-session-live",
                "same-child-session-live",
                "initialize",
                "same-child-session-live",
                "dispatch",
            ]
        );
    }

    #[test]
    fn owner_channel_denies_if_owner_revalidation_fails_before_dispatch() {
        let mut checks = 0;
        let mut initialized = false;
        let result = dispatch_after_owner_revalidation(
            Request::List {
                include_deleted: false,
            },
            &mut initialized,
            || {
                checks += 1;
                if checks == 3 {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(())
                }
            },
            || Ok(()),
            |_| panic!("dispatch must not run after owner revalidation fails"),
        );

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(checks, 3);
        assert!(initialized);
    }

    #[test]
    fn owner_channel_denies_if_owner_revalidation_fails_before_initialize() {
        let mut checks = 0;
        let mut initialized = false;
        let result = dispatch_after_owner_revalidation(
            Request::List {
                include_deleted: false,
            },
            &mut initialized,
            || {
                checks += 1;
                if checks == 2 {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(())
                }
            },
            || panic!("initialization must not run after owner revalidation fails"),
            |_| panic!("dispatch must not run after owner revalidation fails"),
        );

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(checks, 2);
        assert!(!initialized);
    }

    #[test]
    fn owner_channel_uses_sixteen_mibibyte_request_and_reply_caps() {
        assert_eq!(MAX_REQUEST, 16 * 1024 * 1024);
        assert_eq!(MAX_REPLY, 16 * 1024 * 1024);
    }

    #[test]
    fn owner_channel_rejects_oversized_request_and_reply_headers_before_body_read() {
        let request = Request::List {
            include_deleted: false,
        };
        let frame = encode_message(&request, MAX_REQUEST).unwrap();
        assert!(matches!(
            read_request(&mut frame.as_slice()).unwrap(),
            Request::List {
                include_deleted: false
            }
        ));
        for end in 0..frame.len() {
            assert_eq!(
                read_request(&mut &frame[..end]).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "prefix length {end}"
            );
        }
        let wrong_type = serde_json::json!({"operation": "list", "include_deleted": "false"});
        let frame = encode_message(&wrong_type, MAX_REQUEST).unwrap();
        assert_eq!(
            read_request(&mut frame.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let request_header = ((MAX_REQUEST - 3) as u32).to_be_bytes();
        let mut request_header = &request_header[..];
        assert_eq!(
            read_request(&mut request_header).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let reply_header = ((MAX_REPLY - 3) as u32).to_be_bytes();
        let mut reply_header = &reply_header[..];
        assert_eq!(
            read_message::<Reply>(&mut reply_header, MAX_REPLY)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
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
