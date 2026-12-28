use nagi_app_context_contract::checkpoint::{CheckpointError, ProfileCheckpoints};
use nagi_app_context_contract::*;
use nagi_model::{AppId, AppSessionId, ExecutionInstanceId, ObjectId};
use std::num::NonZeroU64;

const OWNER: AppScope = AppScope {
    profile: NonZeroU64::MIN,
    app: AppId(2),
};
const OLD: ExecutionInstanceId = ExecutionInstanceId(3);
const NEW: ExecutionInstanceId = ExecutionInstanceId(4);
const LOGICAL: AppSessionId = AppSessionId(5);
const DOCUMENT: ObjectRevision = ObjectRevision {
    object: ObjectId(6),
    revision: NonZeroU64::MIN,
};
const SELECTION: ObjectRevision = ObjectRevision {
    object: ObjectId(7),
    revision: NonZeroU64::MIN,
};

#[test]
fn durable_checkpoint_contains_only_owner_scope_and_immutable_logical_ids() {
    let mut checkpoints = ProfileCheckpoints::empty(OWNER.profile);
    let saved = ContextSession::open(OWNER, LOGICAL, OLD).checkpoint();
    assert_eq!(checkpoints.insert(saved), Ok(true));
    assert_eq!(checkpoints.insert(saved), Ok(false));
    assert_eq!(
        checkpoints.insert(LogicalSession {
            id: AppSessionId(8),
            ..saved
        }),
        Err(CheckpointError::Conflict),
    );
    let bytes = checkpoints.encode();
    let reload = ProfileCheckpoints::decode(OWNER.profile, &bytes).unwrap();
    assert_eq!(bytes.len(), 32);
    assert_eq!(reload.session(OWNER.app), Some(saved));
    assert_eq!(reload.session(AppId(9)), None);
    assert!(matches!(
        ProfileCheckpoints::decode(NonZeroU64::new(2).unwrap(), &bytes),
        Err(CheckpointError::ForeignProfile)
    ));
    let mut unknown = bytes.clone();
    unknown[0] = 0;
    for invalid in [&unknown[..], &bytes[..bytes.len() - 1]] {
        assert!(matches!(
            ProfileCheckpoints::decode(OWNER.profile, invalid),
            Err(CheckpointError::Invalid)
        ));
    }
    let mut duplicate = bytes.clone();
    duplicate.extend_from_slice(&bytes[16..]);
    assert!(matches!(
        ProfileCheckpoints::decode(OWNER.profile, &duplicate),
        Err(CheckpointError::Invalid)
    ));
}

#[test]
fn restart_restores_the_logical_session_without_restoring_live_context() {
    const CHILD: &str = "NAGI_CONTEXT_CONTRACT_CHILD";
    const TEST: &str = "restart_restores_the_logical_session_without_restoring_live_context";
    if let Ok(id) = std::env::var(CHILD) {
        let saved = LogicalSession {
            scope: OWNER,
            id: AppSessionId(id.parse().expect("synthetic logical session ID")),
        };
        let wrong_app = AppScope {
            app: AppId(9),
            ..OWNER
        };
        let wrong_profile = AppScope {
            profile: NonZeroU64::new(9).unwrap(),
            ..OWNER
        };
        for scope in [wrong_app, wrong_profile] {
            assert!(matches!(
                ContextSession::resume(saved, scope, NEW),
                Err(ContextError::Denied)
            ));
        }
        let mut resumed = ContextSession::resume(saved, OWNER, NEW).unwrap();
        assert_eq!(resumed.checkpoint(), saved);
        assert_eq!(
            resumed.publish(OLD, PublishedContext::default()),
            Err(ContextError::StaleExecution)
        );
        let mut checked = Vec::new();
        let view = resumed
            .acquire(ContextFields::Objects, |scope, target| {
                assert_eq!(scope, OWNER);
                checked.push(target);
                true
            })
            .unwrap();
        assert_eq!(view.session.id, LOGICAL);
        assert_eq!(view.context, PublishedContext::default());
        assert_eq!(checked, [ContextTarget::Application]);
        return;
    }

    let mut previous = ContextSession::open(OWNER, LOGICAL, OLD);
    previous
        .publish(
            OLD,
            PublishedContext {
                document: Some(DOCUMENT),
                selection: Some(SELECTION),
            },
        )
        .unwrap();
    let saved = previous.checkpoint();
    drop(previous);
    // Pass only the logical ID as a fixture argument. The authenticated
    // scope is supplied independently. This is not a storage encoding.
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST])
        .env(CHILD, saved.id.0.to_string())
        .output()
        .expect("start the exact Host fixture");
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(
        String::from_utf8_lossy(&child.stdout).contains("1 passed"),
        "the child must run the selected fixture"
    );
}

