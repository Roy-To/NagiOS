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
    append_action(key, storage, |activity| activity.append(edit))
}

pub(super) fn append_restore(
    key: ObjectId,
    storage: &mut dyn SnapshotStorage<Error = impl Sized>,
    restored: NotesEdit,
) -> Result<EventId, ActivitySnapshotError> {
    append_action(key, storage, |activity| activity.append_restore(restored))
}

fn append_action(
    key: ObjectId,
    storage: &mut dyn SnapshotStorage<Error = impl Sized>,
    append: impl FnOnce(&mut NotesActivitySnapshot) -> Result<EventId, NotesActivitySnapshotError>,
) -> Result<EventId, ActivitySnapshotError> {
    let observed = storage
        .read(key)
        .map_err(|_| ActivitySnapshotError::Unavailable)?;
    let mut activity = decode(observed.as_ref())?;
    let event_id = append(&mut activity).map_err(|error| match error {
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

pub(super) fn latest(
    key: ObjectId,
    storage: &dyn SnapshotStorage<Error = impl Sized>,
) -> Result<Option<ActivityEvent>, ActivitySnapshotError> {
    let observed = storage
        .read(key)
        .map_err(|_| ActivitySnapshotError::Unavailable)?;
    Ok(decode(observed.as_ref())?.latest_edit())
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

/// A selection retained by the owner for one Home launch. Construct it only
/// from an event that passed that launch's visibility filter.
pub(super) struct DisplayedNotesEdit {
    event: ActivityEvent,
    target: ObjectId,
}

impl DisplayedNotesEdit {
    pub(super) fn from_visible(event: ActivityEvent) -> Option<Self> {
        let target = notes_target(&event)?;
        Some(Self { event, target })
    }

    pub(super) fn id(&self) -> EventId {
        self.event.id()
    }

    pub(super) fn target(&self) -> ObjectId {
        self.target
    }

    pub(super) fn resolve(&self, requested: EventId, current: &ActivityEvent) -> Option<ObjectId> {
        if self.event.id() != requested || self.event != *current {
            return None;
        }
        Some(self.target)
    }
}

fn notes_target(event: &ActivityEvent) -> Option<ObjectId> {
    use nagi_history::activity::{ActionKind, EventResult};
    use nagi_model::AppId;

    if event.context().app_id != AppId::from_identifier(b"org.nagi.notes")
        || event.action() != ActionKind::ObjectChanged
        || event.result() != EventResult::Succeeded
    {
        return None;
    }
    let mut targets = event.targets();
    let target = targets.next()?;
    targets.next().is_none().then_some(target)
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
    fn a_home_selection_requires_the_same_displayed_event_and_current_record() {
        let edit = NotesEdit {
            actor: ActorId(1),
            app_session: AppSessionId(2),
            node: NodeId(3),
            note: ObjectId(4),
            time: Timestamp::new(5, 0).unwrap(),
        };
        let mut snapshot = NotesActivitySnapshot::default();
        let selected = snapshot.append(edit).unwrap();
        let other = snapshot.append(edit).unwrap();
        let current = snapshot.get(selected).unwrap();
        let displayed = DisplayedNotesEdit::from_visible(current).unwrap();
        assert_eq!(displayed.id(), selected);
        assert_eq!(displayed.target(), edit.note);
        assert_eq!(displayed.resolve(selected, &current), Some(edit.note));
        assert_eq!(displayed.resolve(other, &current), None);
        assert_eq!(
            displayed.resolve(selected, &snapshot.get(other).unwrap()),
            None
        );

        let mut replaced = NotesActivitySnapshot::default();
        replaced
            .append(NotesEdit {
                note: ObjectId(9),
                ..edit
            })
            .unwrap();
        assert_eq!(
            displayed.resolve(selected, &replaced.get(selected).unwrap()),
            None
        );
    }

    #[test]
    fn confirmed_restore_keeps_the_existing_home_edit_selection() {
        use nagi_history::activity::ActionKind;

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
        let edited = append(KEY, &mut store, edit).unwrap();
        let restored = append_restore(KEY, &mut store, edit).unwrap();
        assert_eq!(latest(KEY, &store).unwrap().unwrap().id(), edited);
        let event = lookup(KEY, &store, restored).unwrap().unwrap();
        assert_eq!(event.action(), ActionKind::ObjectRestored);
        assert!(DisplayedNotesEdit::from_visible(event).is_none());
        assert_eq!(store.writes, 2);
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
        assert!(latest(KEY, &store).unwrap().is_none());
        let first = append(KEY, &mut store, edit).unwrap();
        assert_eq!(latest(KEY, &store).unwrap().unwrap().id(), first);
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
        assert_eq!((store.reads.get(), store.writes), (5, 2));
        let bytes = &mut store.current.as_mut().unwrap().bytes;
        bytes[0] = 0;
        assert_eq!(
            append(KEY, &mut store, edit),
            Err(ActivitySnapshotError::InvalidSnapshot)
        );
        assert_eq!(store.writes, 2);
    }
}
