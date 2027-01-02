use super::*;
use nagi_calendar_core::model::{EventDraft, Interval, Schedule};
use nagi_calendar_core::store::EventStore;
use nagi_calendar_core::time::{FixedClock, Instant};
use nagi_calendar_core::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};

struct MemoryObject {
    object: ObjectId,
    saved: Option<Snapshot>,
    writes: usize,
    claimed: bool,
    ended: bool,
    fail_claim_after_mark: bool,
    fail_storage: bool,
    fail_after_storage: bool,
    mode: WriteMode,
}

impl Default for MemoryObject {
    fn default() -> Self {
        Self {
            // Existing Calendar fixture key; it is supplied by this test scope.
            object: ObjectId(17),
            saved: None,
            writes: 0,
            claimed: false,
            ended: false,
            fail_claim_after_mark: false,
            fail_storage: false,
            fail_after_storage: false,
            mode: WriteMode::Apply,
        }
    }
}

enum WriteMode {
    Apply,
    KeepOld,
    Unverified,
    UnverifiedOnce,
    Conflict,
}

impl SnapshotStorage for MemoryObject {
    type Error = ();

    fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, ()> {
        assert_eq!(key, self.object);
        Ok(self.saved.clone())
    }

    fn compare_and_replace(
        &mut self,
        key: ObjectId,
        expected: Option<Revision>,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<()> {
        assert_eq!(key, self.object);
        self.writes += 1;
        let current_revision = self.saved.as_ref().map(|s| s.revision);
        if current_revision != expected || matches!(self.mode, WriteMode::Conflict) {
            return ConditionalWriteOutcome::Conflict { current_revision };
        }
        match self.mode {
            WriteMode::KeepOld => ConditionalWriteOutcome::NotApplied { error: () },
            WriteMode::Unverified | WriteMode::UnverifiedOnce | WriteMode::Apply => {
                let revision = Revision::new(current_revision.map_or(1, |r| r.get() + 1)).unwrap();
                self.saved = Some(Snapshot::new(revision, bytes.to_vec()));
                if matches!(self.mode, WriteMode::Unverified | WriteMode::UnverifiedOnce) {
                    if matches!(self.mode, WriteMode::UnverifiedOnce) {
                        self.mode = WriteMode::Apply;
                    }
                    ConditionalWriteOutcome::OutcomeUnknown { error: () }
                } else {
                    ConditionalWriteOutcome::Applied { revision }
                }
            }
            WriteMode::Conflict => unreachable!(),
        }
    }
}

impl CalendarSnapshotScope for &mut MemoryObject {
    type ScopeError = ();
    type StorageError = ();

    fn claim_initialization(&mut self) -> Result<bool, ()> {
        if self.ended {
            return Err(());
        }
        if self.fail_claim_after_mark {
            self.claimed = true;
            return Err(());
        }
        Ok(!std::mem::replace(&mut self.claimed, true))
    }

    fn with_storage<R>(
        &mut self,
        operation: impl FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = ()>) -> R,
    ) -> Result<R, ()> {
        if self.ended {
            return Err(());
        }
        if self.fail_storage {
            return Err(());
        }
        let result = operation(self.object, *self);
        if self.fail_after_storage {
            Err(())
        } else {
            Ok(result)
        }
    }
}

fn draft(calendar: &nagi_calendar_core::model::CalendarId) -> EventDraft {
    EventDraft::new(
        calendar.clone(),
        "Planning",
        Schedule::Instant(Interval::new(Instant(1), Instant(2)).unwrap()),
    )
}

#[test]
fn writes_once_per_commit_and_reopen_retains_the_deleted_id_history() {
    let mut io = MemoryObject::default();
    let deleted_id = {
        let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
        assert_eq!(session.calendar_id().as_str(), "cal_1");
        assert!(session.snapshot_bytes().unwrap().starts_with(b"NCS1"));
        let first = session
            .commit(CalendarEdit::Create(draft(session.calendar_id())))
            .unwrap();
        let mut edit = first.draft.clone();
        edit.title = "Updated".into();
        let updated = session
            .commit(CalendarEdit::Update(first.id.clone(), first.revision, edit))
            .unwrap();
        assert_eq!(session.events().unwrap(), std::slice::from_ref(&updated));
        assert_eq!(
            session
                .commit(CalendarEdit::Delete(updated.id.clone(), updated.revision))
                .unwrap(),
            updated
        );
        updated.id
    };
    assert_eq!(io.writes, 4);
    let mut reopened = CalendarSession::open(&mut io, FixedClock(2000)).unwrap();
    assert!(reopened.events().unwrap().is_empty());
    let later = reopened
        .commit(CalendarEdit::Create(draft(reopened.calendar_id())))
        .unwrap();
    assert_ne!(deleted_id, later.id);
    assert_eq!(later.id.as_str(), "event_2");
}

