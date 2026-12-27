use nagi_app_context_contract::{
    AppScope, ContextError, ContextFields, ContextSession, ContextTarget, ObjectRevision,
    PublishedContext,
};
use nagi_files::{
    CapabilityGrant, CapabilityRight, CapabilitySet, ContextPublisher, FilesApp,
    FilesContextSnapshot, FilesService, InMemoryProvider, Location, ResourceId,
};
use nagi_model::{AppId, AppSessionId, ExecutionInstanceId, ObjectId};
use std::num::NonZeroU64;

/// Stand-in for the trusted owner's mapping. The app's resource ID and folder
/// path carry no authority to name an object in another service.
struct FixturePublisher<'a> {
    session: &'a mut ContextSession,
    execution: ExecutionInstanceId,
    mapped: (ResourceId, ObjectRevision),
}

impl ContextPublisher for FixturePublisher<'_> {
    fn publish(&mut self, snapshot: &FilesContextSnapshot) -> Result<(), String> {
        let (resource, revision) = self.mapped;
        let selection = (snapshot.focused_resource == Some(resource)
            && snapshot.selected_resources.contains(&resource))
        .then_some(revision);
        self.session
            .publish(
                self.execution,
                PublishedContext {
                    document: None,
                    selection,
                },
            )
            .map_err(|error| format!("{error:?}"))
    }
}

fn context_fixture() -> (AppScope, ExecutionInstanceId, ObjectRevision, ContextSession) {
    let scope = AppScope {
        profile: NonZeroU64::MIN,
        app: AppId(300),
    };
    let execution = ExecutionInstanceId(302);
    let object = ObjectRevision {
        object: ObjectId(303),
        revision: NonZeroU64::MIN,
    };
    (
        scope,
        execution,
        object,
        ContextSession::open(scope, AppSessionId(301), execution),
    )
}

#[test]
fn files_context_clears_when_the_provider_can_no_longer_refresh_the_selection() {
    let mut provider = InMemoryProvider::new();
    let original = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"report")
        .unwrap();
    let capabilities = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, capabilities);
    let mut files = FilesApp::new(Location::root());
    let (scope, execution, object, mut context) = context_fixture();
    let allow = |owner, target| {
        owner == scope
            && (target == ContextTarget::Application || target == ContextTarget::Selection(object))
    };
    let mut publish = |files: &FilesApp| {
        files
            .publish_context(&mut FixturePublisher {
                session: &mut context,
                execution,
                mapped: (original.id, object),
            })
            .unwrap();
        context.acquire(ContextFields::Objects, allow).unwrap().context
    };

    files.refresh(&mut service).unwrap();
    files.state.select(original.id, false).unwrap();
    assert_eq!(publish(&files).selection, Some(object));

    service.provider_mut().set_unavailable("offline");
    assert_eq!(
        files.refresh(&mut service).unwrap_err().kind,
        nagi_files::FilesErrorKind::ProviderUnavailable
    );
    assert!(files.state.entries.is_empty());
    assert_eq!(publish(&files), PublishedContext::default());

    service.provider_mut().set_available();
    files.refresh(&mut service).unwrap();
    assert_eq!(publish(&files), PublishedContext::default());
    files.state.select(original.id, false).unwrap();
    assert_eq!(publish(&files).selection, Some(object));
}

#[test]
fn files_multiselect_publishes_only_the_focused_resource_with_an_exact_read_grant() {
    let mut provider = InMemoryProvider::new();
    let first = provider
        .insert_file(&Location::parse("first.txt").unwrap(), b"first")
        .unwrap();
    let second = provider
        .insert_file(&Location::parse("second.txt").unwrap(), b"second")
        .unwrap();
    let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, rights);
    let mut files = FilesApp::new(Location::root());
    let (scope, execution, first_object, mut context) = context_fixture();
    let second_object = ObjectRevision {
        object: ObjectId(304),
        ..first_object
    };

    files.refresh(&mut service).unwrap();
    files.state.select(first.id, false).unwrap();
    files.state.select(second.id, true).unwrap();
    assert_eq!(files.context_snapshot().selected_resources.len(), 2);
    for (focused, mapped, permitted, expected) in [
        (second.id, second_object, first_object, None),
        (second.id, second_object, second_object, Some(second_object)),
        (first.id, first_object, first_object, Some(first_object)),
    ] {
        files.state.select(focused, true).unwrap();
        files
            .publish_context(&mut FixturePublisher {
                session: &mut context,
                execution,
                mapped: (focused, mapped),
            })
            .unwrap();
        let view = context
            .acquire(ContextFields::Objects, |owner, target| {
                owner == scope
                    && (target == ContextTarget::Application
                        || target == ContextTarget::Selection(permitted))
            })
            .unwrap();
        assert_eq!(view.context.selection, expected);
        assert_eq!(view.context.document, None);
    }
}

