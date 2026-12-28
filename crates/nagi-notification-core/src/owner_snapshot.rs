//! Host bridge for one notification object already bound by the Profile/Data owner.

use nagi_model::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, SnapshotStorage};

use crate::{
    CorruptionCode, NotificationPersistence, NotificationSnapshot, PersistenceError, StoreLoad,
    StoreQuota, StoreUsage, ValidationError, NOTIFICATION_STORE_SCHEMA_VERSION,
};

/// Access to a single owner-reserved notification object. The caller supplies
/// an authorized storage handle, including the Profile owner's borrowed
/// `dyn SnapshotStorage` view, and the approved payload codec. The service
/// retains responsibility for profile quotas and notification record validation.
pub struct OwnerNotificationSnapshot<'a, T: SnapshotStorage + ?Sized> {
    storage: &'a mut T,
    object: ObjectId,
    classify_corrupt_read: fn(T::Error) -> Option<CorruptionCode>,
}

impl<'a, T: SnapshotStorage + ?Sized> OwnerNotificationSnapshot<'a, T> {
    pub fn new(storage: &'a mut T, object: ObjectId) -> Self {
        Self {
            storage,
            object,
            classify_corrupt_read: |_| None,
        }
    }

    /// Let the owner classify invalid stored envelopes separately from
    /// unavailable storage. The classifier applies only to reads.
    pub fn with_corrupt_read_classifier(
        mut self,
        classify: fn(T::Error) -> Option<CorruptionCode>,
    ) -> Self {
        self.classify_corrupt_read = classify;
        self
    }

    pub fn load<S>(
        &self,
        decode: impl FnOnce(&[u8]) -> Result<NotificationSnapshot<S>, CorruptionCode>,
    ) -> Result<StoreLoad<S>, PersistenceError> {
        match self.storage.read(self.object) {
            Ok(None) => Ok(StoreLoad::Empty),
            Ok(Some(snapshot)) => Ok(match decode(&snapshot.bytes) {
                Ok(decoded) => StoreLoad::Snapshot(decoded),
                Err(code) => StoreLoad::Corrupt(code),
            }),
            Err(error) => (self.classify_corrupt_read)(error)
                .map(StoreLoad::Corrupt)
                .ok_or(PersistenceError::Unavailable),
        }
    }

    /// Commit an ordinary update to the current schema. An explicit migration
    /// requires its own owner-approved path.
    pub fn commit<S>(
        &mut self,
        expected_generation: u64,
        next: &NotificationSnapshot<S>,
        decode: impl FnOnce(&[u8]) -> Result<NotificationSnapshot<S>, CorruptionCode>,
        encode: impl FnOnce(&NotificationSnapshot<S>) -> Result<Vec<u8>, PersistenceError>,
    ) -> Result<(), PersistenceError> {
        self.commit_checked(expected_generation, next, decode, encode, |_| Ok(()))
    }

    fn commit_checked<S>(
        &mut self,
        expected_generation: u64,
        next: &NotificationSnapshot<S>,
        decode: impl FnOnce(&[u8]) -> Result<NotificationSnapshot<S>, CorruptionCode>,
        encode: impl FnOnce(&NotificationSnapshot<S>) -> Result<Vec<u8>, PersistenceError>,
        check_capacity: impl FnOnce(bool) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        if expected_generation.checked_add(1) != Some(next.generation()) {
            return Err(PersistenceError::Conflict);
        }
        if next.schema_version() != NOTIFICATION_STORE_SCHEMA_VERSION {
            return Err(PersistenceError::Corrupt);
        }
        let current = self.storage.read(self.object).map_err(|error| {
            match (self.classify_corrupt_read)(error) {
                Some(_) => PersistenceError::Corrupt,
                None => PersistenceError::Unavailable,
            }
        })?;
        let (generation, revision) = match current {
            None => (0, None),
            Some(snapshot) => {
                let decoded = decode(&snapshot.bytes).map_err(|_| PersistenceError::Corrupt)?;
                if decoded.schema_version() != NOTIFICATION_STORE_SCHEMA_VERSION {
                    return Err(PersistenceError::Corrupt);
                }
                (decoded.generation(), Some(snapshot.revision))
            }
        };
        if generation != expected_generation {
            return Err(PersistenceError::Conflict);
        }
        check_capacity(revision.is_some())?;
        let bytes = encode(next)?;
        match self
            .storage
            .compare_and_replace(self.object, revision, &bytes)
        {
            ConditionalWriteOutcome::Applied { revision: applied } if Some(applied) != revision => {
                Ok(())
            }
            ConditionalWriteOutcome::Conflict { .. } => Err(PersistenceError::Conflict),
            // A visible revision can still be lost after a failed directory sync.
            ConditionalWriteOutcome::OutcomeUnknown { .. } => Err(PersistenceError::OutcomeUnknown),
            _ => Err(PersistenceError::Unavailable),
        }
    }
}