#[test]
fn acquisition_rechecks_permissions_and_discloses_only_requested_fields() {
    let mut session = ContextSession::open(OWNER, LOGICAL, OLD);
    session
        .publish(
            OLD,
            PublishedContext {
                document: Some(DOCUMENT),
                selection: Some(SELECTION),
            },
        )
        .unwrap();

    let mut checked = Vec::new();
    let view = session
        .acquire(ContextFields::Application, |owner, target| {
            assert_eq!(owner, OWNER);
            checked.push(target);
            true
        })
        .unwrap();
    assert_eq!(checked, [ContextTarget::Application]);
    assert_eq!(view.context, PublishedContext::default());

    let filtered = session
        .acquire(ContextFields::Objects, |_, target| {
            matches!(
                target,
                ContextTarget::Application | ContextTarget::Document(DOCUMENT)
            )
        })
        .unwrap();
    assert_eq!(filtered.context.document, Some(DOCUMENT));
    assert_eq!(filtered.context.selection, None);

    let selection_only = session
        .acquire(ContextFields::Objects, |_, target| {
            matches!(
                target,
                ContextTarget::Application | ContextTarget::Selection(SELECTION)
            )
        })
        .unwrap();
    assert_eq!(selection_only.context.document, None);
    assert_eq!(selection_only.context.selection, Some(SELECTION));
    assert_eq!(selection_only.session, filtered.session);

    let revoked = session.acquire(ContextFields::Objects, |_, target| {
        assert_eq!(target, ContextTarget::Application);
        false
    });
    assert_eq!(revoked, Err(ContextError::Denied));
    session.detach(OLD).unwrap();
    assert_eq!(
        session.acquire(ContextFields::Objects, |_, _| true),
        Err(ContextError::StaleExecution)
    );
}

#[test]
fn an_old_revision_permission_cannot_authorize_the_republished_document() {
    let mut session = ContextSession::open(OWNER, LOGICAL, OLD);
    let changed = ObjectRevision {
        revision: NonZeroU64::new(2).unwrap(),
        ..DOCUMENT
    };
    let allowed_at_first = |_, target| {
        matches!(
            target,
            ContextTarget::Application | ContextTarget::Document(DOCUMENT)
        )
    };
    session
        .publish(
            OLD,
            PublishedContext {
                document: Some(DOCUMENT),
                selection: None,
            },
        )
        .unwrap();
    let first = session
        .acquire(ContextFields::Objects, allowed_at_first)
        .unwrap();
    assert_eq!(first.context.document, Some(DOCUMENT));

    session
        .publish(
            OLD,
            PublishedContext {
                document: Some(changed),
                selection: None,
            },
        )
        .unwrap();
    let mut checked = Vec::new();
    let filtered = session
        .acquire(ContextFields::Objects, |scope, target| {
            checked.push(target);
            allowed_at_first(scope, target)
        })
        .unwrap();
    assert_eq!(
        checked,
        [ContextTarget::Application, ContextTarget::Document(changed)]
    );
    assert_eq!(filtered.context.document, None);
    assert_eq!(filtered.session, first.session);

    let authorized = session
        .acquire(ContextFields::Objects, |_, target| {
            target == ContextTarget::Application || target == ContextTarget::Document(changed)
        })
        .unwrap();
    assert_eq!(authorized.context.document, Some(changed));
}