#[test]
fn files_copy_requires_its_own_selection_read_permission() {
    let mut provider = InMemoryProvider::new();
    let original = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"report")
        .unwrap();
    let rights = CapabilitySet::from_grants(
        [CapabilityRight::Read, CapabilityRight::Create, CapabilityRight::Enumerate]
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let mut service = FilesService::new(provider, rights);
    let copy = service
        .copy(
            &original,
            &Location::root(),
            &nagi_files::FileName::parse("copy.txt").unwrap(),
            nagi_files::Actor::User,
            &nagi_files::CancellationToken::new(),
        )
        .unwrap()
        .0;
    assert_ne!(copy.id, original.id);
    assert_eq!(service.read_file(&copy.child_location()).unwrap(), b"report");
    let mut files = FilesApp::new(Location::root());
    files.refresh(&mut service).unwrap();
    files.state.select(copy.id, false).unwrap();

    let (scope, execution, original_object, mut context) = context_fixture();
    let copy_object = ObjectRevision {
        object: ObjectId(304),
        ..original_object
    };
    files
        .publish_context(&mut FixturePublisher {
            session: &mut context,
            execution,
            mapped: (copy.id, copy_object),
        })
        .unwrap();
    for (permitted, expected) in [(original_object, None), (copy_object, Some(copy_object))] {
        let view = context
            .acquire(ContextFields::Objects, |owner, target| {
                owner == scope
                    && (target == ContextTarget::Application
                        || target == ContextTarget::Selection(permitted))
            })
            .unwrap();
        assert_eq!(view.context.selection, expected);
    }
}

#[test]
fn files_focus_after_trash_requires_a_grant_for_the_remaining_selection() {
    let mut provider = InMemoryProvider::new();
    let keep = provider
        .insert_file(&Location::parse("keep.txt").unwrap(), b"keep")
        .unwrap();
    let removed = provider
        .insert_file(&Location::parse("remove.txt").unwrap(), b"remove")
        .unwrap();
    let rights = CapabilitySet::from_grants(
        [CapabilityRight::Enumerate, CapabilityRight::Delete]
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let mut service = FilesService::new(provider, rights);
    let mut files = FilesApp::new(Location::root());
    let (scope, execution, removed_object, mut context) = context_fixture();
    let kept_object = ObjectRevision {
        object: ObjectId(304),
        ..removed_object
    };
    let mut publish_and_read = |files: &FilesApp, mapped, permitted| {
        files
            .publish_context(&mut FixturePublisher {
                session: &mut context,
                execution,
                mapped,
            })
            .unwrap();
        context
            .acquire(ContextFields::Objects, |owner, target| {
                owner == scope
                    && (target == ContextTarget::Application
                        || target == ContextTarget::Selection(permitted))
            })
            .unwrap()
            .context
            .selection
    };

    files.refresh(&mut service).unwrap();
    files.state.select(keep.id, false).unwrap();
    files.state.select(removed.id, true).unwrap();
    assert_eq!(
        publish_and_read(&files, (removed.id, removed_object), removed_object),
        Some(removed_object)
    );
    service.trash(&removed, nagi_files::Actor::User).unwrap();
    files.refresh(&mut service).unwrap();
    assert_eq!(files.state.focused, Some(keep.id));
    assert_eq!(files.context_snapshot().selected_resources, [keep.id]);
    assert_eq!(
        publish_and_read(&files, (keep.id, kept_object), removed_object),
        None
    );
    assert_eq!(
        publish_and_read(&files, (keep.id, kept_object), kept_object),
        Some(kept_object)
    );
}

#[test]
fn files_reopen_keeps_the_logical_session_but_requires_a_new_live_selection() {
    let mut provider = InMemoryProvider::new();
    let resource = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"report")
        .unwrap();
    let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, rights);
    let mut original_files = FilesApp::new(Location::root());
    let (scope, original_execution, object, mut original_context) = context_fixture();
    original_files.refresh(&mut service).unwrap();
    original_files.state.select(resource.id, false).unwrap();
    original_files
        .publish_context(&mut FixturePublisher {
            session: &mut original_context,
            execution: original_execution,
            mapped: (resource.id, object),
        })
        .unwrap();
    let saved = original_context.checkpoint();
    drop(original_context);
    let replacement_execution = ExecutionInstanceId(305);
    let mut resumed = ContextSession::resume(saved, scope, replacement_execution).unwrap();
    let allow = |owner, target| {
        owner == scope
            && (target == ContextTarget::Application || target == ContextTarget::Selection(object))
    };

    let mut files = FilesApp::new(Location::root());
    files.refresh(&mut service).unwrap();
    assert!(original_files
        .publish_context(&mut FixturePublisher {
            session: &mut resumed,
            execution: original_execution,
            mapped: (resource.id, object),
        })
        .is_err());
    for selected in [false, true] {
        if selected {
            files.state.select(resource.id, false).unwrap();
        }
        files
            .publish_context(&mut FixturePublisher {
                session: &mut resumed,
                execution: replacement_execution,
                mapped: (resource.id, object),
            })
            .unwrap();
        let view = resumed.acquire(ContextFields::Objects, allow).unwrap();
        assert_eq!(view.session, saved);
        assert_eq!(view.context.selection, selected.then_some(object));
    }
}

