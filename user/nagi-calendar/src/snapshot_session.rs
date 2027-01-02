//! Calendar snapshot transactions for one owner-issued object.
//!
//! The caller supplies an already-scoped [`SnapshotStorage`] and its assigned
//! [`ObjectId`] through [`CalendarSnapshotScope`]. This module does not select
//! a root, allocate an object ID, or authorize the caller. It retains the
//! supplied key and rejects a later scope that returns a different key.

use nagi_calendar_core::adapter::LocalAdapter;
use nagi_calendar_core::model::{CalendarId, Event, EventDraft, EventId, EventRevision};
use nagi_calendar_core::snapshot::StoreSnapshot;
use nagi_calendar_core::store::{InMemoryStore, SequentialIds};
use nagi_calendar_core::time::RealtimeSource;
use nagi_calendar_core::{Error, ObjectId};
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};

const CAPACITY: usize = 1_000;

/// An upper-layer caller supplies its already-selected Calendar scope.
///
/// `with_storage` must return the same owner-assigned object key for the
/// lifetime of a session. The scope owner remains responsible for authorization
/// and for binding the storage view to the live session.
pub trait CalendarSnapshotScope {
    type ScopeError;
    type StorageError;

    fn claim_initialization(&mut self) -> Result<bool, Self::ScopeError>;

    fn with_storage<R>(
        &mut self,
        operation: impl FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = Self::StorageError>) -> R,
    ) -> Result<R, Self::ScopeError>;
}

/// Child-safe snapshot provider contract. It deliberately has no object ID,
/// path, profile, or authorization selector; the owner fixes those values
/// behind the connected provider.
pub trait CalendarSnapshotProvider {
    fn read_snapshot(&mut self) -> Result<Option<Snapshot>, SnapshotProviderError>;

    fn create_initial(&mut self, bytes: &[u8]) -> ConditionalWriteOutcome<SnapshotProviderError>;

