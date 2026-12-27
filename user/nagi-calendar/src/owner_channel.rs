//! Bounded three-operation Calendar snapshot channel between one Calendar
//! child and its PID 1 owner. The channel carries no ObjectId, profile, path,
//! or Session selector; the caller binds its provider to one live C1 Session.

use crate::snapshot_session::{
    CalendarSnapshotProvider, LegacySnapshotProvider, SnapshotProviderError,
};
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

/// Maximum complete request or reply frame, including its four-byte length.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// C1's current profile snapshot storage accepts at most one MiB.
pub const MAX_SNAPSHOT_BYTES: usize = 1_048_576;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum CalendarOwnerRequest {
    Read,
    CreateInitial {
        bytes: Vec<u8>,
    },
    Replace {
        expected_revision: u64,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum CalendarOwnerReply {
    Snapshot { snapshot: Option<WireSnapshot> },
    ReadUnavailable,
    WriteOutcome { outcome: CalendarOwnerWriteOutcome },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSnapshot {
    pub revision: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum CalendarOwnerWriteOutcome {
    Applied {
        revision: u64,
    },
    Conflict {
        current_revision: Option<u64>,
    },
    /// The owner's one-time initialization claim already exists; no write ran.
    AlreadyInitialized,
    NotApplied,
    OutcomeUnknown,
}

/// Calendar's client for the exclusive, same-child owner stream supplied by
/// C3. It issues exactly one request per method call and never resends writes.
pub struct CalendarOwnerClient {
    stream: UnixStream,
    poisoned: bool,
}

impl CalendarOwnerClient {
    pub fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            poisoned: false,
        }
    }

    fn read_call(&mut self) -> io::Result<CalendarOwnerReply> {
        let frame = encode_frame(&CalendarOwnerRequest::Read)?;
        self.exchange(&frame)
    }

    fn exchange(&mut self, frame: &[u8]) -> io::Result<CalendarOwnerReply> {
        if self.poisoned {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Calendar owner channel is unusable after a transport error",
            ));
        }
        match self
            .stream
            .write_all(frame)
            .and_then(|()| read_frame(&mut self.stream))
        {
            Ok(reply) => Ok(reply),
            Err(error) => {
                // A partial request, EOF, or malformed/partial reply leaves
                // stream framing uncertain. Do not reuse this connection.
                self.poisoned = true;
                Err(error)
            }
        }
    }

    fn write_call(
        &mut self,
        request: CalendarOwnerRequest,
    ) -> ConditionalWriteOutcome<SnapshotProviderError> {
        if validate_request(&request).is_err() {
            return ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::Unavailable,
            };
        }
        if self.poisoned {
            return ConditionalWriteOutcome::OutcomeUnknown {
                error: SnapshotProviderError::Unavailable,
            };
        }
        let frame = match encode_frame(&request) {
            Ok(frame) => frame,
            Err(_) => {
                return ConditionalWriteOutcome::NotApplied {
                    error: SnapshotProviderError::Unavailable,
                }
            }
        };
        match self.exchange(&frame) {
            Ok(CalendarOwnerReply::WriteOutcome { outcome })
                if valid_wire_write_outcome(&outcome) =>
            {
                outcome.into_provider_outcome()
            }
            // The owner may have completed the operation before the reply was
            // lost or malformed. Treat it as uncertain and require a later
            // explicit Read; never repeat the request here.
            _ => {
                self.poisoned = true;
                ConditionalWriteOutcome::OutcomeUnknown {
                    error: SnapshotProviderError::Unavailable,
                }
            }
        }
    }
}

impl CalendarSnapshotProvider for CalendarOwnerClient {
    fn read_snapshot(&mut self) -> Result<Option<Snapshot>, SnapshotProviderError> {
        match self
            .read_call()
            .map_err(|_| SnapshotProviderError::Unavailable)?
        {
            CalendarOwnerReply::Snapshot { snapshot } => {
                let decoded = snapshot.map(WireSnapshot::into_snapshot).transpose();
                match decoded {
                    Ok(snapshot) => Ok(snapshot),
                    Err(_) => {
                        self.poisoned = true;
                        Err(SnapshotProviderError::Unavailable)
                    }
                }
            }
            CalendarOwnerReply::ReadUnavailable => Err(SnapshotProviderError::Unavailable),
            _ => {
                self.poisoned = true;
                Err(SnapshotProviderError::Unavailable)
            }
        }
    }