#[test]
fn files_context_does_not_carry_a_selection_to_another_folder_with_the_same_name() {
    let mut provider = InMemoryProvider::new();
    let archive = Location::parse("archive").unwrap();
    provider.insert_folder(&archive).unwrap();
    let original = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"first")
        .unwrap();
    let other = provider
        .insert_file(&Location::parse("archive/report.txt").unwrap(), b"second")
        .unwrap();
    let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, rights);
    let mut files = FilesApp::new(Location::root());
    let (scope, execution, object, mut context) = context_fixture();
    let mut publisher = FixturePublisher {
        session: &mut context,
        execution,
        mapped: (original.id, object),
    };
    let allow = |owner, target| {
        owner == scope
            && (target == ContextTarget::Application || target == ContextTarget::Selection(object))
    };
    files.refresh(&mut service).unwrap();
    files.state.select(original.id, false).unwrap();
    files.publish_context(&mut publisher).unwrap();
    assert_eq!(
        publisher
            .session
            .acquire(ContextFields::Objects, allow)
            .unwrap()
            .context
            .selection,
        Some(object)
    );

    files.navigate(&mut service, archive.clone()).unwrap();
    assert_eq!(files.context_snapshot().current_location, archive);
    assert!(files.state.selected.is_empty());
    files.state.select(other.id, false).unwrap();
    files.publish_context(&mut publisher).unwrap();
    assert_eq!(
        publisher
            .session
            .acquire(ContextFields::Objects, allow)
            .unwrap()
            .context,
        PublishedContext::default()
    );

    assert!(files.navigate_parent(&mut service).unwrap());
    assert_eq!(files.state.focused, None);
    files.publish_context(&mut publisher).unwrap();
    assert_eq!(
        publisher
            .session
            .acquire(ContextFields::Objects, allow)
            .unwrap()
            .context,
        PublishedContext::default()
    );
}

#[test]
fn files_selection_requires_owner_mapping_and_a_fresh_context_read_grant() {
    let mut provider = InMemoryProvider::new();
    let known = provider
        .insert_file(&Location::parse("mapped.txt").unwrap(), b"mapped")
        .unwrap();
    let unmapped = provider
        .insert_file(&Location::parse("local.txt").unwrap(), b"local")
        .unwrap();
    let grants = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, grants);
    let mut files = FilesApp::new(Location::root());
    files.refresh(&mut service).unwrap();

    let scope = AppScope {
        profile: NonZeroU64::MIN,
        app: AppId(100),
    };
    let logical = AppSessionId(101);
    let first = ExecutionInstanceId(102);
    let second = ExecutionInstanceId(103);
    let object = ObjectRevision {
        object: ObjectId(104),
        revision: NonZeroU64::MIN,
    };
    let mapped = (known.id, object);
    let mut context = ContextSession::open(scope, logical, first);
    let allow_selection = |owner, target| {
        owner == scope
            && (target == ContextTarget::Application || target == ContextTarget::Selection(object))
    };
    let app_only = |owner, target| owner == scope && target == ContextTarget::Application;

    files.state.select(known.id, false).unwrap();
    files
        .publish_context(&mut FixturePublisher {
            session: &mut context,
            execution: first,
            mapped,
        })
        .unwrap();
    assert_eq!(
        context
            .acquire(ContextFields::Objects, allow_selection)
            .unwrap()
            .context
            .selection,
        Some(object)
    );
    assert_eq!(
        context
            .acquire(ContextFields::Objects, app_only)
            .unwrap()
            .context,
        PublishedContext::default()
    );

    files.state.select(unmapped.id, true).unwrap();
    files
        .publish_context(&mut FixturePublisher {
            session: &mut context,
            execution: first,
            mapped,
        })
        .unwrap();
    assert_eq!(
        context
            .acquire(ContextFields::Objects, allow_selection)
            .unwrap()
            .context,
        PublishedContext::default()
    );

    let mut reopened = ContextSession::resume(context.checkpoint(), scope, second).unwrap();
    files.state.select(known.id, false).unwrap();
    assert_eq!(
        files.publish_context(&mut FixturePublisher {
            session: &mut reopened,
            execution: first,
            mapped
        }),
        Err(format!("{:?}", ContextError::StaleExecution))
    );
    assert_eq!(
        reopened
            .acquire(ContextFields::Objects, allow_selection)
            .unwrap()
            .context,
        PublishedContext::default()
    );
    files
        .publish_context(&mut FixturePublisher {
            session: &mut reopened,
            execution: second,
            mapped,
        })
        .unwrap();
    assert_eq!(
        reopened
            .acquire(ContextFields::Objects, allow_selection)
            .unwrap()
            .context
            .selection,
        Some(object)
    );
}