    fn replace(
        &mut self,
        expected_revision: Revision,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<SnapshotProviderError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotProviderError {
    Unavailable,
    InitializationAlreadyClaimed,
}

/// Adapter for the existing PID 1 scope API. The object key stays inside the
/// owner-side implementation and is checked for stability across operations.
pub struct LegacySnapshotProvider<I> {
    scope: I,
    object: Option<ObjectId>,
}

impl<I> LegacySnapshotProvider<I> {
    pub(crate) fn new(scope: I) -> Self {
        Self {
            scope,
            object: None,
        }
    }

    fn with_storage<R>(
        &mut self,
        operation: impl FnOnce(
            ObjectId,
            &mut dyn SnapshotStorage<Error = I::StorageError>,
        ) -> Result<R, SnapshotProviderError>,
    ) -> Result<R, SnapshotProviderError>
    where
        I: CalendarSnapshotScope,
    {
        let expected = self.object;
        let mut observed = None;
        let result = self
            .scope
            .with_storage(|object, storage| {
                observed = Some(object);
                if expected.is_some_and(|expected| expected != object) {
                    return Err(SnapshotProviderError::Unavailable);
                }
                operation(object, storage)
            })
            .map_err(|_| SnapshotProviderError::Unavailable)?;
        let object = observed.ok_or(SnapshotProviderError::Unavailable)?;
        if expected.is_none() {
            self.object = Some(object);
        }
        result
    }
}

impl<I: CalendarSnapshotScope> CalendarSnapshotProvider for LegacySnapshotProvider<I> {
    fn read_snapshot(&mut self) -> Result<Option<Snapshot>, SnapshotProviderError> {
        self.with_storage(|object, storage| {
            storage
                .read(object)
                .map_err(|_| SnapshotProviderError::Unavailable)
        })
    }

    fn create_initial(&mut self, bytes: &[u8]) -> ConditionalWriteOutcome<SnapshotProviderError> {
        match self.scope.claim_initialization() {
            Ok(true) => match self.with_storage(|object, storage| {
                Ok(storage.compare_and_replace(object, None, bytes).map_error())
            }) {
                Ok(outcome) => outcome,
                // The initialization marker is durable independently of the
                // subsequent storage operation. Once claimed, a failed scope
                // lookup cannot prove that the first write did not apply.
                Err(error) => ConditionalWriteOutcome::OutcomeUnknown { error },
            },
            Ok(false) => ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::InitializationAlreadyClaimed,
            },
            // A failed claim may have persisted its marker before returning.
            Err(_) => ConditionalWriteOutcome::OutcomeUnknown {
                error: SnapshotProviderError::Unavailable,
            },
        }
    }

    fn replace(
        &mut self,
        expected_revision: Revision,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<SnapshotProviderError> {
        self.with_storage(|object, storage| {
            Ok(storage
                .compare_and_replace(object, Some(expected_revision), bytes)
                .map_error())
        })
        .unwrap_or(ConditionalWriteOutcome::OutcomeUnknown {
            error: SnapshotProviderError::Unavailable,
        })
    }
}

trait MapWriteError {
    fn map_error(self) -> ConditionalWriteOutcome<SnapshotProviderError>;
}

impl<E> MapWriteError for ConditionalWriteOutcome<E> {
    fn map_error(self) -> ConditionalWriteOutcome<SnapshotProviderError> {
        match self {
            ConditionalWriteOutcome::Applied { revision } => {
                ConditionalWriteOutcome::Applied { revision }
            }
            ConditionalWriteOutcome::Conflict { current_revision } => {
                ConditionalWriteOutcome::Conflict { current_revision }
            }
            ConditionalWriteOutcome::NotApplied { .. } => ConditionalWriteOutcome::NotApplied {
                error: SnapshotProviderError::Unavailable,
            },
            ConditionalWriteOutcome::OutcomeUnknown { .. } => {
                ConditionalWriteOutcome::OutcomeUnknown {
                    error: SnapshotProviderError::Unavailable,
                }
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum LoadRejected {
    Io,
    Missing,
    Invalid(Error),
    UnverifiedInitialization,
}

#[derive(Debug, Eq, PartialEq)]
pub enum SaveRejected {
    Invalid(Error),
    NotApplied,
    InitializationAlreadyClaimed,
    Conflict,
    StateUnknown,
}

pub enum CalendarEdit {
    Create(EventDraft),
    Update(EventId, EventRevision, EventDraft),
    Delete(EventId, EventRevision),
}

pub struct CalendarSession<I: CalendarSnapshotProvider, C: RealtimeSource> {
    io: I,
    adapter: LocalAdapter<InMemoryStore<C, SequentialIds>>,
    calendar: CalendarId,
    revision: Revision,
    write_blocked: bool,
}

impl<I: CalendarSnapshotProvider, C: RealtimeSource> CalendarSession<I, C> {
    /// Open over a fixed provider. An absent object is created only through
    /// the provider's single initial-create operation.
    pub fn open_with_provider(mut io: I, clock: C) -> Result<Self, LoadRejected> {
        let saved = io
            .read_snapshot()
            .or_else(|_| io.read_snapshot())
            .map_err(|_| LoadRejected::Io)?;
        let (store, revision) = match saved {
            Some(saved) => {
                let snapshot =
                    StoreSnapshot::from_bytes(&saved.bytes).map_err(LoadRejected::Invalid)?;
                let ids = SequentialIds::after_snapshot(&snapshot);
                let mut store =
                    InMemoryStore::new(clock, ids, CAPACITY).map_err(LoadRejected::Invalid)?;
                store
                    .restore_snapshot(snapshot)
                    .map_err(LoadRejected::Invalid)?;
                (store, saved.revision)
            }
            None => {
                let mut store = InMemoryStore::new(clock, SequentialIds::new(), CAPACITY)
                    .map_err(LoadRejected::Invalid)?;
                store
                    .create_calendar("Calendar", None)
                    .map_err(LoadRejected::Invalid)?;
                let bytes = store.snapshot().to_bytes().map_err(LoadRejected::Invalid)?;
                let revision = match write_verified(&mut io, None, &bytes) {
                    Ok(revision) => revision,
                    Err(SaveRejected::InitializationAlreadyClaimed) => {
                        return Err(LoadRejected::Missing)
                    }
                    Err(_) => return Err(LoadRejected::UnverifiedInitialization),
                };
                (store, revision)
            }
        };
        let calendar = store
            .list_calendars(CAPACITY)
            .map_err(LoadRejected::Invalid)?
            .into_iter()
            .next()
            .ok_or(LoadRejected::Invalid(Error::InvalidSnapshot))?
            .id;
        Ok(Self {
            io,
            adapter: LocalAdapter { store },
            calendar,
            revision,
            write_blocked: false,
        })
    }

    pub fn calendar_id(&self) -> &CalendarId {
        &self.calendar
    }

    /// Whether writes wait for a reload: the last one met another revision, or
    /// it is unknown whether it was applied.
    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn needs_reload(&self) -> bool {
        self.write_blocked
    }

    pub fn events(&self) -> nagi_calendar_core::Result<Vec<Event>> {
        self.adapter.list(&self.calendar, CAPACITY)
    }

    pub fn snapshot_bytes(&self) -> nagi_calendar_core::Result<Vec<u8>> {
        self.adapter.store.snapshot().to_bytes()
    }

    pub fn commit(&mut self, edit: CalendarEdit) -> Result<Event, SaveRejected> {
        if self.write_blocked {
            return Err(SaveRejected::StateUnknown);
        }
        let before = self.adapter.store.snapshot();
        let event = match edit {
            CalendarEdit::Create(draft) if draft.calendar_id == self.calendar => {
                let created = self
                    .forget_deleted_ids_if_full(&before)
                    .and_then(|()| self.adapter.create_event(draft));
                if created.is_err() && self.adapter.store.restore_snapshot(before.clone()).is_err()
                {
                    self.write_blocked = true;
                    return Err(SaveRejected::StateUnknown);
                }
                created
            }
            CalendarEdit::Update(id, revision, draft) if draft.calendar_id == self.calendar => self
                .require_visible(&id)
                .and_then(|()| self.adapter.update_event(&id, revision, draft)),
            CalendarEdit::Delete(id, revision) => self
                .require_visible(&id)
                .and_then(|()| self.adapter.delete_event(&id, revision)),
            _ => Err(Error::NotFound),
        }
        .map_err(SaveRejected::Invalid)?;

        let result = self.persist();
        if let Err(error) = result {
            if self.adapter.store.restore_snapshot(before).is_err() {
                self.write_blocked = true;
                return Err(SaveRejected::StateUnknown);
            }
            return Err(error);
        }
        Ok(event)
    }

    /// Makes room for a new event when deleted IDs fill the history.
    ///
    /// The new event's ID is higher than every earlier one, and a reopened
    /// session continues after the highest ID in the saved history. The IDs
    /// dropped here are therefore never given to another event.
    fn forget_deleted_ids_if_full(
        &mut self,
        current: &StoreSnapshot,
    ) -> nagi_calendar_core::Result<()> {
        if current.used_event_ids.len() < CAPACITY || current.events.len() >= CAPACITY {
            return Ok(());
        }
        let mut live = current.clone();
        live.used_event_ids = live.events.iter().map(|event| event.id.clone()).collect();
        self.adapter.store.restore_snapshot(live)
    }

    fn require_visible(&self, id: &EventId) -> nagi_calendar_core::Result<()> {
        if self.adapter.get_event(id)?.draft.calendar_id == self.calendar {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    fn persist(&mut self) -> Result<(), SaveRejected> {
        let next = self
            .adapter
            .store
            .snapshot()
            .to_bytes()
            .map_err(SaveRejected::Invalid)?;
        match write_verified(&mut self.io, Some(self.revision), &next) {
            Ok(revision) => {
                self.revision = revision;
                Ok(())
            }
            Err(error) => {
                self.write_blocked =
                    matches!(error, SaveRejected::Conflict | SaveRejected::StateUnknown);
                Err(error)
            }
        }
    }

    /// Explicitly reread after an uncertain write or revision conflict. This
    /// never retries a mutation or reclaims initialization.
    pub fn reload(&mut self) -> Result<(), LoadRejected> {
        self.write_blocked = true;
        let saved = self
            .io
            .read_snapshot()
            .map_err(|_| LoadRejected::Io)?
            .ok_or(LoadRejected::Missing)?;
        let snapshot = StoreSnapshot::from_bytes(&saved.bytes).map_err(LoadRejected::Invalid)?;
        let calendar = snapshot
            .calendars
            .first()
            .map(|calendar| calendar.id.clone())
            .ok_or(LoadRejected::Invalid(Error::InvalidSnapshot))?;
        if calendar != self.calendar {
            self.write_blocked = true;
            return Err(LoadRejected::Invalid(Error::InvalidSnapshot));
        }
        let ids = SequentialIds::after_snapshot(&snapshot);
        self.adapter
            .store
            .restore_snapshot_with_ids(snapshot, ids)
            .map_err(LoadRejected::Invalid)?;
        self.revision = saved.revision;
        self.write_blocked = false;
        Ok(())
    }
}

impl<I: CalendarSnapshotScope, C: RealtimeSource> CalendarSession<LegacySnapshotProvider<I>, C> {
    /// Compatibility entry for the existing owner-side C1 scope.
    pub fn open(io: I, clock: C) -> Result<Self, LoadRejected> {
        Self::open_with_provider(LegacySnapshotProvider::new(io), clock)
    }
}

fn write_verified(
    io: &mut impl CalendarSnapshotProvider,
    expected: Option<Revision>,
    bytes: &[u8],
) -> Result<Revision, SaveRejected> {
    let outcome = match expected {
        Some(expected) => io.replace(expected, bytes),
        None => io.create_initial(bytes),
    };
    match outcome {
        ConditionalWriteOutcome::Applied { revision } => match io.read_snapshot() {
            Ok(Some(Snapshot {
                revision: observed,
                bytes: readback,
            })) if Some(revision) != expected && observed == revision && readback == bytes => {
                Ok(revision)
            }
            _ => Err(SaveRejected::StateUnknown),
        },
        ConditionalWriteOutcome::Conflict { .. } => Err(SaveRejected::Conflict),
        ConditionalWriteOutcome::NotApplied { error }
            if expected.is_none()
                && error == SnapshotProviderError::InitializationAlreadyClaimed =>
        {
            Err(SaveRejected::InitializationAlreadyClaimed)
        }
        ConditionalWriteOutcome::NotApplied { .. } => Err(SaveRejected::NotApplied),
        ConditionalWriteOutcome::OutcomeUnknown { .. } => {
            // Reconcile only by reading; a read cannot establish that an
            // uncertain publication has durable backing.
            let _ = io.read_snapshot();
            Err(SaveRejected::StateUnknown)
        }
    }
}

impl<I: CalendarSnapshotProvider, C: RealtimeSource> nagi_calendar_core::store::EventStore
    for CalendarSession<I, C>
{
    fn create(&mut self, draft: EventDraft) -> nagi_calendar_core::Result<Event> {
        self.commit(CalendarEdit::Create(draft))
            .map_err(save_rejected_to_calendar_error)
    }

    fn get(&self, id: &EventId) -> nagi_calendar_core::Result<Event> {
        self.adapter.get_event(id)
    }

    fn list(&self, calendar: &CalendarId, limit: usize) -> nagi_calendar_core::Result<Vec<Event>> {
        self.adapter.list(calendar, limit)
    }

    fn search(
        &self,
        calendar: &CalendarId,
        text: &str,
        limit: usize,
    ) -> nagi_calendar_core::Result<Vec<Event>> {
        self.adapter.search(calendar, text, limit)
    }

    fn update(
        &mut self,
        id: &EventId,
        expected: EventRevision,
        draft: EventDraft,
    ) -> nagi_calendar_core::Result<Event> {
        self.commit(CalendarEdit::Update(id.clone(), expected, draft))
            .map_err(save_rejected_to_calendar_error)
    }

    fn delete(
        &mut self,
        id: &EventId,
        expected: EventRevision,
    ) -> nagi_calendar_core::Result<Event> {
        self.commit(CalendarEdit::Delete(id.clone(), expected))
            .map_err(save_rejected_to_calendar_error)
    }
}

fn save_rejected_to_calendar_error(error: SaveRejected) -> Error {
    match error {
        SaveRejected::Invalid(error) => error,
        SaveRejected::Conflict => Error::RevisionConflict,
        SaveRejected::NotApplied
        | SaveRejected::InitializationAlreadyClaimed
        | SaveRejected::StateUnknown => Error::ProductStoreUnavailable,
    }
}

#[cfg(test)]
mod tests;
