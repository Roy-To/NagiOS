//! M20.02: the core reads only the context an app explicitly publishes. It has
//! no path into the app's own state, so later unpublished changes, file names,
//! folder paths and contents stay inside the app.

use nagi_app_context_contract::{
    AppScope, ContextFields, ContextSession, ContextTarget, ObjectRevision, PublishedContext,
};
use nagi_files::{
    CapabilityGrant, CapabilityRight, CapabilitySet, ContextPublisher, FilesApp,
    FilesContextSnapshot, FilesService, InMemoryProvider, Location, ResourceId,
};
use nagi_model::{AppId, AppSessionId, ExecutionInstanceId, ObjectId};
use std::num::NonZeroU64;

const PRIVATE_NAME: &str = "salary-review-2027.txt";
const PRIVATE_FOLDER: &str = "hr-private";
const PRIVATE_CONTENTS: &[u8] = b"private numbers that only the app may read";

/// Stand-in for the trusted owner's mapping from the app's resource to a
/// platform object. It forwards only the mapped object revision.
struct OwnerMapping<'a> {
    session: &'a mut ContextSession,
    execution: ExecutionInstanceId,
    mapped: Vec<(ResourceId, ObjectRevision)>,
    seen: Vec<FilesContextSnapshot>,
}

impl ContextPublisher for OwnerMapping<'_> {
    fn publish(&mut self, snapshot: &FilesContextSnapshot) -> Result<(), String> {
        self.seen.push(snapshot.clone());
        let selection = snapshot.focused_resource.and_then(|focused| {
            self.mapped
                .iter()
                .find(|(resource, _)| *resource == focused)
                .map(|(_, object)| *object)
        });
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

fn revision(object: u64) -> ObjectRevision {
    ObjectRevision {
        object: ObjectId(object),
        revision: NonZeroU64::MIN,
    }
}

#[test]
fn the_core_sees_only_the_last_explicit_publication() {
    let mut provider = InMemoryProvider::new();
    provider
        .insert_folder(&Location::parse(PRIVATE_FOLDER).unwrap())
        .unwrap();
    let private = provider
        .insert_file(
            &Location::parse(&format!("{PRIVATE_FOLDER}/{PRIVATE_NAME}")).unwrap(),
            PRIVATE_CONTENTS,
        )
        .unwrap();
    let other = provider
        .insert_file(
            &Location::parse(&format!("{PRIVATE_FOLDER}/notes.txt")).unwrap(),
            b"other",
        )
        .unwrap();
    let rights = CapabilitySet::from_grants(
        [CapabilityRight::Read, CapabilityRight::Enumerate]
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let mut service = FilesService::new(provider, rights);
    let mut files = FilesApp::new(Location::parse(PRIVATE_FOLDER).unwrap());
    files.refresh(&mut service).unwrap();
    // The app holds private state: the folder it shows and a file's bytes.
    assert_eq!(
        service.read_file(&private.child_location()).unwrap(),
        PRIVATE_CONTENTS
    );

    let scope = AppScope {
        profile: NonZeroU64::MIN,
        app: AppId(400),
    };
    let execution = ExecutionInstanceId(402);
    let mut context = ContextSession::open(scope, AppSessionId(401), execution);
    let mut owner = OwnerMapping {
        session: &mut context,
        execution,
        mapped: vec![(private.id, revision(403)), (other.id, revision(404))],
        seen: Vec::new(),
    };

    files.state.select(private.id, false).unwrap();
    files.publish_context(&mut owner).unwrap();
    let published = owner.seen.pop().unwrap();
    assert_eq!(published.focused_resource, Some(private.id));

    // The app changes its selection but does not publish. The core keeps
    // seeing the published value because it never reads the app's state.
    files.state.select(other.id, false).unwrap();
    assert_eq!(files.context_snapshot().focused_resource, Some(other.id));
    let allow_all = |owner_scope: AppScope, _target: ContextTarget| owner_scope == scope;
    let view = context.acquire(ContextFields::Objects, allow_all).unwrap();
    assert_eq!(view.context.selection, Some(revision(403)));
    assert_eq!(view.context.document, None);
    assert_eq!(view.session.scope, scope);

    // Nothing in what the core holds or returns names the file, its folder,
    // or the bytes the app read.
    let held = format!("{view:?}");
    for private_text in [PRIVATE_NAME, PRIVATE_FOLDER] {
        assert!(!held.contains(private_text), "{held}");
    }
    assert!(!held.contains(std::str::from_utf8(PRIVATE_CONTENTS).unwrap()));

    // Only an explicit publish from the live execution updates the view.
    let mut owner = OwnerMapping {
        session: &mut context,
        execution,
        mapped: vec![(private.id, revision(403)), (other.id, revision(404))],
        seen: Vec::new(),
    };
    files.publish_context(&mut owner).unwrap();
    let view = context.acquire(ContextFields::Objects, allow_all).unwrap();
    assert_eq!(view.context.selection, Some(revision(404)));
}

#[test]
fn application_scope_reads_disclose_no_app_state_at_all() {
    let mut provider = InMemoryProvider::new();
    let private = provider
        .insert_file(&Location::parse(PRIVATE_NAME).unwrap(), PRIVATE_CONTENTS)
        .unwrap();
    let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, rights);
    let mut files = FilesApp::new(Location::root());
    files.refresh(&mut service).unwrap();
    files.state.select(private.id, false).unwrap();

    let scope = AppScope {
        profile: NonZeroU64::MIN,
        app: AppId(410),
    };
    let execution = ExecutionInstanceId(412);
    let mut context = ContextSession::open(scope, AppSessionId(411), execution);
    files
        .publish_context(&mut OwnerMapping {
            session: &mut context,
            execution,
            mapped: vec![(private.id, revision(413))],
            seen: Vec::new(),
        })
        .unwrap();

    // A reader allowed only the application field learns the session and
    // nothing of the published objects, let alone the app's own state.
    let view = context
        .acquire(ContextFields::Application, |owner, target| {
            owner == scope && target == ContextTarget::Application
        })
        .unwrap();
    assert_eq!(view.context, PublishedContext::default());
    let held = format!("{view:?}");
    assert!(!held.contains(PRIVATE_NAME), "{held}");

    // After the app's execution detaches, the core cannot fall back to any
    // retained app state.
    context.detach(execution).unwrap();
    assert!(context
        .acquire(ContextFields::Objects, |owner, _| owner == scope)
        .is_err());
}