#[test]
fn files_context_tracks_the_same_resource_across_rename_save_and_replacement() {
    let mut provider = InMemoryProvider::new();
    let original = provider
        .insert_file(&Location::parse("first.txt").unwrap(), b"mapped")
        .unwrap();
    provider
        .insert_file(&Location::parse("second.txt").unwrap(), b"another file")
        .unwrap();
    let grants = CapabilitySet::from_grants(
        [
            CapabilityRight::Enumerate,
            CapabilityRight::Rename,
            CapabilityRight::Write,
            CapabilityRight::Delete,
        ]
        .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let mut service = FilesService::new(provider, grants);
    let mut files = FilesApp::new(Location::root());
    files.refresh(&mut service).unwrap();
    files.state.select(original.id, false).unwrap();

    let renamed = service
        .rename(
            &original,
            &nagi_files::FileName::parse("third.txt").unwrap(),
            nagi_files::Actor::User,
        )
        .unwrap()
        .0;
    files.refresh(&mut service).unwrap();
    assert_eq!(files.state.entries[0].name.as_str(), "second.txt");
    assert_eq!(files.state.focused, Some(original.id));
    assert_eq!(renamed.id, original.id);

    let scope = AppScope {
        profile: NonZeroU64::MIN,
        app: AppId(200),
    };
    let execution = ExecutionInstanceId(202);
    let mut context = ContextSession::open(scope, AppSessionId(201), execution);
    let object = ObjectRevision {
        object: ObjectId(203),
        revision: NonZeroU64::MIN,
    };
    files
        .publish_context(&mut FixturePublisher {
            session: &mut context,
            execution,
            mapped: (original.id, object),
        })
        .unwrap();
    let allows_object = |owner, target| {
        owner == scope
            && (target == ContextTarget::Application || target == ContextTarget::Selection(object))
    };
    assert_eq!(
        context
            .acquire(ContextFields::Objects, allows_object)
            .unwrap()
            .context
            .selection,
        Some(object)
    );
    let (updated, _) = service
        .write_file(&renamed, b"updated", nagi_files::Actor::User)
        .unwrap();
    files.refresh(&mut service).unwrap();
    assert_eq!(files.state.focused, Some(original.id));
    assert_eq!(updated.id, original.id);

    let current = ObjectRevision {
        revision: NonZeroU64::new(2).unwrap(),
        ..object
    };
    files
        .publish_context(&mut FixturePublisher {
            session: &mut context,
            execution,
            mapped: (updated.id, current),
        })
        .unwrap();
    assert_eq!(
        context
            .acquire(ContextFields::Objects, allows_object)
            .unwrap()
            .context,
        PublishedContext::default()
    );
    let allows_current = |owner, target| {
        owner == scope
            && (target == ContextTarget::Application || target == ContextTarget::Selection(current))
    };
    assert_eq!(
        context
            .acquire(ContextFields::Objects, allows_current)
            .unwrap()
            .context
            .selection,
        Some(current)
    );
    service.trash(&updated, nagi_files::Actor::User).unwrap();
    let replacement = service
        .provider_mut()
        .insert_file(&updated.child_location(), b"different object")
        .unwrap();
    assert_ne!(replacement.id, updated.id);
    files.refresh(&mut service).unwrap();
    assert!(files.state.selected.is_empty());
    assert_eq!(files.state.focused, None);
    files.state.select(replacement.id, false).unwrap();
    files
        .publish_context(&mut FixturePublisher {
            session: &mut context,
            execution,
            mapped: (updated.id, current),
        })
        .unwrap();
    assert_eq!(
        context
            .acquire(ContextFields::Objects, allows_current)
            .unwrap()
            .context,
        PublishedContext::default()
    );
}