/// The payload format supplied by the owner. The revisioned envelope and
/// the storage commit protocol remain the snapshot provider's responsibility.
pub struct NotificationSnapshotCodec<S> {
    pub decode: fn(&[u8]) -> Result<NotificationSnapshot<S>, CorruptionCode>,
    pub encode: fn(&NotificationSnapshot<S>) -> Result<Vec<u8>, PersistenceError>,
}

/// Adapt a borrowed, authorized snapshot to the notification service for one
/// Profile. The owner provides aggregate usage excluding that Profile under
/// the same serialization scope as the read or write. Constructing the
/// adapter does not touch storage, so the service can authorize the request
/// before loading any data.
pub struct OwnerProfileNotificationStore<'a, T: SnapshotStorage + ?Sized, P, S> {
    snapshot: OwnerNotificationSnapshot<'a, T>,
    profile: &'a P,
    quota: StoreQuota,
    other_usage: Option<StoreUsage>,
    profile_bytes: Option<usize>,
    codec: NotificationSnapshotCodec<S>,
}

impl<'a, T: SnapshotStorage + ?Sized, P, S> OwnerProfileNotificationStore<'a, T, P, S> {
    pub fn new(
        snapshot: OwnerNotificationSnapshot<'a, T>,
        profile: &'a P,
        quota: StoreQuota,
        other_usage: StoreUsage,
        codec: NotificationSnapshotCodec<S>,
    ) -> Result<Self, ValidationError> {
        Self::scoped(snapshot, profile, quota, Some(other_usage), codec)
    }

    /// Read one Profile when the owner has no aggregate accounting scope.
    /// Attempts to commit, including migration, fail before storage access.
    pub fn read_only(
        snapshot: OwnerNotificationSnapshot<'a, T>,
        profile: &'a P,
        quota: StoreQuota,
        codec: NotificationSnapshotCodec<S>,
    ) -> Result<Self, ValidationError> {
        Self::scoped(snapshot, profile, quota, None, codec)
    }

    fn scoped(
        snapshot: OwnerNotificationSnapshot<'a, T>,
        profile: &'a P,
        quota: StoreQuota,
        other_usage: Option<StoreUsage>,
        codec: NotificationSnapshotCodec<S>,
    ) -> Result<Self, ValidationError> {
        Ok(Self {
            snapshot,
            profile,
            quota: quota.validate()?,
            other_usage,
            profile_bytes: None,
            codec,
        })
    }
}