    fn create_initial(&mut self, bytes: &[u8]) -> ConditionalWriteOutcome<SnapshotProviderError> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::Unavailable,
            };
        }
        self.write_call(CalendarOwnerRequest::CreateInitial {
            bytes: bytes.to_vec(),
        })
    }

    fn replace(
        &mut self,
        expected_revision: Revision,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<SnapshotProviderError> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::Unavailable,
            };
        }
        self.write_call(CalendarOwnerRequest::Replace {
            expected_revision: expected_revision.get(),
            bytes: bytes.to_vec(),
        })
    }
}

/// Decode one bounded request frame from a dedicated child stream.
pub fn read_request(reader: &mut impl Read) -> io::Result<CalendarOwnerRequest> {
    let request: CalendarOwnerRequest = read_frame(reader)?;
    validate_request(&request)?;
    Ok(request)
}

/// Execute one request through the owner-bound provider supplied by PID 1.
/// `LegacySnapshotProvider<AuthorizedProfileSnapshot>` performs the C1 claim
/// only for CreateInitial and keeps its owner-assigned object key private.
/// The enclosing PID 1 caller must revalidate the exact C3 child generation
/// before dispatch; the provider revalidates the same C1 Session on storage.
pub fn dispatch_request(
    provider: &mut impl CalendarSnapshotProvider,
    request: CalendarOwnerRequest,
) -> CalendarOwnerReply {
    if validate_request(&request).is_err() {
        return match request {
            CalendarOwnerRequest::Read => CalendarOwnerReply::ReadUnavailable,
            CalendarOwnerRequest::CreateInitial { .. } | CalendarOwnerRequest::Replace { .. } => {
                CalendarOwnerReply::WriteOutcome {
                    outcome: CalendarOwnerWriteOutcome::NotApplied,
                }
            }
        };
    }
    match request {
        CalendarOwnerRequest::Read => match provider.read_snapshot() {
            Ok(Some(snapshot)) if snapshot.bytes.len() <= MAX_SNAPSHOT_BYTES => {
                CalendarOwnerReply::Snapshot {
                    snapshot: Some(WireSnapshot::from(snapshot)),
                }
            }
            Ok(None) => CalendarOwnerReply::Snapshot { snapshot: None },
            Ok(Some(_)) => CalendarOwnerReply::ReadUnavailable,
            Err(_) => CalendarOwnerReply::ReadUnavailable,
        },
        CalendarOwnerRequest::CreateInitial { bytes } => CalendarOwnerReply::WriteOutcome {
            outcome: write_outcome_to_wire(provider.create_initial(&bytes)),
        },
        CalendarOwnerRequest::Replace {
            expected_revision,
            bytes,
        } => {
            let Some(revision) = Revision::new(expected_revision) else {
                return CalendarOwnerReply::WriteOutcome {
                    outcome: CalendarOwnerWriteOutcome::NotApplied,
                };
            };
            CalendarOwnerReply::WriteOutcome {
                outcome: write_outcome_to_wire(provider.replace(revision, &bytes)),
            }
        }
    }
}

/// Compatibility constructor for the current PID 1 C1 snapshot scope.
pub fn owner_scoped_provider<I>(scope: I) -> LegacySnapshotProvider<I>
where
    I: crate::snapshot_session::CalendarSnapshotScope,
{
    LegacySnapshotProvider::new(scope)
}

/// Write one reply. An oversized or malformed reply is never partially sent.
pub fn write_reply(writer: &mut impl Write, reply: &CalendarOwnerReply) -> io::Result<()> {
    if matches!(reply, CalendarOwnerReply::Snapshot { snapshot: Some(snapshot) } if snapshot.bytes.len() > MAX_SNAPSHOT_BYTES)
    {
        return Err(invalid_frame());
    }
    let frame = encode_frame(reply)?;
    writer.write_all(&frame)
}