#[test]
fn delayed_publish_and_detach_from_the_old_execution_preserve_the_live_view() {
    let previous = ContextSession::open(OWNER, LOGICAL, OLD);
    let saved = previous.checkpoint();
    let mut resumed = ContextSession::resume(saved, OWNER, NEW).unwrap();
    let live = PublishedContext {
        document: Some(DOCUMENT),
        selection: Some(SELECTION),
    };
    resumed.publish(NEW, live).unwrap();

    assert_eq!(
        resumed.publish(OLD, PublishedContext::default()),
        Err(ContextError::StaleExecution)
    );
    assert_eq!(resumed.detach(OLD), Err(ContextError::StaleExecution));
    assert_eq!(
        resumed.acquire(ContextFields::Objects, |_, _| true),
        Ok(ContextView {
            session: saved,
            context: live,
        })
    );

    resumed.detach(NEW).unwrap();
    assert_eq!(resumed.checkpoint(), saved);
    assert_eq!(
        resumed.publish(NEW, live),
        Err(ContextError::StaleExecution)
    );
    assert_eq!(
        resumed.acquire(ContextFields::Objects, |_, target| {
            assert_eq!(target, ContextTarget::Application);
            true
        }),
        Err(ContextError::StaleExecution)
    );
}

#[test]
fn document_permissions_do_not_follow_the_object_into_the_selection_field() {
    let mut session = ContextSession::open(OWNER, LOGICAL, OLD);
    session
        .publish(
            OLD,
            PublishedContext {
                document: Some(DOCUMENT),
                selection: None,
            },
        )
        .unwrap();
    let allow_document = |_, target| {
        matches!(
            target,
            ContextTarget::Application | ContextTarget::Document(DOCUMENT)
        )
    };
    assert_eq!(
        session
            .acquire(ContextFields::Objects, allow_document)
            .unwrap()
            .context
            .document,
        Some(DOCUMENT)
    );

    let selection_only = PublishedContext {
        document: None,
        selection: Some(DOCUMENT),
    };
    session.publish(OLD, selection_only).unwrap();
    let mut checked = Vec::new();
    let view = session
        .acquire(ContextFields::Objects, |scope, target| {
            checked.push(target);
            allow_document(scope, target)
        })
        .unwrap();
    assert_eq!(
        checked,
        [
            ContextTarget::Application,
            ContextTarget::Selection(DOCUMENT)
        ]
    );
    assert_eq!(view.context, PublishedContext::default());
    assert_eq!(
        session
            .acquire(ContextFields::Objects, |_, target| {
                target == ContextTarget::Application || target == ContextTarget::Selection(DOCUMENT)
            })
            .unwrap()
            .context,
        selection_only
    );
}

#[test]
fn retiring_one_view_keeps_another_logical_session_for_the_same_app() {
    let next_id = AppSessionId(8);
    let mut first = ContextSession::open(OWNER, LOGICAL, OLD);
    let mut second = ContextSession::open(OWNER, next_id, NEW);
    let first_view = PublishedContext {
        document: Some(DOCUMENT),
        selection: None,
    };
    let second_view = PublishedContext {
        document: Some(SELECTION),
        selection: None,
    };
    first.publish(OLD, first_view).unwrap();
    second.publish(NEW, second_view).unwrap();

    first.detach(OLD).unwrap();
    assert_eq!(
        first.acquire(ContextFields::Objects, |_, _| true),
        Err(ContextError::StaleExecution)
    );
    let second = second
        .acquire(ContextFields::Objects, |owner, target| {
            owner == OWNER
                && matches!(
                    target,
                    ContextTarget::Application | ContextTarget::Document(SELECTION)
                )
        })
        .unwrap();
    assert_eq!(second.session.id, next_id);
    assert_eq!(second.context, second_view);
}

#[test]
fn clearing_a_selection_keeps_the_document_and_stops_selection_checks() {
    let mut session = ContextSession::open(OWNER, LOGICAL, OLD);
    let full = PublishedContext {
        document: Some(DOCUMENT),
        selection: Some(SELECTION),
    };
    session.publish(OLD, full).unwrap();
    assert_eq!(
        session
            .acquire(ContextFields::Objects, |_, _| true)
            .unwrap()
            .context,
        full
    );
    let document_only = PublishedContext {
        selection: None,
        ..full
    };
    session.publish(OLD, document_only).unwrap();

    let mut checked = Vec::new();
    let current = session
        .acquire(ContextFields::Objects, |scope, target| {
            assert_eq!(scope, OWNER);
            checked.push(target);
            true
        })
        .unwrap();
    assert_eq!(
        checked,
        [
            ContextTarget::Application,
            ContextTarget::Document(DOCUMENT)
        ]
    );
    assert_eq!(current.context, document_only);
    assert_eq!(current.session.id, LOGICAL);
}

