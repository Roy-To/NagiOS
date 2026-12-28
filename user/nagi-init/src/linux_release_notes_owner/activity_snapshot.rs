//! Profile-owned persistence of typed Notes edit events.

use nagi_history::activity::{ActivityEvent, EventId};
use nagi_history::activity_notes_snapshot::{
    NotesActivitySnapshot, NotesActivitySnapshotError, NotesEdit,
};
use nagi_model::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, Snapshot, SnapshotStorage};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ActivitySnapshotError {
    Unavailable,
    InvalidSnapshot,
    Full,
    Conflict,
    OutcomeUnknown,
}

fn decode(snapshot: Option<&Snapshot>) -> Result<NotesActivitySnapshot, ActivitySnapshotError> {
    match snapshot {
        None => Ok(NotesActivitySnapshot::default()),
        Some(snapshot) => NotesActivitySnapshot::decode(&snapshot.bytes)
            .map_err(|_| ActivitySnapshotError::InvalidSnapshot),
    }
}

pub(super) fn append(
    key: ObjectId,
    storage: &mut dyn SnapshotStorage<Error = impl Sized>,
    edit: NotesEdit,
) -> Result<EventId, ActivitySnapshotError> {
    let observed = storage
        .read(key)
        .map_err(|_| ActivitySnapshotError::Unavailable)?;
    let mut activity = decode(observed.as_ref())?;
    let event_id = activity.append(edit).map_err(|error| match error {
        NotesActivitySnapshotError::Invalid => ActivitySnapshotError::InvalidSnapshot,
        NotesActivitySnapshotError::Full => ActivitySnapshotError::Full,
    })?;
    let expected = observed.map(|snapshot| snapshot.revision);
    match storage.compare_and_replace(key, expected, &activity.encode()) {
        ConditionalWriteOutcome::Applied { revision } if Some(revision) != expected => Ok(event_id),
        ConditionalWriteOutcome::Applied { .. }
        | ConditionalWriteOutcome::OutcomeUnknown { .. } => {
            Err(ActivitySnapshotError::OutcomeUnknown)
        }
        ConditionalWriteOutcome::Conflict { .. } => Err(ActivitySnapshotError::Conflict),
        ConditionalWriteOutcome::NotApplied { .. } => Err(ActivitySnapshotError::Unavailable),
    }
}

pub(super) fn lookup(
    key: ObjectId,
    storage: &dyn SnapshotStorage<Error = impl Sized>,
    event_id: EventId,
) -> Result<Option<ActivityEvent>, ActivitySnapshotError> {
    let observed = storage
        .read(key)
        .map_err(|_| ActivitySnapshotError::Unavailable)?;
    Ok(decode(observed.as_ref())?.get(event_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_history::activity::{ActorId, Timestamp};
    use nagi_model::{AppSessionId, NodeId};
    use nagi_persistence_contract::Revision;
    use std::cell::Cell;

    struct Store {
        current: Option<Snapshot>,
        writes: usize,
        reads: Cell<usize>,
        sync_unknown: bool,
    }

    const KEY: ObjectId = ObjectId(7);

    impl SnapshotStorage for Store {
        type Error = ();

        fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
            assert_eq!(key, KEY);
            self.reads.set(self.reads.get() + 1);
            Ok(self.current.clone())
        }

        fn compare_and_replace(
            &mut self,
            key: ObjectId,
            expected: Option<Revision>,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<Self::Error> {
            assert_eq!(key, KEY);
            assert_eq!(
                expected,
                self.current.as_ref().map(|snapshot| snapshot.revision)
            );
            self.writes += 1;
            let revision = Revision::new(expected.map_or(1, |value| value.get() + 1)).unwrap();
            self.current = Some(Snapshot::new(revision, bytes.to_vec()));
            if self.sync_unknown {
                ConditionalWriteOutcome::OutcomeUnknown { error: () }
            } else {
                ConditionalWriteOutcome::Applied { revision }
            }
        }
    }

    #[test]
    fn append_preserves_unknown_even_when_the_candidate_is_visible() {
        let mut store = Store {
            current: None,
            writes: 0,
            reads: Cell::new(0),
            sync_unknown: false,
        };
        let edit = NotesEdit {
            actor: ActorId(1),
            app_session: AppSessionId(2),
            node: NodeId(3),
            note: ObjectId(4),
            time: Timestamp::new(5, 0).unwrap(),
        };
        let first = append(KEY, &mut store, edit).unwrap();
        assert_eq!(
            lookup(KEY, &store, first)
                .unwrap()
                .unwrap()
                .targets()
                .next(),
            Some(edit.note)
        );
        store.sync_unknown = true;
        assert_eq!(
            append(KEY, &mut store, edit),
            Err(ActivitySnapshotError::OutcomeUnknown)
        );
        assert_eq!((store.reads.get(), store.writes), (3, 2));
        let bytes = &mut store.current.as_mut().unwrap().bytes;
        bytes[0] = 0;
        assert_eq!(
            append(KEY, &mut store, edit),
            Err(ActivitySnapshotError::InvalidSnapshot)
        );
        assert_eq!(store.writes, 2);
    }
}
