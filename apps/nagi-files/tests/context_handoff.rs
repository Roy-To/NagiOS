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