fn validate_request(request: &CalendarOwnerRequest) -> io::Result<()> {
    match request {
        CalendarOwnerRequest::Read => Ok(()),
        CalendarOwnerRequest::CreateInitial { bytes }
        | CalendarOwnerRequest::Replace { bytes, .. }
            if bytes.len() <= MAX_SNAPSHOT_BYTES =>
        {
            match request {
                CalendarOwnerRequest::Replace {
                    expected_revision, ..
                } if Revision::new(*expected_revision).is_none() => Err(invalid_frame()),
                _ => Ok(()),
            }
        }
        _ => Err(invalid_frame()),
    }
}

fn valid_wire_write_outcome(outcome: &CalendarOwnerWriteOutcome) -> bool {
    match outcome {
        CalendarOwnerWriteOutcome::Applied { revision } => Revision::new(*revision).is_some(),
        CalendarOwnerWriteOutcome::Conflict {
            current_revision: Some(revision),
        } => Revision::new(*revision).is_some(),
        CalendarOwnerWriteOutcome::Conflict {
            current_revision: None,
        }
        | CalendarOwnerWriteOutcome::AlreadyInitialized
        | CalendarOwnerWriteOutcome::NotApplied
        | CalendarOwnerWriteOutcome::OutcomeUnknown => true,
    }
}

fn encode_frame<T: Serialize>(message: &T) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(message).map_err(|_| invalid_frame())?;
    let frame_bytes = bytes.len().checked_add(4).ok_or_else(invalid_frame)?;
    if bytes.is_empty() || frame_bytes > MAX_FRAME_BYTES || bytes.len() > u32::MAX as usize {
        return Err(invalid_frame());
    }
    let mut frame = Vec::new();
    frame
        .try_reserve_exact(frame_bytes)
        .map_err(|_| invalid_frame())?;
    frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    frame.append(&mut bytes);
    Ok(frame)
}

fn read_frame<T: serde::de::DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    let frame_bytes = length.checked_add(header.len()).ok_or_else(invalid_frame)?;
    if length == 0 || frame_bytes > MAX_FRAME_BYTES {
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

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Calendar owner frame")
}

impl WireSnapshot {
    fn into_snapshot(self) -> io::Result<Snapshot> {
        if self.bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(invalid_frame());
        }
        let revision = Revision::new(self.revision).ok_or_else(invalid_frame)?;
        Ok(Snapshot::new(revision, self.bytes))
    }
}

impl From<Snapshot> for WireSnapshot {
    fn from(snapshot: Snapshot) -> Self {
        Self {
            revision: snapshot.revision.get(),
            bytes: snapshot.bytes,
        }
    }
}

impl CalendarOwnerWriteOutcome {
    fn into_provider_outcome(self) -> ConditionalWriteOutcome<SnapshotProviderError> {
        match self {
            Self::Applied { revision } => Revision::new(revision)
                .map(|revision| ConditionalWriteOutcome::Applied { revision })
                .unwrap_or(ConditionalWriteOutcome::OutcomeUnknown {
                    error: SnapshotProviderError::Unavailable,
                }),
            Self::Conflict { current_revision } => {
                if current_revision.is_some_and(|revision| Revision::new(revision).is_none()) {
                    return ConditionalWriteOutcome::OutcomeUnknown {
                        error: SnapshotProviderError::Unavailable,
                    };
                }
                ConditionalWriteOutcome::Conflict {
                    current_revision: current_revision.and_then(Revision::new),
                }
            }
            Self::AlreadyInitialized => ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::InitializationAlreadyClaimed,
            },
            Self::NotApplied => ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::Unavailable,
            },
            Self::OutcomeUnknown => ConditionalWriteOutcome::OutcomeUnknown {
                error: SnapshotProviderError::Unavailable,
            },
        }
    }
}