impl<T: SnapshotStorage + ?Sized, P: Eq, S> NotificationPersistence<P, S>
    for OwnerProfileNotificationStore<'_, T, P, S>
{
    fn load(&mut self, profile: &P) -> Result<StoreLoad<S>, PersistenceError> {
        if profile != self.profile {
            return Err(PersistenceError::Unavailable);
        }
        let loaded = self.snapshot.load(self.codec.decode)?;
        self.profile_bytes = match &loaded {
            StoreLoad::Empty => None,
            StoreLoad::Snapshot(snapshot) => Some(snapshot.estimated_bytes()),
            StoreLoad::Corrupt(_) => Some(0),
        };
        Ok(loaded)
    }

    fn commit_atomic(
        &mut self,
        profile: &P,
        expected_generation: u64,
        next: NotificationSnapshot<S>,
    ) -> Result<(), PersistenceError> {
        if profile != self.profile {
            return Err(PersistenceError::Unavailable);
        }
        let other_usage = self.other_usage.ok_or(PersistenceError::Unavailable)?;
        let quota = self.quota;
        let bytes = next.estimated_bytes();
        self.snapshot.commit_checked(
            expected_generation,
            &next,
            self.codec.decode,
            self.codec.encode,
            |existed| {
                let total = other_usage.total_bytes.checked_add(bytes);
                if (!existed && other_usage.profile_count >= quota.max_profiles)
                    || bytes > quota.max_store_bytes_per_profile
                    || total.is_none_or(|total| total > quota.max_total_store_bytes)
                {
                    return Err(PersistenceError::QuotaExceeded);
                }
                Ok(())
            },
        )?;
        self.profile_bytes = Some(bytes);
        Ok(())
    }

    fn usage(&self) -> StoreUsage {
        let other_usage = self.other_usage.unwrap_or_default();
        StoreUsage {
            profile_count: other_usage
                .profile_count
                .saturating_add(usize::from(self.profile_bytes.is_some())),
            total_bytes: other_usage
                .total_bytes
                .saturating_add(self.profile_bytes.unwrap_or(0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_persistence_contract::{Revision, Snapshot};

    const OBJECT: ObjectId = ObjectId(7);

    #[derive(Clone, Copy)]
    enum Write {
        Apply,
        Race,
        Unknown { apply: bool },
        Superseded,
    }

    struct Owner {
        current: Option<Snapshot>,
        write: Write,
        writes: u32,
    }

    impl SnapshotStorage for Owner {
        type Error = ();

        fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
            assert_eq!(key, OBJECT);
            Ok(self.current.clone())
        }

        fn compare_and_replace(
            &mut self,
            key: ObjectId,
            expected_revision: Option<Revision>,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<Self::Error> {
            assert_eq!(key, OBJECT);
            assert_eq!(
                expected_revision,
                self.current.as_ref().map(|value| value.revision)
            );
            self.writes += 1;
            if matches!(self.write, Write::Race) {
                let revision = Revision::new(53).unwrap();
                self.current = Some(Snapshot::new(revision, vec![2]));
                return ConditionalWriteOutcome::Conflict {
                    current_revision: Some(revision),
                };
            }
            if matches!(self.write, Write::Superseded) {
                self.current = Some(Snapshot::new(Revision::new(54).unwrap(), vec![3]));
                return ConditionalWriteOutcome::OutcomeUnknown { error: () };
            }
            let revision = Revision::new(19).unwrap();
            if matches!(self.write, Write::Apply | Write::Unknown { apply: true }) {
                self.current = Some(Snapshot::new(revision, bytes.to_vec()));
            }
            if matches!(self.write, Write::Unknown { .. }) {
                return ConditionalWriteOutcome::OutcomeUnknown { error: () };
            }
            ConditionalWriteOutcome::Applied { revision }
        }
    }

    fn state(generation: u64) -> NotificationSnapshot<()> {
        NotificationSnapshot::from_parts(NOTIFICATION_STORE_SCHEMA_VERSION, generation, vec![])
    }

    fn decode(bytes: &[u8]) -> Result<NotificationSnapshot<()>, CorruptionCode> {
        match bytes {
            [generation] => Ok(state(u64::from(*generation))),
            [generation, schema] => Ok(NotificationSnapshot::from_parts(
                u16::from(*schema),
                u64::from(*generation),
                vec![],
            )),
            _ => Err(CorruptionCode::MalformedSnapshot),
        }
    }

    fn commit(
        owner: &mut dyn SnapshotStorage<Error = ()>,
        expected: u64,
    ) -> Result<(), PersistenceError> {
        OwnerNotificationSnapshot::new(owner, OBJECT).commit(
            expected,
            &state(expected + 1),
            decode,
            |snapshot| Ok(vec![u8::try_from(snapshot.generation()).unwrap()]),
        )
    }

    fn generation_codec() -> NotificationSnapshotCodec<()> {
        NotificationSnapshotCodec {
            decode,
            encode: |snapshot| {
                u8::try_from(snapshot.generation())
                    .map(|generation| vec![generation])
                    .map_err(|_| PersistenceError::Unavailable)
            },
        }
    }

    #[test]
    fn service_store_binds_reads_writes_and_usage_to_one_profile() {
        let mut owner = Owner {
            current: None,
            write: Write::Apply,
            writes: 0,
        };
        let other_usage = StoreUsage {
            profile_count: 1,
            total_bytes: 28,
        };
        fn reopen(
            owner: &mut Owner,
            other_usage: StoreUsage,
        ) -> OwnerProfileNotificationStore<'_, Owner, &'static str, ()> {
            OwnerProfileNotificationStore::new(
                OwnerNotificationSnapshot::new(owner, OBJECT),
                &"current",
                StoreQuota::default(),
                other_usage,
                generation_codec(),
            )
            .unwrap()
        }
        {
            let mut store = reopen(&mut owner, other_usage);
            assert_eq!(store.load(&"other"), Err(PersistenceError::Unavailable));
            assert_eq!(
                store.commit_atomic(&"other", 0, state(1)),
                Err(PersistenceError::Unavailable)
            );
            assert_eq!(store.load(&"current"), Ok(StoreLoad::Empty));
            assert_eq!(store.usage(), other_usage);
            assert_eq!(store.commit_atomic(&"current", 0, state(1)), Ok(()));
            assert_eq!(store.usage().profile_count, 2);
        }
        assert_eq!(owner.writes, 1);
        let mut store = reopen(&mut owner, other_usage);
        assert_eq!(store.load(&"current"), Ok(StoreLoad::Snapshot(state(1))));
        assert_eq!(
            store.usage(),
            StoreUsage {
                profile_count: 2,
                total_bytes: 28,
            }
        );
    }

    #[test]
    fn read_only_scope_can_read_but_cannot_commit_without_aggregate_accounting() {
        let mut owner = Owner {
            current: Some(Snapshot::new(Revision::new(19).unwrap(), vec![1])),
            write: Write::Apply,
            writes: 0,
        };
        let mut store = OwnerProfileNotificationStore::read_only(
            OwnerNotificationSnapshot::new(&mut owner, OBJECT),
            &"profile",
            StoreQuota::default(),
            generation_codec(),
        )
        .unwrap();

        assert_eq!(store.load(&"profile"), Ok(StoreLoad::Snapshot(state(1))));
        assert_eq!(
            store.commit_atomic(&"profile", 1, state(2)),
            Err(PersistenceError::Unavailable)
        );
        assert_eq!(store.load(&"profile"), Ok(StoreLoad::Snapshot(state(1))));
        assert_eq!(owner.writes, 0);
    }

    #[test]
    fn service_store_checks_aggregate_capacity_before_the_first_owner_write() {
        let mut owner = Owner {
            current: None,
            write: Write::Apply,
            writes: 0,
        };
        let quota = StoreQuota {
            max_profiles: 1,
            ..StoreQuota::default()
        };
        let other_usage = StoreUsage {
            profile_count: 1,
            total_bytes: 0,
        };
        let mut store = OwnerProfileNotificationStore::new(
            OwnerNotificationSnapshot::new(&mut owner, OBJECT),
            &1,
            quota,
            other_usage,
            generation_codec(),
        )
        .unwrap();
        assert_eq!(
            store.commit_atomic(&1, 0, state(1)),
            Err(PersistenceError::QuotaExceeded)
        );
        assert_eq!(store.load(&1), Ok(StoreLoad::Empty));
        assert_eq!(store.usage(), other_usage);
        assert_eq!(owner.writes, 0);
    }

    #[test]
    fn invalid_owner_envelopes_never_enter_the_payload_codec_or_get_replaced() {
        struct UnreadableOwner {
            invalid_envelope: bool,
        }

        impl SnapshotStorage for UnreadableOwner {
            type Error = bool;

            fn read(&self, _: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
                Err(self.invalid_envelope)
            }

            fn compare_and_replace(
                &mut self,
                _: ObjectId,
                _: Option<Revision>,
                _: &[u8],
            ) -> ConditionalWriteOutcome<Self::Error> {
                panic!("an unreadable owner snapshot must not be overwritten")
            }
        }

        for invalid_envelope in [false, true] {
            let mut owner = UnreadableOwner { invalid_envelope };
            let mut snapshot = OwnerNotificationSnapshot::new(&mut owner, OBJECT)
                .with_corrupt_read_classifier(|invalid| {
                    invalid.then_some(CorruptionCode::MalformedSnapshot)
                });
            let decode = |_: &[u8]| panic!("the envelope did not supply a payload");
            let load = snapshot.load::<()>(decode);
            let write = snapshot.commit(0, &state(1), decode, |_| {
                panic!("an unreadable snapshot cannot be replaced")
            });
            if invalid_envelope {
                assert_eq!(
                    load,
                    Ok(StoreLoad::Corrupt(CorruptionCode::MalformedSnapshot))
                );
                assert_eq!(write, Err(PersistenceError::Corrupt));
            } else {
                assert_eq!(load, Err(PersistenceError::Unavailable));
                assert_eq!(write, Err(PersistenceError::Unavailable));
            }
        }
    }

    #[test]
    fn a_new_handle_reads_the_applied_generation() {
        let mut owner = Owner {
            current: None,
            write: Write::Apply,
            writes: 0,
        };
        let storage: &mut dyn SnapshotStorage<Error = ()> = &mut owner;
        assert_eq!(
            OwnerNotificationSnapshot::new(storage, OBJECT).load(decode),
            Ok(StoreLoad::Empty)
        );
        assert_eq!(commit(storage, 0), Ok(()));
        assert_eq!(
            OwnerNotificationSnapshot::new(storage, OBJECT).load(decode),
            Ok(StoreLoad::Snapshot(state(1)))
        );
    }

    #[test]
    fn stale_generations_and_a_racing_owner_do_not_overwrite() {
        let mut owner = Owner {
            current: Some(Snapshot::new(Revision::new(80).unwrap(), vec![1])),
            write: Write::Race,
            writes: 0,
        };
        assert_eq!(commit(&mut owner, 0), Err(PersistenceError::Conflict));
        assert_eq!(owner.writes, 0);
        assert_eq!(commit(&mut owner, 1), Err(PersistenceError::Conflict));
        assert_eq!(owner.writes, 1);
        assert_eq!(owner.current.unwrap().revision, Revision::new(53).unwrap());
    }

    #[test]
    fn uncertain_writes_stay_unknown_even_when_the_new_bytes_are_visible() {
        for apply in [false, true] {
            let mut owner = Owner {
                current: Some(Snapshot::new(Revision::new(80).unwrap(), vec![1])),
                write: Write::Unknown { apply },
                writes: 0,
            };
            assert_eq!(commit(&mut owner, 1), Err(PersistenceError::OutcomeUnknown));
            assert_eq!(owner.writes, 1);
            assert_eq!(
                owner.current.unwrap().bytes,
                vec![if apply { 2 } else { 1 }]
            );
        }
    }

    #[test]
    fn a_superseded_payload_keeps_the_write_outcome_unknown() {
        let mut owner = Owner {
            current: Some(Snapshot::new(Revision::new(80).unwrap(), vec![1])),
            write: Write::Superseded,
            writes: 0,
        };
        assert_eq!(commit(&mut owner, 1), Err(PersistenceError::OutcomeUnknown));
        assert_eq!(owner.writes, 1);
        assert_eq!(owner.current.unwrap().bytes, vec![3]);
    }

    #[test]
    fn ordinary_commit_preserves_existing_noncurrent_schemas() {
        for schema in [0, NOTIFICATION_STORE_SCHEMA_VERSION + 1] {
            let bytes = vec![1, u8::try_from(schema).unwrap()];
            let snapshot = Snapshot::new(Revision::new(80).unwrap(), bytes);
            let mut owner = Owner {
                current: Some(snapshot.clone()),
                write: Write::Apply,
                writes: 0,
            };
            assert_eq!(
                OwnerNotificationSnapshot::new(&mut owner, OBJECT).load(decode),
                Ok(StoreLoad::Snapshot(NotificationSnapshot::from_parts(
                    schema,
                    1,
                    vec![]
                ))),
            );
            assert_eq!(commit(&mut owner, 1), Err(PersistenceError::Corrupt));
            assert_eq!(owner.current, Some(snapshot));
            assert_eq!(owner.writes, 0);
        }
    }

    #[test]
    fn corrupt_payload_is_detected_without_a_write() {
        let mut owner = Owner {
            current: Some(Snapshot::new(Revision::new(80).unwrap(), vec![1, 2, 3])),
            write: Write::Apply,
            writes: 0,
        };
        assert_eq!(
            OwnerNotificationSnapshot::new(&mut owner, OBJECT).load(decode),
            Ok(StoreLoad::Corrupt(CorruptionCode::MalformedSnapshot)),
        );
        assert_eq!(commit(&mut owner, 1), Err(PersistenceError::Corrupt));
        assert_eq!(owner.writes, 0);
    }
}