#[test]
fn reopened_session_reads_the_saved_event_without_writing_again() {
    let mut io = MemoryObject::default();
    let saved_event = {
        let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
        session
            .commit(CalendarEdit::Create(draft(session.calendar_id())))
            .unwrap()
    };
    let writes_before_reopen = io.writes;
    let persisted = io.saved.clone().unwrap();

    let reopened = CalendarSession::open(&mut io, FixedClock(2000)).unwrap();

    assert_eq!(reopened.events().unwrap(), [saved_event]);
    assert_eq!(reopened.snapshot_bytes().unwrap(), persisted.bytes);
    assert_eq!(io.writes, writes_before_reopen);
}

#[test]
fn updated_event_reopens_from_the_owner_supplied_object_without_another_write() {
    let mut io = MemoryObject::default();
    let updated = {
        let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
        let created = session
            .commit(CalendarEdit::Create(draft(session.calendar_id())))
            .unwrap();
        let mut edit = created.draft.clone();
        edit.title = "Reopened update".into();
        session
            .commit(CalendarEdit::Update(created.id, created.revision, edit))
            .unwrap()
    };
    let saved = io.saved.clone().unwrap();
    let writes_before_reopen = io.writes;
    assert_eq!(io.object, ObjectId(17));
    assert_eq!(updated.id.as_str(), "event_1");
    assert_eq!(updated.revision.get(), 2);

    let reopened = CalendarSession::open(&mut io, FixedClock(2000)).unwrap();

    assert_eq!(reopened.events().unwrap(), [updated]);
    assert_eq!(reopened.snapshot_bytes().unwrap(), saved.bytes);
    assert_eq!(io.saved.as_ref().unwrap().revision, saved.revision);
    assert_eq!(io.writes, writes_before_reopen);
}

#[test]
fn known_failure_rolls_back_and_unverified_readback_fences_further_writes() {
    let mut io = MemoryObject::default();
    CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    io.mode = WriteMode::KeepOld;
    {
        let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
        assert_eq!(
            session.commit(CalendarEdit::Create(draft(session.calendar_id()))),
            Err(SaveRejected::NotApplied)
        );
        assert!(session.events().unwrap().is_empty());
    }
    io.mode = WriteMode::Unverified;
    {
        let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
        let edit = || {
            CalendarEdit::Create(draft(
                &nagi_calendar_core::model::CalendarId::new("cal_1").unwrap(),
            ))
        };
        assert_eq!(session.commit(edit()), Err(SaveRejected::StateUnknown));
        assert!(session.events().unwrap().is_empty());
        assert_eq!(session.commit(edit()), Err(SaveRejected::StateUnknown));
    }
    assert_eq!(io.writes, 3);
}

/// An object whose Calendar has used every event ID that its history can hold.
/// `live` of them are still there; the rest were deleted.
fn full_history(live: usize) -> MemoryObject {
    let mut io = MemoryObject::default();
    CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    let saved = io.saved.take().unwrap();
    let mut store = InMemoryStore::new(FixedClock(1000), SequentialIds::new(), CAPACITY).unwrap();
    store
        .restore_snapshot(StoreSnapshot::from_bytes(&saved.bytes).unwrap())
        .unwrap();
    let calendar = store.list_calendars(1).unwrap().remove(0).id;
    for index in 0..CAPACITY {
        let event = store.create(draft(&calendar)).unwrap();
        if index >= live {
            store.delete(&event.id, event.revision).unwrap();
        }
    }
    let bytes = store.snapshot().to_bytes().unwrap();
    io.saved = Some(Snapshot::new(saved.revision, bytes));
    io
}

fn used_event_ids(io: &MemoryObject) -> Vec<String> {
    StoreSnapshot::from_bytes(&io.saved.as_ref().unwrap().bytes)
        .unwrap()
        .used_event_ids
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect()
}