fn write_outcome_to_wire(
    outcome: ConditionalWriteOutcome<SnapshotProviderError>,
) -> CalendarOwnerWriteOutcome {
    match outcome {
        ConditionalWriteOutcome::Applied { revision } => CalendarOwnerWriteOutcome::Applied {
            revision: revision.get(),
        },
        ConditionalWriteOutcome::Conflict { current_revision } => {
            CalendarOwnerWriteOutcome::Conflict {
                current_revision: current_revision.map(Revision::get),
            }
        }
        ConditionalWriteOutcome::NotApplied { error }
            if error == SnapshotProviderError::InitializationAlreadyClaimed =>
        {
            CalendarOwnerWriteOutcome::AlreadyInitialized
        }
        ConditionalWriteOutcome::NotApplied { .. } => CalendarOwnerWriteOutcome::NotApplied,
        ConditionalWriteOutcome::OutcomeUnknown { .. } => CalendarOwnerWriteOutcome::OutcomeUnknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::CalendarProductRuntime;
    use crate::snapshot_session::CalendarSnapshotScope;
    use crate::snapshot_session::{CalendarEdit, CalendarSession};
    use nagi_calendar_core::model::{EventDraft, Interval, Schedule};
    use nagi_calendar_core::snapshot::StoreSnapshot;
    use nagi_calendar_core::time::{FixedClock, Instant};
    use nagi_calendar_core::ObjectId;
    use nagi_persistence_contract::SnapshotStorage;
    use std::thread;

    #[derive(Default)]
    struct MemoryProvider {
        snapshot: Option<Snapshot>,
        initialized: bool,
        reads: usize,
        writes: usize,
        unknown: bool,
        unknown_replace_once: bool,
    }

    impl CalendarSnapshotProvider for MemoryProvider {
        fn read_snapshot(&mut self) -> Result<Option<Snapshot>, SnapshotProviderError> {
            self.reads += 1;
            Ok(self.snapshot.clone())
        }

        fn create_initial(
            &mut self,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<SnapshotProviderError> {
            self.writes += 1;
            if self.initialized {
                return ConditionalWriteOutcome::Conflict {
                    current_revision: self.snapshot.as_ref().map(|item| item.revision),
                };
            }
            self.initialized = true;
            self.snapshot = Some(Snapshot::new(Revision::new(1).unwrap(), bytes.to_vec()));
            if self.unknown {
                ConditionalWriteOutcome::OutcomeUnknown {
                    error: SnapshotProviderError::Unavailable,
                }
            } else {
                ConditionalWriteOutcome::Applied {
                    revision: Revision::new(1).unwrap(),
                }
            }
        }

        fn replace(
            &mut self,
            expected_revision: Revision,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<SnapshotProviderError> {
            self.writes += 1;
            if self.snapshot.as_ref().map(|item| item.revision) != Some(expected_revision) {
                return ConditionalWriteOutcome::Conflict {
                    current_revision: self.snapshot.as_ref().map(|item| item.revision),
                };
            }
            let revision = Revision::new(expected_revision.get() + 1).unwrap();
            self.snapshot = Some(Snapshot::new(revision, bytes.to_vec()));
            if self.unknown_replace_once {
                self.unknown_replace_once = false;
                return ConditionalWriteOutcome::OutcomeUnknown {
                    error: SnapshotProviderError::Unavailable,
                };
            }
            ConditionalWriteOutcome::Applied { revision }
        }
    }

    #[test]
    fn wire_has_only_the_three_owner_operations_and_no_storage_selector() {
        for request in [
            CalendarOwnerRequest::Read,
            CalendarOwnerRequest::CreateInitial { bytes: vec![1, 2] },
            CalendarOwnerRequest::Replace {
                expected_revision: 7,
                bytes: vec![3],
            },
        ] {
            let frame = encode_frame(&request).unwrap();
            let decoded = read_request(&mut frame.as_slice()).unwrap();
            assert_eq!(encode_frame(&decoded).unwrap(), frame);
            for end in 0..frame.len() {
                assert_eq!(
                    read_request(&mut &frame[..end]).unwrap_err().kind(),
                    io::ErrorKind::UnexpectedEof,
                    "prefix length {end}"
                );
            }
            let json = std::str::from_utf8(&frame[4..]).unwrap();
            assert!(!json.contains("object_id"));
            assert!(!json.contains("profile"));
            assert!(!json.contains("path"));
        }
        let wrong_type = serde_json::json!({"operation": "create_initial", "bytes": false});
        let frame = encode_frame(&wrong_type).unwrap();
        assert_eq!(
            read_request(&mut frame.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let oversized = ((MAX_FRAME_BYTES - 3) as u32).to_be_bytes();
        assert_eq!(
            read_request(&mut oversized.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn client_and_owner_dispatch_read_create_and_replace_one_snapshot() {
        let (client_stream, mut owner_stream) = UnixStream::pair().unwrap();
        let owner_thread = thread::spawn(move || {
            let mut provider = MemoryProvider::default();
            for _ in 0..4 {
                let request = read_request(&mut owner_stream).unwrap();
                let reply = dispatch_request(&mut provider, request);
                write_reply(&mut owner_stream, &reply).unwrap();
            }
            assert_eq!(provider.writes, 2);
            provider
        });
        let mut client = CalendarOwnerClient::new(client_stream);
        assert!(client.read_snapshot().unwrap().is_none());
        assert!(matches!(
            client.create_initial(b"first"),
            ConditionalWriteOutcome::Applied { .. }
        ));
        assert_eq!(client.read_snapshot().unwrap().unwrap().bytes, b"first");
        let revision = Revision::new(1).unwrap();
        assert!(matches!(
            client.replace(revision, b"second"),
            ConditionalWriteOutcome::Applied { .. }
        ));
        assert_eq!(
            owner_thread.join().unwrap().snapshot.unwrap().bytes,
            b"second"
        );
    }

    #[test]
    fn calendar_session_uses_owner_channel_for_initial_create_and_revision_replace() {
        let (client_stream, mut owner_stream) = UnixStream::pair().unwrap();
        let owner_thread = thread::spawn(move || {
            let mut provider = MemoryProvider::default();
            for _ in 0..5 {
                let request = read_request(&mut owner_stream).unwrap();
                let reply = dispatch_request(&mut provider, request);
                write_reply(&mut owner_stream, &reply).unwrap();
            }
            provider
        });

        let mut session = CalendarSession::open_with_provider(
            CalendarOwnerClient::new(client_stream),
            FixedClock(1_000_000_000),
        )
        .unwrap();
        let draft = EventDraft::new(
            session.calendar_id().clone(),
            "Owner channel event",
            Schedule::Instant(Interval::new(Instant(2_000_000), Instant(3_000_000)).unwrap()),
        );
        let event = session.commit(CalendarEdit::Create(draft)).unwrap();
        assert_eq!(event.id.as_str(), "event_1");
        drop(session);

        let saved = owner_thread.join().unwrap().snapshot.unwrap();
        let snapshot = StoreSnapshot::from_bytes(&saved.bytes).unwrap();
        assert_eq!(snapshot.events.len(), 1);
        assert_eq!(snapshot.events[0].id.as_str(), "event_1");
        assert_eq!(saved.revision.get(), 2);
    }

    #[test]
    fn product_runtime_installs_the_same_child_owner_channel_before_store_use() {
        use nagi_desktop_surface_contract::{
            SurfaceClientConfig, SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
        };

        let (app_surface, desktop_surface) = UnixStream::pair().unwrap();
        let ready = SurfaceReady {
            surface_id: 31,
            surface_generation: 9,
            max_width: 800,
            max_height: 600,
        };
        let owner = SurfaceOwnerBinding::new("calendar-session", 44, 5, 31, 9).unwrap();
        let config = SurfaceClientConfig {
            app_id: nagi_calendar_core::AppId::from_identifier(b"org.nagi.calendar"),
            desktop_id: nagi_calendar_core::AppId::from_identifier(b"org.nagi.desktop"),
            correlation_id: ready.correlation_id(),
        };
        let mut surface_server = SurfaceServer::new(desktop_surface, owner, config, ready).unwrap();
        surface_server.initialize().unwrap();

        let (owner_client_stream, mut owner_stream) = UnixStream::pair().unwrap();
        let owner_thread = thread::spawn(move || {
            let mut provider = MemoryProvider::default();
            for _ in 0..4 {
                let request = read_request(&mut owner_stream).unwrap();
                let reply = dispatch_request(&mut provider, request);
                write_reply(&mut owner_stream, &reply).unwrap();
            }
            provider
        });

        let mut runtime = CalendarProductRuntime::from_inherited_stream(app_surface).unwrap();
        assert_eq!(runtime.surface_ready(), ready);
        runtime
            .install_owner_channel(CalendarOwnerClient::new(owner_client_stream))
            .unwrap();
        assert!(runtime.has_c1_provider());
        runtime.refresh_session().unwrap();
        assert!(runtime
            .event_store()
            .list(
                &nagi_calendar_core::model::CalendarId::new("cal_1").unwrap(),
                10
            )
            .unwrap()
            .is_empty());

        let provider = owner_thread.join().unwrap();
        assert_eq!(provider.reads, 3);
        assert_eq!(provider.writes, 1);
        assert!(provider.initialized);
        drop(runtime);
        drop(surface_server);
    }

    #[test]
    fn unknown_replace_reconciles_by_read_then_accepts_the_next_explicit_edit() {
        let (client_stream, mut owner_stream) = UnixStream::pair().unwrap();
        let owner_thread = thread::spawn(move || {
            let mut provider = MemoryProvider::default();
            for _ in 0..8 {
                let request = read_request(&mut owner_stream).unwrap();
                let initial_create = matches!(&request, CalendarOwnerRequest::CreateInitial { .. });
                let reply = dispatch_request(&mut provider, request);
                if initial_create {
                    provider.unknown_replace_once = true;
                }
                write_reply(&mut owner_stream, &reply).unwrap();
            }
            assert_eq!(provider.writes, 3, "unknown replace is never replayed");
            provider
        });

        let mut session = CalendarSession::open_with_provider(
            CalendarOwnerClient::new(client_stream),
            FixedClock(1_000_000_000),
        )
        .unwrap();
        let first = EventDraft::new(
            session.calendar_id().clone(),
            "May have committed",
            Schedule::Instant(Interval::new(Instant(2_000_000), Instant(3_000_000)).unwrap()),
        );
        assert_eq!(
            session.commit(CalendarEdit::Create(first)),
            Err(crate::snapshot_session::SaveRejected::StateUnknown)
        );
        assert!(session.events().unwrap().is_empty());

        session.reload().unwrap();
        let reconciled = session.events().unwrap();
        assert_eq!(reconciled.len(), 1);
        assert_eq!(reconciled[0].id.as_str(), "event_1");

        let second = EventDraft::new(
            session.calendar_id().clone(),
            "Explicit next edit",
            Schedule::Instant(Interval::new(Instant(4_000_000), Instant(5_000_000)).unwrap()),
        );
        let saved = session.commit(CalendarEdit::Create(second)).unwrap();
        assert_eq!(saved.id.as_str(), "event_2");
        drop(session);

        let provider = owner_thread.join().unwrap();
        let snapshot = StoreSnapshot::from_bytes(&provider.snapshot.unwrap().bytes).unwrap();
        assert_eq!(snapshot.events.len(), 2);
    }

    #[test]
    fn a_lost_write_reply_is_unknown_and_the_client_does_not_resend() {
        let (client_stream, mut owner_stream) = UnixStream::pair().unwrap();
        let owner_thread = thread::spawn(move || {
            let request = read_request(&mut owner_stream).unwrap();
            assert!(matches!(
                request,
                CalendarOwnerRequest::CreateInitial { .. }
            ));
            owner_stream
                .set_read_timeout(Some(std::time::Duration::from_millis(100)))
                .unwrap();
            let mut header = [0; 4];
            assert_eq!(
                owner_stream.read_exact(&mut header).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            // The owner may have applied the request before its reply is lost.
        });
        let mut client = CalendarOwnerClient::new(client_stream);
        assert!(matches!(
            client.create_initial(b"once"),
            ConditionalWriteOutcome::OutcomeUnknown { .. }
        ));
        owner_thread.join().unwrap();
    }

    #[test]
    fn partial_reply_poisoning_prevents_reusing_the_owner_connection() {
        use std::net::Shutdown;
        use std::time::Duration;

        let (client_stream, mut owner_stream) = UnixStream::pair().unwrap();
        let owner_thread = thread::spawn(move || {
            let request = read_request(&mut owner_stream).unwrap();
            assert!(matches!(
                request,
                CalendarOwnerRequest::CreateInitial { .. }
            ));
            owner_stream.write_all(&[0, 0]).unwrap();
            owner_stream.shutdown(Shutdown::Write).unwrap();
            owner_stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let mut next_request = [0; 4];
            assert_eq!(
                owner_stream
                    .read_exact(&mut next_request)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
        });

        let mut client = CalendarOwnerClient::new(client_stream);
        assert!(matches!(
            client.create_initial(b"maybe applied"),
            ConditionalWriteOutcome::OutcomeUnknown { .. }
        ));
        assert_eq!(
            client.read_snapshot(),
            Err(SnapshotProviderError::Unavailable)
        );
        owner_thread.join().unwrap();
    }

    #[test]
    fn oversized_initial_snapshot_is_rejected_before_provider_dispatch() {
        let mut provider = MemoryProvider::default();
        let reply = dispatch_request(
            &mut provider,
            CalendarOwnerRequest::CreateInitial {
                bytes: vec![0; MAX_SNAPSHOT_BYTES + 1],
            },
        );
        assert!(matches!(
            reply,
            CalendarOwnerReply::WriteOutcome {
                outcome: CalendarOwnerWriteOutcome::NotApplied
            }
        ));
        assert_eq!(provider.writes, 0);
        assert!(!provider.initialized);
    }

    #[test]
    fn invalid_revision_and_oversized_snapshot_are_rejected_before_dispatch() {
        assert_eq!(
            validate_request(&CalendarOwnerRequest::Replace {
                expected_revision: 0,
                bytes: Vec::new(),
            })
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            validate_request(&CalendarOwnerRequest::CreateInitial {
                bytes: vec![0; MAX_SNAPSHOT_BYTES + 1],
            })
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
        let mut provider = MemoryProvider::default();
        assert!(matches!(
            dispatch_request(
                &mut provider,
                CalendarOwnerRequest::Replace {
                    expected_revision: 0,
                    bytes: Vec::new(),
                }
            ),
            CalendarOwnerReply::WriteOutcome {
                outcome: CalendarOwnerWriteOutcome::NotApplied
            }
        ));
        assert_eq!(provider.writes, 0);
    }

    #[test]
    fn existing_pid1_scope_claims_only_on_the_initial_create_operation() {
        struct Scope {
            object: ObjectId,
            saved: Option<Snapshot>,
            claims: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        }

        impl SnapshotStorage for Scope {
            type Error = ();

            fn read(&self, _key: ObjectId) -> Result<Option<Snapshot>, ()> {
                Ok(self.saved.clone())
            }

            fn compare_and_replace(
                &mut self,
                _key: ObjectId,
                expected: Option<Revision>,
                bytes: &[u8],
            ) -> ConditionalWriteOutcome<()> {
                let current = self.saved.as_ref().map(|item| item.revision);
                if current != expected {
                    return ConditionalWriteOutcome::Conflict {
                        current_revision: current,
                    };
                }
                let revision = Revision::new(current.map_or(1, |value| value.get() + 1)).unwrap();
                self.saved = Some(Snapshot::new(revision, bytes.to_vec()));
                ConditionalWriteOutcome::Applied { revision }
            }
        }

        impl CalendarSnapshotScope for Scope {
            type ScopeError = ();
            type StorageError = ();

            fn claim_initialization(&mut self) -> Result<bool, ()> {
                Ok(self
                    .claims
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    == 0)
            }

            fn with_storage<R>(
                &mut self,
                operation: impl FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = ()>) -> R,
            ) -> Result<R, ()> {
                Ok(operation(self.object, self))
            }
        }

        let claims = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let scope = Scope {
            object: ObjectId(17),
            saved: None,
            claims: claims.clone(),
        };
        let mut provider = owner_scoped_provider(scope);
        assert!(matches!(
            dispatch_request(&mut provider, CalendarOwnerRequest::Read),
            CalendarOwnerReply::Snapshot { snapshot: None }
        ));
        assert!(matches!(
            dispatch_request(
                &mut provider,
                CalendarOwnerRequest::CreateInitial {
                    bytes: b"seed".to_vec()
                }
            ),
            CalendarOwnerReply::WriteOutcome {
                outcome: CalendarOwnerWriteOutcome::Applied { revision: 1 }
            }
        ));
        assert!(matches!(
            dispatch_request(
                &mut provider,
                CalendarOwnerRequest::Replace {
                    expected_revision: 1,
                    bytes: b"next".to_vec()
                }
            ),
            CalendarOwnerReply::WriteOutcome {
                outcome: CalendarOwnerWriteOutcome::Applied { revision: 2 }
            }
        ));
        assert_eq!(claims.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