#[test]
fn restore_or_create_only_accepts_a_confirmed_checkpoint_or_a_fresh_read() {
    use nagi_app_context_contract::checkpoint::{restore_or_create, RestoreError};
    use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};

    struct Store {
        current: Option<Snapshot>,
        writes: usize,
        lose_reply: bool,
    }

    impl SnapshotStorage for Store {
        type Error = ();

        fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
            assert_eq!(key, ObjectId(OWNER.profile.get()));
            Ok(self.current.clone())
        }

        fn compare_and_replace(
            &mut self,
            key: ObjectId,
            expected: Option<Revision>,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<Self::Error> {
            assert_eq!(key, ObjectId(OWNER.profile.get()));
            assert_eq!(
                expected,
                self.current.as_ref().map(|snapshot| snapshot.revision)
            );
            self.writes += 1;
            let revision = Revision::new(expected.map_or(1, |old| old.get() + 1)).unwrap();
            self.current = Some(Snapshot::new(revision, bytes.to_vec()));
            if self.lose_reply {
                ConditionalWriteOutcome::OutcomeUnknown { error: () }
            } else {
                ConditionalWriteOutcome::Applied { revision }
            }
        }
    }

    let key = ObjectId(OWNER.profile.get());
    let mut store = Store {
        current: None,
        writes: 0,
        lose_reply: true,
    };
    assert_eq!(
        restore_or_create(key, &mut store, OWNER.app, || Ok(LOGICAL)),
        Err(RestoreError::OutcomeUnknown)
    );
    assert_eq!(store.writes, 1);
    let saved =
        restore_or_create(key, &mut store, OWNER.app, || panic!("must use readback")).unwrap();
    assert_eq!(saved.id, LOGICAL);
    assert_eq!(saved.scope, OWNER);
    assert_eq!(store.writes, 1);

    store.lose_reply = false;
    let second = restore_or_create(key, &mut store, AppId(9), || Ok(AppSessionId(11))).unwrap();
    assert_eq!(second.scope.app, AppId(9));
    assert_eq!(store.writes, 2);
    let resumed = ContextSession::resume(saved, OWNER, NEW).unwrap();
    assert_eq!(
        resumed
            .acquire(ContextFields::Objects, |_, _| true)
            .unwrap()
            .context,
        PublishedContext::default()
    );
    // A concurrent writer can win between the read and the CAS. The caller
    // must not bind its losing ID, even when the winning bytes are valid.
    struct ConflictingStore {
        current: Option<Snapshot>,
        winning: Snapshot,
        writes: usize,
    }

    impl SnapshotStorage for ConflictingStore {
        type Error = ();

        fn read(&self, _key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
            Ok(self.current.clone())
        }

        fn compare_and_replace(
            &mut self,
            _key: ObjectId,
            expected: Option<Revision>,
            _bytes: &[u8],
        ) -> ConditionalWriteOutcome<Self::Error> {
            assert_eq!(expected, None);
            self.writes += 1;
            self.current = Some(self.winning.clone());
            ConditionalWriteOutcome::Conflict {
                current_revision: Some(self.winning.revision),
            }
        }
    }

    let mut concurrent = ConflictingStore {
        current: None,
        winning: store.current.clone().unwrap(),
        writes: 0,
    };
    assert_eq!(
        restore_or_create(key, &mut concurrent, OWNER.app, || Ok(AppSessionId(19))),
        Err(RestoreError::Conflict),
    );
    assert_eq!(
        restore_or_create(key, &mut concurrent, OWNER.app, || panic!(
            "must use the winning row"
        ))
        .unwrap(),
        saved,
    );
    assert_eq!(concurrent.writes, 1);

    store.current.as_mut().unwrap().bytes[0] = 0;
    assert_eq!(
        restore_or_create(key, &mut store, OWNER.app, || panic!(
            "must reject corrupt state"
        )),
        Err(RestoreError::Invalid(CheckpointError::Invalid))
    );
    assert_eq!(store.writes, 2);
}