#[test]
fn deleted_events_do_not_use_up_the_calendar() {
    let mut io = full_history(0);
    let newest = {
        let mut session = CalendarSession::open(&mut io, FixedClock(2000)).unwrap();
        let created = session
            .commit(CalendarEdit::Create(draft(session.calendar_id())))
            .unwrap();
        assert_eq!(created.id.as_str(), "event_1001");
        session
            .commit(CalendarEdit::Delete(created.id.clone(), created.revision))
            .unwrap();
        created.id
    };
    // The newest ID stays in the saved history, so a later start cannot give
    // it to another event.
    assert_eq!(used_event_ids(&io), [newest.as_str()]);
    let mut reopened = CalendarSession::open(&mut io, FixedClock(3000)).unwrap();
    let next = reopened
        .commit(CalendarEdit::Create(draft(reopened.calendar_id())))
        .unwrap();
    assert_eq!(next.id.as_str(), "event_1002");
}

#[test]
fn a_full_calendar_takes_a_new_event_after_its_newest_one_is_deleted() {
    let mut io = full_history(CAPACITY);
    let mut session = CalendarSession::open(&mut io, FixedClock(2000)).unwrap();
    let create = CalendarEdit::Create(draft(session.calendar_id()));
    assert_eq!(
        session.commit(create),
        Err(SaveRejected::Invalid(Error::Capacity))
    );
    let newest = EventId::new("event_1000").unwrap();
    let revision = EventRevision::new(1).unwrap();
    session
        .commit(CalendarEdit::Delete(newest, revision))
        .unwrap();
    let created = session
        .commit(CalendarEdit::Create(draft(session.calendar_id())))
        .unwrap();
    assert_eq!(created.id.as_str(), "event_1001");
    assert_eq!(session.events().unwrap().len(), CAPACITY);
}

#[test]
fn a_refused_create_keeps_the_deleted_id_history() {
    let mut io = full_history(1);
    let history = used_event_ids(&io);
    {
        let mut session = CalendarSession::open(&mut io, FixedClock(2000)).unwrap();
        let mut invalid = draft(session.calendar_id());
        invalid.title = "x".repeat(8192);
        assert!(matches!(
            session.commit(CalendarEdit::Create(invalid)),
            Err(SaveRejected::Invalid(_))
        ));
        session.io.scope.mode = WriteMode::KeepOld;
        let create = CalendarEdit::Create(draft(session.calendar_id()));
        assert_eq!(session.commit(create), Err(SaveRejected::NotApplied));
        session.io.scope.mode = WriteMode::Apply;
        // The next save of another kind must still carry the whole history.
        let kept = session.events().unwrap().remove(0);
        session
            .commit(CalendarEdit::Delete(kept.id, kept.revision))
            .unwrap();
    }
    assert_eq!(used_event_ids(&io), history);
}

#[test]
fn explicit_reload_reconciles_unknown_write_without_replaying_it() {
    let mut io = MemoryObject::default();
    CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    io.mode = WriteMode::UnverifiedOnce;
    let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    let edit = CalendarEdit::Create(draft(session.calendar_id()));

    assert_eq!(session.commit(edit), Err(SaveRejected::StateUnknown));
    assert!(session.events().unwrap().is_empty());

    session.reload().unwrap();

    let events = session.events().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].id.as_str(), "event_1");
    let next = session
        .commit(CalendarEdit::Create(draft(session.calendar_id())))
        .unwrap();
    assert_eq!(next.id.as_str(), "event_2");
    drop(session);
    assert_eq!(io.writes, 3);
}

#[test]
fn failed_reload_blocks_writes_until_a_full_snapshot_restore_succeeds() {
    let mut io = MemoryObject::default();
    CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    let writes_before_reload = session.io.scope.writes;
    let calendar = session.calendar_id().clone();

    session.io.scope.fail_storage = true;
    assert_eq!(session.reload(), Err(LoadRejected::Io));
    session.io.scope.fail_storage = false;

    assert_eq!(
        session.commit(CalendarEdit::Create(draft(&calendar))),
        Err(SaveRejected::StateUnknown)
    );
    assert_eq!(session.io.scope.writes, writes_before_reload);

    session.reload().unwrap();
    let created = session
        .commit(CalendarEdit::Create(draft(&calendar)))
        .unwrap();

    assert_eq!(created.id.as_str(), "event_1");
    assert_eq!(session.io.scope.writes, writes_before_reload + 1);
}

