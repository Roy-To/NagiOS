//! Host bridge for one notification object already bound by the Profile/Data owner.

use nagi_model::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, SnapshotStorage};

use crate::{
    CorruptionCode, NotificationSnapshot, PersistenceError, StoreLoad,
    NOTIFICATION_STORE_SCHEMA_VERSION,
};

/// Access to a single owner-reserved notification object. The caller supplies
/// an authorized storage handle, including the Profile owner's borrowed
/// `dyn SnapshotStorage` view, and the approved payload codec. The service
/// retains responsibility for profile quotas and notification record validation.
pub struct OwnerNotificationSnapshot<'a, T: ?Sized> {
    storage: &'a mut T,
    object: ObjectId,
}

impl<'a, T: SnapshotStorage + ?Sized> OwnerNotificationSnapshot<'a, T> {
    pub fn new(storage: &'a mut T, object: ObjectId) -> Self {
        Self { storage, object }
    }

    pub fn load<S>(
        &self,
        decode: impl FnOnce(&[u8]) -> Result<NotificationSnapshot<S>, CorruptionCode>,
    ) -> Result<StoreLoad<S>, PersistenceError> {
        Ok(
            match self
                .storage
                .read(self.object)
                .map_err(|_| PersistenceError::Unavailable)?
            {
                None => StoreLoad::Empty,
                Some(snapshot) => match decode(&snapshot.bytes) {
                    Ok(decoded) => StoreLoad::Snapshot(decoded),
                    Err(code) => StoreLoad::Corrupt(code),
                },
            },
        )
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
        if expected_generation.checked_add(1) != Some(next.generation()) {
            return Err(PersistenceError::Conflict);
        }
        if next.schema_version() != NOTIFICATION_STORE_SCHEMA_VERSION {
            return Err(PersistenceError::Corrupt);
        }
        let current = self
            .storage
            .read(self.object)
            .map_err(|_| PersistenceError::Unavailable)?;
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
        let bytes = encode(next)?;
        match self
            .storage
            .compare_and_replace(self.object, revision, &bytes)
        {
            ConditionalWriteOutcome::Applied { revision: applied } if Some(applied) != revision => {
                Ok(())
            }
            ConditionalWriteOutcome::Conflict { .. } => Err(PersistenceError::Conflict),
            ConditionalWriteOutcome::OutcomeUnknown { .. } => {
                match self.storage.read(self.object) {
                    Ok(Some(observed))
                        if Some(observed.revision) != revision && observed.bytes == bytes =>
                    {
                        Ok(())
                    }
                    _ => Err(PersistenceError::Unavailable),
                }
            }
            _ => Err(PersistenceError::Unavailable),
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
    fn unknown_outcome_is_confirmed_only_by_exact_owner_readback() {
        for apply in [false, true] {
            let mut owner = Owner {
                current: Some(Snapshot::new(Revision::new(80).unwrap(), vec![1])),
                write: Write::Unknown { apply },
                writes: 0,
            };
            let expected = if apply {
                Ok(())
            } else {
                Err(PersistenceError::Unavailable)
            };
            assert_eq!(commit(&mut owner, 1), expected);
            assert_eq!(owner.writes, 1);
            assert_eq!(
                owner.current.unwrap().bytes,
                vec![if apply { 2 } else { 1 }]
            );
        }
    }

    #[test]
    fn a_new_revision_with_a_different_payload_does_not_confirm_the_write() {
        let mut owner = Owner {
            current: Some(Snapshot::new(Revision::new(80).unwrap(), vec![1])),
            write: Write::Superseded,
            writes: 0,
        };
        assert_eq!(commit(&mut owner, 1), Err(PersistenceError::Unavailable));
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