#[test]
fn storage_conflict_rolls_back_and_fences_the_open_session() {
    let mut io = MemoryObject::default();
    CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
    io.mode = WriteMode::Conflict;
    {
        let mut session = CalendarSession::open(&mut io, FixedClock(1000)).unwrap();
        let calendar = session.calendar_id().clone();

        assert_eq!(
            session.commit(CalendarEdit::Create(draft(&calendar))),
            Err(SaveRejected::Conflict)
        );
        assert!(session.events().unwrap().is_empty());

        assert_eq!(
            session.commit(CalendarEdit::Create(draft(&calendar))),
            Err(SaveRejected::StateUnknown)
        );
    }
    assert_eq!(io.writes, 2);
}

#[test]
fn an_uncertain_initial_write_fences_later_missing_data() {
    let mut io = MemoryObject {
        mode: WriteMode::KeepOld,
        ..MemoryObject::default()
    };
    assert!(matches!(
        CalendarSession::open(&mut io, FixedClock(1000)),
        Err(LoadRejected::UnverifiedInitialization)
    ));
    io.mode = WriteMode::Apply;
    assert!(matches!(
        CalendarSession::open(&mut io, FixedClock(1000)),
        Err(LoadRejected::Missing)
    ));
    assert_eq!(io.writes, 1);
    assert!(io.saved.is_none());
}

#[test]
fn revoked_scope_denies_open_without_claiming_or_writing() {
    let mut io = MemoryObject {
        ended: true,
        ..MemoryObject::default()
    };
    assert!(matches!(
        CalendarSession::open(&mut io, FixedClock(1000)),
        Err(LoadRejected::Io)
    ));
    assert!(!io.claimed);
    assert_eq!(io.writes, 0);
}

#[test]
fn uncertain_initialization_claim_or_post_claim_scope_failure_is_outcome_unknown() {
    let mut claim_failure = MemoryObject {
        fail_claim_after_mark: true,
        ..MemoryObject::default()
    };
    let result = LegacySnapshotProvider::new(&mut claim_failure).create_initial(b"initial");
    assert!(matches!(
        result,
        ConditionalWriteOutcome::OutcomeUnknown { .. }
    ));
    assert!(claim_failure.claimed);
    assert_eq!(claim_failure.writes, 0);

    let mut scope_failure = MemoryObject {
        fail_storage: true,
        ..MemoryObject::default()
    };
    let result = LegacySnapshotProvider::new(&mut scope_failure).create_initial(b"initial");
    assert!(matches!(
        result,
        ConditionalWriteOutcome::OutcomeUnknown { .. }
    ));
    assert!(scope_failure.claimed);
    assert_eq!(scope_failure.writes, 0);
}

#[test]
fn replace_reports_unknown_when_scope_fails_after_storage_applied() {
    let mut io = MemoryObject::default();
    let mut provider = LegacySnapshotProvider::new(&mut io);
    assert!(matches!(
        provider.create_initial(b"initial"),
        ConditionalWriteOutcome::Applied { revision } if revision.get() == 1
    ));

    provider.scope.fail_after_storage = true;
    let outcome = provider.replace(Revision::new(1).unwrap(), b"updated");

    assert!(matches!(
        outcome,
        ConditionalWriteOutcome::OutcomeUnknown { .. }
    ));
    assert_eq!(provider.scope.saved.as_ref().unwrap().bytes, b"updated");
    assert_eq!(provider.scope.writes, 2);
}

#[test]
fn corrupt_snapshot_never_claims_or_writes() {
    let bytes = b"corrupt snapshot";
    let mut io = MemoryObject {
        saved: Some(Snapshot::new(Revision::new(1).unwrap(), bytes.to_vec())),
        ..MemoryObject::default()
    };
    assert!(matches!(
        CalendarSession::open(&mut io, FixedClock(1000)),
        Err(LoadRejected::Invalid(_))
    ));
    assert!(!io.claimed);
    assert_eq!(io.writes, 0);
    assert_eq!(io.saved.unwrap().bytes, bytes);
}
