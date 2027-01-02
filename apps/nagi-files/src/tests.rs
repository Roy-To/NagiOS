use std::fs::{self, File};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::localization::{self, Locale};
use crate::{
    render_three_pane, ActivityEvent, ActivityOutcome, ActivitySink, Actor, CancellationToken,
    CapabilityAuthorizer, CapabilityGrant, CapabilityRight, CapabilitySet, CheckpointHook,
    ContextPublisher, EntryKind, FileName, FilesActionApi, FilesActionCall, FilesActionResponse,
    FilesApp, FilesCanvas, FilesCanvasRect, FilesComponent, FilesContextSnapshot, FilesErrorKind,
    FilesSearchProvider, FilesService, FilesystemProvider, HookStatus, InMemoryProvider, Location,
    OperationKind, OperationOutcome, PermissionDecision, Reversibility, SandboxProvider, Tag,
    WaybackCheckpointRequest, WorkspaceReferenceSink,
};
use nagi_ui::{ColorRole, TypeRole};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

pub(super) struct TempSandbox(PathBuf);

impl TempSandbox {
    pub(super) fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nagi-files-test-{}-{stamp}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("create isolated test sandbox");
        Self(path)
    }

    pub(super) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempSandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct FilesComponentCanvas {
    texts: Vec<String>,
    text_bounds: Vec<FilesCanvasRect>,
    selected_rows: usize,
    selected_row_bounds: Vec<FilesCanvasRect>,
    focused_row_bounds: Vec<FilesCanvasRect>,
}

impl FilesCanvas for FilesComponentCanvas {
    fn fill_rect(&mut self, bounds: FilesCanvasRect, color: ColorRole) {
        if color == ColorRole::Selection {
            self.selected_rows += 1;
            self.selected_row_bounds.push(bounds);
        }
    }

    fn frame_rect(&mut self, bounds: FilesCanvasRect, color: ColorRole) {
        if color == ColorRole::Focus {
            self.focused_row_bounds.push(bounds);
        }
    }

    fn text(
        &mut self,
        bounds: FilesCanvasRect,
        value: &str,
        _typography: TypeRole,
        _color: ColorRole,
    ) {
        self.text_bounds.push(bounds);
        self.texts.push(value.to_owned());
    }
}

fn full_capabilities() -> CapabilitySet {
    CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Create),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Write),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Rename),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Move),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Delete),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Restore),
        CapabilityGrant::allow(Location::root(), CapabilityRight::PermanentDelete),
        CapabilityGrant::allow(Location::root(), CapabilityRight::SetMetadata),
        CapabilityGrant::allow(Location::root(), CapabilityRight::WorkspaceReference),
    ])
}

fn memory_service() -> FilesService<InMemoryProvider, CapabilitySet> {
    FilesService::new(InMemoryProvider::new(), full_capabilities())
}

#[derive(Default)]
struct ScopedProbeProvider {
    inner: InMemoryProvider,
    list_error: Option<(Location, FilesErrorKind)>,
    metadata_error: Option<(Location, FilesErrorKind)>,
    scopes: Arc<AtomicU64>,
    primitive_calls: Arc<AtomicU64>,
    fail_after: Option<FailAfterApplying>,
    applied_mutations: Arc<AtomicU64>,
    mutation_calls: Arc<AtomicU64>,
}

// Inject a failure after an in-memory mutation has applied, as at a failed
// persistence or readback boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FailAfterApplying {
    Create,
    /// Fails before anything is applied.
    CreateWithoutRoom,
    Copy,
    Rename,
    Move,
    Trash,
    Restore,
}

impl FilesystemProvider for ScopedProbeProvider {
    fn with_operation_scope<R>(
        &mut self,
        _token: &crate::FilesOperationScopeToken,
        operation: impl FnOnce(&mut dyn FilesystemProvider) -> Result<R, crate::FilesError>,
    ) -> Result<R, crate::FilesError>
    where
        Self: Sized,
    {
        self.scopes.fetch_add(1, Ordering::Relaxed);
        if !matches!(
            self.inner.availability(),
            crate::ProviderAvailability::Available
        ) {
            return Err(crate::FilesError::new(FilesErrorKind::ProviderUnavailable));
        }
        operation(self)
    }

    fn availability(&self) -> crate::ProviderAvailability {
        self.inner.availability()
    }

    fn list(&self, location: &Location) -> Result<Vec<crate::FileEntry>, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        if let Some((_, kind)) = self.list_error.as_ref().filter(|(path, _)| path == location) {
            return Err(crate::FilesError::new(*kind).at(location.clone()));
        }
        self.inner.list(location)
    }

    fn metadata(&self, location: &Location) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        if let Some((path, kind)) = &self.metadata_error {
            if path == location {
                return Err(crate::FilesError::new(*kind).at(location.clone()));
            }
        }
        self.inner.metadata(location)
    }

    fn read_file(
        &self,
        location: &Location,
        max_bytes: usize,
    ) -> Result<Vec<u8>, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.read_file(location, max_bytes)
    }

    fn write_file(
        &mut self,
        location: &Location,
        contents: &[u8],
    ) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        // Model a failed fsync after new bytes have become visible.
        self.inner.write_file(location, contents)?;
        Err(crate::FilesError::new(FilesErrorKind::PartialFailure).at(location.clone()))
    }

    fn create_folder(
        &mut self,
        parent: &Location,
        name: &FileName,
    ) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.mutation_calls.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::CreateWithoutRoom) {
            return Err(crate::FilesError::new(FilesErrorKind::StorageFull));
        }
        let entry = self.inner.create_folder(parent, name)?;
        self.applied_mutations.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::Create) {
            return Err(crate::FilesError::new(FilesErrorKind::PartialFailure));
        }
        Ok(entry)
    }

    fn rename(
        &mut self,
        source: &Location,
        name: &FileName,
    ) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.mutation_calls.fetch_add(1, Ordering::Relaxed);
        let entry = self.inner.rename(source, name)?;
        self.applied_mutations.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::Rename) {
            return Err(crate::FilesError::new(crate::FilesErrorKind::ProviderFailure));
        }
        Ok(entry)
    }

    fn copy(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
        cancellation: &CancellationToken,
    ) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.mutation_calls.fetch_add(1, Ordering::Relaxed);
        let entry = self.inner.copy(source, destination, name, cancellation)?;
        self.applied_mutations.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::Copy) {
            return Err(
                crate::FilesError::new(FilesErrorKind::PartialFailure).at(entry.child_location())
            );
        }
        Ok(entry)
    }

    fn move_item(
        &mut self,
        source: &Location,
        destination: &Location,
        name: &FileName,
    ) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.mutation_calls.fetch_add(1, Ordering::Relaxed);
        let entry = self.inner.move_item(source, destination, name)?;
        self.applied_mutations.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::Move) {
            return Err(crate::FilesError::new(crate::FilesErrorKind::ProviderFailure));
        }
        Ok(entry)
    }

    fn trash(&mut self, source: &Location) -> Result<crate::TrashEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.mutation_calls.fetch_add(1, Ordering::Relaxed);
        let entry = self.inner.trash(source)?;
        self.applied_mutations.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::Trash) {
            return Err(crate::FilesError::new(
                crate::FilesErrorKind::PartialFailure,
            ));
        }
        Ok(entry)
    }

    fn list_trash(&self) -> Result<Vec<crate::TrashEntry>, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.list_trash()
    }

    fn restore(&mut self, id: crate::ResourceId) -> Result<crate::FileEntry, crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.mutation_calls.fetch_add(1, Ordering::Relaxed);
        let entry = self.inner.restore(id)?;
        self.applied_mutations.fetch_add(1, Ordering::Relaxed);
        if self.fail_after == Some(FailAfterApplying::Restore) {
            return Err(crate::FilesError::new(
                crate::FilesErrorKind::PartialFailure,
            ));
        }
        Ok(entry)
    }

    fn permanently_delete(&mut self, id: crate::ResourceId) -> Result<(), crate::FilesError> {
        self.primitive_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.permanently_delete(id)
    }
}

#[cfg(unix)]
#[test]
fn ordinary_files_dispatch_cannot_permanently_delete() {
    use crate::owner_channel::{dispatch, Reply, Request};

    let mut service = memory_service();
    let target = service
        .provider_mut()
        .insert_file(&Location::parse("keep.txt").unwrap(), b"retained")
        .unwrap();
    let (trashed, _) = service.trash(&target, Actor::User).unwrap();
    assert!(matches!(
        dispatch(
            &mut service,
            Request::RequestPermanentDelete { trash_id: trashed.id.to_string() }
        ),
        Reply::Rejected
    ));
    assert_eq!(service.list_trash().unwrap(), vec![trashed]);
}

#[test]
fn rejected_storage_scope_spends_a_permanent_delete_confirmation() {
    let mut provider = ScopedProbeProvider::default();
    let entry = provider
        .inner
        .insert_file(&Location::parse("confirm.txt").unwrap(), b"retain")
        .unwrap();
    let mut service = FilesService::new(provider, full_capabilities());
    let (trashed, _) = service.trash(&entry, Actor::User).unwrap();
    let confirmation = service.request_permanent_delete(trashed.id).unwrap();
    let observed = service.provider().primitive_calls.load(Ordering::Relaxed);

    service.provider_mut().inner.set_unavailable("scope refused");
    assert_eq!(
        service
            .confirm_permanent_delete(confirmation.clone(), Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::ProviderUnavailable
    );
    assert_eq!(
        service.provider().primitive_calls.load(Ordering::Relaxed),
        observed
    );

    service.provider_mut().inner.set_available();
    assert_eq!(
        service
            .confirm_permanent_delete(confirmation, Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::InvalidConfirmation
    );
    assert_eq!(
        service.provider().primitive_calls.load(Ordering::Relaxed),
        observed
    );

    let (restored, _) = service.restore(trashed.id, Actor::User).unwrap();
    assert_eq!(
        service.open_file(&restored, Actor::User).unwrap().0,
        b"retain"
    );
}

#[test]
fn one_service_operation_uses_one_scope_for_multiple_provider_calls() {
    let mut inner = InMemoryProvider::new();
    let source = Location::parse("source.txt").unwrap();
    let entry = inner.insert_file(&source, b"scope test").unwrap();
    let scopes = Arc::new(AtomicU64::new(0));
    let primitive_calls = Arc::new(AtomicU64::new(0));
    let provider = ScopedProbeProvider {
        list_error: None,
        metadata_error: None,
        inner,
        scopes: Arc::clone(&scopes),
        primitive_calls: Arc::clone(&primitive_calls),
        fail_after: None,
        applied_mutations: Arc::new(AtomicU64::new(0)),
        mutation_calls: Arc::new(AtomicU64::new(0)),
    };
    let mut service = FilesService::new(provider, full_capabilities());

    service
        .copy(
            &entry,
            &Location::root(),
            &FileName::parse("copy.txt").unwrap(),
            Actor::User,
            &CancellationToken::new(),
        )
        .unwrap();

    assert_eq!(scopes.load(Ordering::Relaxed), 1);
    assert_eq!(primitive_calls.load(Ordering::Relaxed), 2);
}

#[cfg(unix)]
#[test]
fn only_a_new_item_that_found_the_storage_full_is_observed() {
    use crate::owner_channel::{dispatch_observing_full_storage, Reply, Request};

    let allowed = full_capabilities;
    let denied = || CapabilitySet::from_grants([]);
    let without_room = Some(FailAfterApplying::CreateWithoutRoom);
    for (fail_after, rights, observed, uncertain) in [
        (without_room, allowed(), true, true),
        (without_room, denied(), false, false),
        (Some(FailAfterApplying::Create), allowed(), false, true),
        (None, allowed(), false, false),
    ] {
        let provider = ScopedProbeProvider {
            inner: InMemoryProvider::new(),
            fail_after,
            ..ScopedProbeProvider::default()
        };
        let mut service = FilesService::new(provider, rights);
        let mut found_no_room = false;
        let reply = dispatch_observing_full_storage(
            &mut service,
            Request::Create {
                parent: String::new(),
                name: "folder".into(),
            },
            None,
            &mut || Ok(()),
            &mut || found_no_room = true,
        );
        assert_eq!(found_no_room, observed, "{fail_after:?}");
        // The app gets the answer it got before the cause was named.
        assert_eq!(
            matches!(reply, Reply::ReconciliationRequired),
            uncertain,
            "{fail_after:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn owner_channel_distinguishes_uncertain_create_from_denial_and_conflict() {
    use crate::owner_channel::{dispatch, Reply, Request};

    let applied = Arc::new(AtomicU64::new(0));
    let calls = Arc::new(AtomicU64::new(0));
    let provider = || ScopedProbeProvider {
        inner: InMemoryProvider::new(),
        fail_after: Some(FailAfterApplying::Create),
        applied_mutations: Arc::clone(&applied),
        mutation_calls: Arc::clone(&calls),
        ..ScopedProbeProvider::default()
    };
    let request = || Request::Create {
        parent: String::new(),
        name: "folder".into(),
    };
    let mut denied = FilesService::new(provider(), CapabilitySet::from_grants([]));
    assert!(matches!(dispatch(&mut denied, request()), Reply::Rejected));
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let activity = ActivityRecorder::default();
    let recorded = activity.0.clone();
    let mut service = FilesService::new(provider(), full_capabilities()).with_activity_sink(activity);
    let reply = dispatch(&mut service, request());
    assert!(matches!(&reply, Reply::ReconciliationRequired));
    assert_eq!(
        serde_json::to_string(&reply).unwrap(),
        r#"{"result":"reconciliation_required"}"#
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(applied.load(Ordering::Relaxed), 1);
    assert_eq!(
        service.list(&Location::root()).unwrap()[0].name.as_str(),
        "folder"
    );

    {
        let events = recorded.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].result, ActivityOutcome::Started);
    }
    assert!(matches!(dispatch(&mut service, request()), Reply::Rejected));
    assert_eq!(applied.load(Ordering::Relaxed), 1);
}

#[cfg(unix)]
#[test]
fn owner_channel_reconciles_copy_and_duplicate_partial_failure() {
    use crate::owner_channel::{dispatch, Reference, Reply, Request};

    for duplicate in [false, true] {
        let mut inner = InMemoryProvider::new();
        let location = Location::parse("document.txt").unwrap();
        let source = inner.insert_file(&location, b"kept").unwrap();
        let applied_mutations = Arc::new(AtomicU64::new(0));
        let mutation_calls = Arc::new(AtomicU64::new(0));
        let provider = ScopedProbeProvider {
            inner,
            list_error: None,
            metadata_error: None,
            scopes: Arc::new(AtomicU64::new(0)),
            primitive_calls: Arc::new(AtomicU64::new(0)),
            fail_after: Some(FailAfterApplying::Copy),
            applied_mutations: Arc::clone(&applied_mutations),
            mutation_calls: Arc::clone(&mutation_calls),
        };
        let activity = ActivityRecorder::default();
        let recorded = activity.0.clone();
        let mut service =
            FilesService::new(provider, full_capabilities()).with_activity_sink(activity);
        let resource = Reference {
            location: location.as_str().into(),
            id: source.id.to_string(),
        };
        let request = if duplicate {
            Request::Duplicate { resource }
        } else {
            Request::Copy {
                resource,
                destination: String::new(),
                name: "copied.txt".into(),
            }
        };

        assert!(matches!(
            dispatch(&mut service, request),
            Reply::ReconciliationRequired
        ));
        assert_eq!(mutation_calls.load(Ordering::Relaxed), 1);
        assert_eq!(applied_mutations.load(Ordering::Relaxed), 1);

        {
            let events = recorded.lock().unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].actor, Actor::App);
            assert_eq!(events[0].result, ActivityOutcome::Started);
            assert_eq!(events[0].target_resources, [source.id]);
        }

        let entries = service.list(&Location::root()).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|entry| entry.id == source.id));
        for entry in &entries {
            assert_eq!(service.open_file(entry, Actor::App).unwrap().0, b"kept");
        }
    }
}

#[cfg(unix)]
#[test]
fn owner_channel_reports_trash_partial_failure_without_rejecting_or_retrying() {
    let mut inner = InMemoryProvider::new();
    let location = Location::parse("document.txt").unwrap();
    let entry = inner.insert_file(&location, b"kept").unwrap();
    let applied_mutations = Arc::new(AtomicU64::new(0));
    let mutation_calls = Arc::new(AtomicU64::new(0));
    let provider = ScopedProbeProvider {
        inner,
        scopes: Arc::new(AtomicU64::new(0)),
        primitive_calls: Arc::new(AtomicU64::new(0)),
        list_error: None,
        metadata_error: None,
        fail_after: Some(FailAfterApplying::Trash),
        applied_mutations: Arc::clone(&applied_mutations),
        mutation_calls: Arc::clone(&mutation_calls),
    };
    let mut service = FilesService::new(provider, full_capabilities());

    let reply = crate::owner_channel::dispatch(
        &mut service,
        crate::owner_channel::Request::Trash {
            resource: crate::owner_channel::Reference {
                location: location.as_str().into(),
                id: entry.id.to_string(),
            },
        },
    );

    assert!(matches!(
        &reply,
        crate::owner_channel::Reply::ReconciliationRequired
    ));
    assert_eq!(applied_mutations.load(Ordering::Relaxed), 1);
    assert_eq!(mutation_calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        serde_json::to_string(&reply).unwrap(),
        r#"{"result":"reconciliation_required"}"#
    );
}

#[cfg(unix)]
#[test]
fn owner_channel_reports_rename_provider_failure_after_apply_for_reconciliation() {
    let mut inner = InMemoryProvider::new();
    let location = Location::parse("document.txt").unwrap();
    let entry = inner.insert_file(&location, b"kept").unwrap();
    let applied_mutations = Arc::new(AtomicU64::new(0));
    let mutation_calls = Arc::new(AtomicU64::new(0));
    let provider = ScopedProbeProvider {
        inner,
        scopes: Arc::new(AtomicU64::new(0)),
        primitive_calls: Arc::new(AtomicU64::new(0)),
        list_error: None,
        metadata_error: None,
        fail_after: Some(FailAfterApplying::Rename),
        applied_mutations: Arc::clone(&applied_mutations),
        mutation_calls: Arc::clone(&mutation_calls),
    };
    let mut service = FilesService::new(provider, full_capabilities());

    let reply = crate::owner_channel::dispatch(
        &mut service,
        crate::owner_channel::Request::Rename {
            resource: crate::owner_channel::Reference {
                location: location.as_str().into(),
                id: entry.id.to_string(),
            },
            name: "renamed.txt".into(),
        },
    );

    assert!(matches!(
        &reply,
        crate::owner_channel::Reply::ReconciliationRequired
    ));
    assert_eq!(applied_mutations.load(Ordering::Relaxed), 1);
    assert_eq!(mutation_calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        serde_json::to_string(&reply).unwrap(),
        r#"{"result":"reconciliation_required"}"#
    );
}

#[cfg(unix)]
#[test]
fn owner_channel_reports_move_provider_failure_after_apply_for_reconciliation() {
    let mut inner = InMemoryProvider::new();
    let location = Location::parse("document.txt").unwrap();
    let entry = inner.insert_file(&location, b"kept").unwrap();
    let applied_mutations = Arc::new(AtomicU64::new(0));
    let mutation_calls = Arc::new(AtomicU64::new(0));
    let provider = ScopedProbeProvider {
        inner,
        scopes: Arc::new(AtomicU64::new(0)),
        primitive_calls: Arc::new(AtomicU64::new(0)),
        list_error: None,
        metadata_error: None,
        fail_after: Some(FailAfterApplying::Move),
        applied_mutations: Arc::clone(&applied_mutations),
        mutation_calls: Arc::clone(&mutation_calls),
    };
    let mut service = FilesService::new(provider, full_capabilities());

    let reply = crate::owner_channel::dispatch(
        &mut service,
        crate::owner_channel::Request::Move {
            resource: crate::owner_channel::Reference {
                location: location.as_str().into(),
                id: entry.id.to_string(),
            },
            destination: String::new(),
            name: "moved.txt".into(),
        },
    );

    assert!(matches!(
        &reply,
        crate::owner_channel::Reply::ReconciliationRequired
    ));
    assert_eq!(applied_mutations.load(Ordering::Relaxed), 1);
    assert_eq!(mutation_calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        serde_json::to_string(&reply).unwrap(),
        r#"{"result":"reconciliation_required"}"#
    );
}

#[cfg(unix)]
#[test]
fn owner_channel_reports_restore_partial_failure_without_rejecting_or_retrying() {
    let mut inner = InMemoryProvider::new();
    let location = Location::parse("document.txt").unwrap();
    inner.insert_file(&location, b"kept").unwrap();
    let trashed = FilesystemProvider::trash(&mut inner, &location).unwrap();
    let applied_mutations = Arc::new(AtomicU64::new(0));
    let mutation_calls = Arc::new(AtomicU64::new(0));
    let provider = ScopedProbeProvider {
        inner,
        scopes: Arc::new(AtomicU64::new(0)),
        primitive_calls: Arc::new(AtomicU64::new(0)),
        list_error: None,
        metadata_error: None,
        fail_after: Some(FailAfterApplying::Restore),
        applied_mutations: Arc::clone(&applied_mutations),
        mutation_calls: Arc::clone(&mutation_calls),
    };
    let mut service = FilesService::new(provider, full_capabilities());

    let reply = crate::owner_channel::dispatch(
        &mut service,
        crate::owner_channel::Request::Restore {
            trash_id: trashed.id.to_string(),
            destination: None,
            name: None,
        },
    );

    assert!(matches!(
        &reply,
        crate::owner_channel::Reply::ReconciliationRequired
    ));
    assert_eq!(applied_mutations.load(Ordering::Relaxed), 1);
    assert_eq!(mutation_calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        serde_json::to_string(&reply).unwrap(),
        r#"{"result":"reconciliation_required"}"#
    );
}

fn assert_opened_resource(operation: &crate::OperationResult, resource_id: crate::ResourceId) {
    assert_eq!(operation.action_id, "files.open");
    assert_eq!(operation.affected, vec![resource_id]);
}

fn assert_file_bytes(path: impl AsRef<std::path::Path>, expected: &[u8]) {
    let path = path.as_ref();
    let actual = fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    assert_eq!(actual, expected, "persisted bytes at {}", path.display());
}

fn dispatch_preview_input<P, A>(
    line: &str,
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
) -> Result<(), crate::FilesError>
where
    P: FilesystemProvider,
    A: CapabilityAuthorizer,
{
    crate::preview_cli::dispatch_input_line(line, service, app, |_| {}, |_| {})
        .unwrap_or_else(|| panic!("preview input was not handled: {line}"))
}

fn dispatch_preview_input_recording<P, A>(
    line: &str,
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    operations: &mut Vec<crate::OperationResult>,
    displayed_contents: &mut Vec<String>,
) -> Result<(), crate::FilesError>
where
    P: FilesystemProvider,
    A: CapabilityAuthorizer,
{
    crate::preview_cli::dispatch_input_line(
        line,
        service,
        app,
        |operation| operations.push(operation.clone()),
        |contents| displayed_contents.push(contents.to_owned()),
    )
    .unwrap_or_else(|| panic!("preview input was not handled: {line}"))
}

#[derive(Clone, Default)]
struct ActivityRecorder(Arc<Mutex<Vec<ActivityEvent>>>);

impl ActivitySink for ActivityRecorder {
    fn record(&mut self, event: &ActivityEvent) -> Result<(), String> {
        self.0.lock().expect("activity mutex").push(event.clone());
        Ok(())
    }
}

#[derive(Clone, Default)]
struct CheckpointRecorder(Arc<Mutex<Vec<WaybackCheckpointRequest>>>);

impl CheckpointHook for CheckpointRecorder {
    fn checkpoint_before(&mut self, request: &WaybackCheckpointRequest) -> Result<String, String> {
        self.0
            .lock()
            .expect("checkpoint mutex")
            .push(request.clone());
        Ok(format!("checkpoint-{}", request.transaction_id.0))
    }
}

#[derive(Clone, Default)]
struct WorkspaceRecorder(Arc<Mutex<Vec<(String, crate::ResourceId)>>>);

impl WorkspaceReferenceSink for WorkspaceRecorder {
    fn add_reference(
        &mut self,
        workspace_id: &str,
        resource_id: crate::ResourceId,
    ) -> Result<(), String> {
        self.0
            .lock()
            .expect("workspace mutex")
            .push((workspace_id.to_owned(), resource_id));
        Ok(())
    }

    fn remove_reference(
        &mut self,
        workspace_id: &str,
        resource_id: crate::ResourceId,
    ) -> Result<(), String> {
        self.0
            .lock()
            .expect("workspace mutex")
            .retain(|reference| reference != &(workspace_id.to_owned(), resource_id));
        Ok(())
    }
}

#[derive(Default)]
struct ContextRecorder(Option<FilesContextSnapshot>);

impl ContextPublisher for ContextRecorder {
    fn publish(&mut self, context: &FilesContextSnapshot) -> Result<(), String> {
        self.0 = Some(context.clone());
        Ok(())
    }
}

#[test]
fn location_rejects_absolute_drive_and_parent_traversal_but_accepts_unicode() {
    for invalid in ["/outside", "../secret", "a/../secret", "C:/outside", "a\\b"] {
        assert!(Location::parse(invalid).is_err(), "must reject {invalid}");
    }
    assert_eq!(
        Location::parse("資料/日本語.txt").unwrap().as_str(),
        "資料/日本語.txt"
    );
    assert_eq!(Location::parse("a//b/").unwrap().as_str(), "a/b");
}

#[test]
fn files_text_bounds_use_utf8_bytes() {
    let limit = "界".repeat(85);
    assert!(FileName::parse(&limit).is_ok());
    assert_eq!(
        FileName::parse(&format!("{limit}a")).unwrap_err().kind,
        FilesErrorKind::InvalidName,
    );

    let mut service = FilesService::new(InMemoryProvider::new(), CapabilitySet::default());
    let search = FilesSearchProvider::default();
    let limit = format!("{limit}a");
    assert!(search
        .search(&mut service, &Location::root(), &limit, 1)
        .is_ok());
    assert_eq!(
        search
            .search(&mut service, &Location::root(), &format!("{limit}a"), 1)
            .unwrap_err()
            .kind,
        FilesErrorKind::InvalidName,
    );
}

#[test]
fn filename_validation_keeps_unicode_and_rejects_separators() {
    assert_eq!(
        FileName::parse("報告書 2026.txt").unwrap().as_str(),
        "報告書 2026.txt"
    );
    for invalid in ["", ".", "..", "x/y", "x\\y", "C:secret"] {
        assert!(FileName::parse(invalid).is_err(), "must reject {invalid}");
    }
    for invalid in [
        "name:stream",
        "CON",
        "nul.txt",
        "LPT1",
        "trailing.",
        "trailing ",
    ] {
        assert!(
            FileName::parse(invalid).is_err(),
            "must reject host-special name {invalid}"
        );
    }
}

#[test]
fn memory_provider_enumerates_nested_navigation_and_empty_folders() {
    let mut provider = InMemoryProvider::new();
    let documents = provider
        .create_folder(&Location::root(), &FileName::parse("書類").unwrap())
        .unwrap();
    assert!(provider
        .list(&documents.child_location())
        .unwrap()
        .is_empty());
    let nested = documents
        .child_location()
        .join(&FileName::parse("下書き").unwrap());
    provider.insert_folder(&nested).unwrap();
    let file = nested.join(&FileName::parse("こんにちは.txt").unwrap());
    provider.insert_file(&file, b"hello").unwrap();
    assert_eq!(
        provider.list(&nested).unwrap()[0].name.as_str(),
        "こんにちは.txt"
    );
    assert_eq!(
        provider.read_file(&file, crate::MAX_PREVIEW_BYTES).unwrap(),
        b"hello"
    );
}

#[test]
fn memory_copy_move_and_rename_preserve_expected_identity() {
    let mut provider = InMemoryProvider::new();
    let folder = provider
        .create_folder(&Location::root(), &FileName::parse("source").unwrap())
        .unwrap();
    let source = folder
        .child_location()
        .join(&FileName::parse("note.txt").unwrap());
    let original = provider.insert_file(&source, b"contents").unwrap();
    let copied = provider
        .copy(
            &folder.child_location(),
            &Location::root(),
            &FileName::parse("source copy").unwrap(),
            &CancellationToken::new(),
        )
        .unwrap();
    assert_ne!(copied.id, folder.id);
    let copied_file = Location::parse("source copy/note.txt").unwrap();
    assert_eq!(
        provider
            .read_file(&copied_file, crate::MAX_PREVIEW_BYTES)
            .unwrap(),
        b"contents"
    );
    let renamed = provider
        .rename(&source, &FileName::parse("renamed.txt").unwrap())
        .unwrap();
    assert_eq!(renamed.id, original.id);
    let destination = provider
        .create_folder(&Location::root(), &FileName::parse("destination").unwrap())
        .unwrap();
    let moved = provider
        .move_item(
            &Location::parse("source/renamed.txt").unwrap(),
            &destination.child_location(),
            &FileName::parse("renamed.txt").unwrap(),
        )
        .unwrap();
    assert_eq!(moved.id, original.id);
    assert_eq!(
        provider
            .read_file(
                &Location::parse("destination/renamed.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"contents"
    );
}

#[test]
fn memory_copy_cancellation_leaves_no_partial_destination() {
    let mut provider = InMemoryProvider::new();
    provider
        .insert_file(&Location::parse("source.txt").unwrap(), b"data")
        .unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let error = provider
        .copy(
            &Location::parse("source.txt").unwrap(),
            &Location::root(),
            &FileName::parse("copy.txt").unwrap(),
            &token,
        )
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::Cancelled);
    assert_eq!(provider.list(&Location::root()).unwrap().len(), 1);
}

#[test]
fn copy_rejects_a_destination_inside_the_source_without_creating_a_partial_copy() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_folder(&Location::parse("source").unwrap())
        .unwrap();
    let source_destination = Location::parse("source").unwrap();
    let destination = Location::parse("source/nested").unwrap();
    service.provider_mut().insert_folder(&destination).unwrap();

    for (destination, name, target) in [
        (&source_destination, "source", "source/source"),
        (&destination, "copy", "source/nested/copy"),
    ] {
        let error = service
            .copy(
                &source,
                destination,
                &FileName::parse(name).unwrap(),
                Actor::User,
                &CancellationToken::new(),
            )
            .unwrap_err();

        assert_eq!(error.kind, FilesErrorKind::DestinationInsideSource);
        assert_eq!(
            service
                .metadata(&Location::parse(target).unwrap())
                .unwrap_err()
                .kind,
            FilesErrorKind::NotFound
        );
    }
}

#[test]
fn operation_service_enforces_permission_decisions_and_unavailable_provider() {
    let provider = InMemoryProvider::new();
    let mut denied = FilesService::new(provider, CapabilitySet::new());
    assert_eq!(
        denied.list(&Location::root()).unwrap_err().kind,
        FilesErrorKind::PermissionDenied
    );

    let asked = CapabilitySet::from_grants([CapabilityGrant::ask(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(InMemoryProvider::new(), asked);
    assert_eq!(
        service.list(&Location::root()).unwrap_err().kind,
        FilesErrorKind::PermissionRequired
    );

    let unavailable = CapabilitySet::from_grants([CapabilityGrant::unavailable(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(InMemoryProvider::new(), unavailable);
    assert_eq!(
        service.list(&Location::root()).unwrap_err().kind,
        FilesErrorKind::CapabilityUnavailable
    );

    let mut provider = InMemoryProvider::new();
    provider.set_unavailable("test provider offline");
    let mut service = FilesService::new(provider, full_capabilities());
    assert_eq!(
        service.list(&Location::root()).unwrap_err().kind,
        FilesErrorKind::ProviderUnavailable
    );
}

#[test]
fn more_specific_ask_or_deny_overrides_a_broad_capability_grant() {
    let path = Location::parse("private/key.txt").unwrap();
    let asked = CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        CapabilityGrant::ask(Location::parse("private").unwrap(), CapabilityRight::Read),
    ]);
    assert_eq!(
        asked.decide(&crate::CapabilityRequest {
            right: CapabilityRight::Read,
            location: path.clone(),
        }),
        PermissionDecision::Ask
    );
    let denied = CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        CapabilityGrant::deny(Location::parse("private").unwrap(), CapabilityRight::Read),
    ]);
    assert_eq!(
        denied.decide(&crate::CapabilityRequest {
            right: CapabilityRight::Read,
            location: path,
        }),
        PermissionDecision::Deny
    );
}

#[test]
fn operation_service_rejects_out_of_scope_and_forged_resource_handles() {
    let mut provider = InMemoryProvider::new();
    provider
        .insert_file(&Location::parse("inside.txt").unwrap(), b"ok")
        .unwrap();
    let capabilities = CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
        CapabilityGrant::allow(
            Location::parse("inside.txt").unwrap(),
            CapabilityRight::Read,
        ),
        CapabilityGrant::allow(
            Location::parse("inside.txt").unwrap(),
            CapabilityRight::Rename,
        ),
    ]);
    let mut service = FilesService::new(provider, capabilities);
    assert_eq!(
        service
            .metadata(&Location::parse("outside.txt").unwrap())
            .unwrap_err()
            .kind,
        FilesErrorKind::PermissionDenied
    );

    let mut forged = service
        .metadata(&Location::parse("inside.txt").unwrap())
        .unwrap();
    forged.id = crate::ResourceId(9999);
    assert_eq!(
        service
            .rename(
                &forged,
                &FileName::parse("renamed.txt").unwrap(),
                Actor::User
            )
            .unwrap_err()
            .kind,
        FilesErrorKind::Conflict
    );
}

#[test]
fn operation_service_runs_typed_actions_and_reports_missing_hooks() {
    let mut service = memory_service();
    let (folder, result) = service
        .create_folder(
            &Location::root(),
            &FileName::parse("Notes").unwrap(),
            Actor::User,
        )
        .unwrap();
    assert_eq!(result.action_id, OperationKind::CreateFolder.action_id());
    assert_eq!(result.reversibility, Reversibility::Reversible);
    assert_eq!(result.activity, HookStatus::Unavailable);
    assert_eq!(result.checkpoint, HookStatus::Unavailable);
    assert_eq!(
        service.metadata(&folder.child_location()).unwrap().id,
        folder.id
    );
}

#[test]
fn activity_and_wayback_hooks_receive_transaction_and_truthful_reversibility() {
    let activity = ActivityRecorder::default();
    let checkpoints = CheckpointRecorder::default();
    let activity_records = activity.0.clone();
    let checkpoint_records = checkpoints.0.clone();
    let mut service = FilesService::new(InMemoryProvider::new(), full_capabilities())
        .with_activity_sink(activity)
        .with_checkpoint_hook(checkpoints);
    let (_, result) = service
        .create_folder(
            &Location::root(),
            &FileName::parse("folder").unwrap(),
            Actor::Agent,
        )
        .unwrap();
    assert_eq!(result.activity, HookStatus::Recorded);
    assert_eq!(
        result.checkpoint,
        HookStatus::Created(format!("checkpoint-{}", result.transaction_id.0))
    );
    let events = activity_records.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].action_id, "files.create_folder");
    assert_eq!(events[0].result, ActivityOutcome::Started);
    assert_eq!(events[1].result, ActivityOutcome::Succeeded);
    assert_eq!(events[0].transaction_id, result.transaction_id);
    assert_eq!(events[1].transaction_id, result.transaction_id);
    assert!(events[1].reversible);
    drop(events);
    let requests = checkpoint_records.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].transaction_id, result.transaction_id);
    assert_eq!(requests[0].reversibility, Reversibility::Reversible);
}

#[test]
fn failed_rename_and_uncertain_write_do_not_record_success() {
    let mut provider = ScopedProbeProvider::default();
    let source = Location::parse("source.txt").unwrap();
    let occupied = Location::parse("occupied.txt").unwrap();
    let entry = provider.inner.insert_file(&source, b"old").unwrap();
    let other = provider.inner.insert_file(&occupied, b"other").unwrap();
    let activity = ActivityRecorder::default();
    let records = activity.0.clone();
    let mut service = FilesService::new(provider, full_capabilities()).with_activity_sink(activity);

    let rename = service
        .rename(&entry, &other.name, Actor::User)
        .unwrap_err();
    assert_eq!(rename.kind, FilesErrorKind::Conflict);
    let visible = &service.provider().inner;
    assert_eq!(visible.read_file(&source, 32).unwrap(), b"old");
    assert_eq!(visible.read_file(&occupied, 32).unwrap(), b"other");

    let write = service.write_file(&entry, b"new", Actor::User).unwrap_err();
    assert_eq!(write.kind, FilesErrorKind::PartialFailure);
    assert_eq!(
        service.provider().inner.read_file(&source, 32).unwrap(),
        b"new"
    );
    let events = records.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].action_id, "files.rename");
    assert_eq!(events[0].result, ActivityOutcome::Failed(rename.kind));
    assert_eq!(events[1].action_id, "files.write");
    assert_eq!(events[1].result, ActivityOutcome::Failed(write.kind));
}

#[test]
fn checkpoint_failure_is_visible_and_does_not_fake_checkpoint_success() {
    struct BrokenCheckpoint;
    impl CheckpointHook for BrokenCheckpoint {
        fn checkpoint_before(&mut self, _: &WaybackCheckpointRequest) -> Result<String, String> {
            Err("snapshot service down".into())
        }
    }
    let mut service = FilesService::new(InMemoryProvider::new(), full_capabilities())
        .with_checkpoint_hook(BrokenCheckpoint);
    let (folder, result) = service
        .create_folder(
            &Location::root(),
            &FileName::parse("folder").unwrap(),
            Actor::User,
        )
        .unwrap();
    assert_eq!(
        result.checkpoint,
        HookStatus::Failed("snapshot service down".into())
    );
    assert_eq!(
        service.metadata(&folder.child_location()).unwrap().id,
        folder.id
    );

    let item = Location::parse("notes.txt").unwrap();
    let original = service
        .provider_mut()
        .insert_file(&item, b"original")
        .unwrap();
    let (saved, save_result) = service
        .write_file(&original, b"updated", Actor::User)
        .unwrap();
    assert_eq!(save_result.outcome, OperationOutcome::Applied);
    assert_eq!(
        save_result.checkpoint,
        HookStatus::Failed("snapshot service down".into())
    );
    assert_eq!(saved.id, original.id);
    assert_eq!(service.read_file(&item).unwrap(), b"updated");
}

#[test]
fn sandbox_rename_without_read_right_does_not_capture_a_wayback_snapshot() {
    let temp = TempSandbox::new();
    let old = Location::parse("old").unwrap();
    fs::write(temp.path().join(old.as_str()), b"private fixture body").unwrap();
    let mut grants = full_capabilities();
    grants.grant(CapabilityGrant::deny(old, CapabilityRight::Read));

    let reopened =
        rename_without_checkpoint(&temp, grants, "checkpoint read permission unavailable");
    assert_eq!(
        reopened
            .read_file(&Location::parse("new").unwrap(), 1024)
            .unwrap(),
        b"private fixture body"
    );
}

#[test]
fn sandbox_directory_rename_keeps_children_without_claiming_a_wayback_snapshot() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("old")).unwrap();
    fs::write(temp.path().join("old/entry"), b"nested body").unwrap();

    let reopened = rename_without_checkpoint(&temp, full_capabilities(), "regular files only");
    assert_eq!(
        reopened
            .read_file(&Location::parse("new/entry").unwrap(), 1024)
            .unwrap(),
        b"nested body"
    );
}

#[test]
fn sandbox_checkpoint_accepts_a_regular_file_at_the_wayback_capture_limit() {
    use std::io::{Seek, SeekFrom, Write};

    const FILE_SIZE: u64 = 16 * 1024 * 1024;
    struct CheckpointAtLimit {
        expected_id: crate::ResourceId,
        expected_location: Location,
    }

    impl CheckpointHook for CheckpointAtLimit {
        fn checkpoint_before(&mut self, _: &WaybackCheckpointRequest) -> Result<String, String> {
            Err("expected a snapshot of the file".into())
        }

        fn checkpoint_before_with_snapshots(
            &mut self,
            request: &WaybackCheckpointRequest,
            snapshots: &[crate::CheckpointSnapshot],
        ) -> Result<String, String> {
            assert_eq!(request.action_id, "files.rename");
            assert_eq!(snapshots.len(), 1);
            let snapshot = &snapshots[0];
            assert_eq!(snapshot.resource_id, self.expected_id);
            assert_eq!(snapshot.location, self.expected_location);
            assert_eq!(snapshot.contents.len() as u64, FILE_SIZE);
            assert!(snapshot.contents.starts_with(b"synthetic private prefix"));
            assert!(snapshot.contents.ends_with(b"tail"));
            Ok("checkpoint-at-limit".into())
        }
    }

    let sandbox = TempSandbox::new();
    let old = Location::parse("old").unwrap();
    let mut file = File::create(sandbox.path().join(old.as_str())).unwrap();
    file.write_all(b"synthetic private prefix").unwrap();
    file.seek(SeekFrom::Start(FILE_SIZE - 4)).unwrap();
    file.write_all(b"tail").unwrap();
    drop(file);

    let provider = SandboxProvider::new(sandbox.path()).unwrap();
    let original = provider.metadata(&old).unwrap();
    let activity = ActivityRecorder::default();
    let mut service = FilesService::new(provider, full_capabilities())
        .with_checkpoint_hook(CheckpointAtLimit {
            expected_id: original.id,
            expected_location: old,
        })
        .with_activity_sink(activity.clone());

    let (renamed, result) = service
        .rename(&original, &FileName::parse("new").unwrap(), Actor::User)
        .unwrap();
    assert_eq!(renamed.id, original.id);
    assert_eq!(renamed.size_bytes, Some(FILE_SIZE));
    assert_eq!(result.checkpoint, HookStatus::Created("checkpoint-at-limit".into()));
    let events = activity.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].transaction_id, result.transaction_id);
    assert!(!format!("{:?}", events[0]).contains("synthetic private prefix"));
}

#[test]
fn sandbox_rename_preserves_a_file_beyond_the_wayback_capture_limit() {
    use std::io::{Read, Write};

    const FILE_SIZE: u64 = 16 * 1024 * 1024 + 1;
    let temp = TempSandbox::new();
    let mut fixture = File::create(temp.path().join("old")).unwrap();
    fixture.write_all(b"large fixture").unwrap();
    fixture.set_len(FILE_SIZE).unwrap();
    drop(fixture);

    let reopened = rename_without_checkpoint(&temp, full_capabilities(), "FileTooLarge");
    let new = Location::parse("new").unwrap();
    assert_eq!(reopened.metadata(&new).unwrap().size_bytes, Some(FILE_SIZE));
    let mut prefix = [0; b"large fixture".len()];
    File::open(temp.path().join(new.as_str()))
        .unwrap()
        .read_exact(&mut prefix)
        .unwrap();
    assert_eq!(&prefix, b"large fixture");
}

fn rename_without_checkpoint(
    temp: &TempSandbox,
    grants: CapabilitySet,
    expected_refusal: &str,
) -> SandboxProvider {
    let old = Location::parse("old").unwrap();
    let new = Location::parse("new").unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    // A fixture supplies the current reference even when this caller has only
    // permission to rename it. The product service still checks both rights.
    let original = provider.metadata(&old).unwrap();
    let activity = ActivityRecorder::default();
    let checkpoints = CheckpointRecorder::default();
    let mut files = FilesService::new(provider, grants)
        .with_activity_sink(activity.clone())
        .with_checkpoint_hook(checkpoints.clone());
    let (moved, result) = files
        .rename(&original, &FileName::parse("new").unwrap(), Actor::User)
        .unwrap();
    assert_eq!(moved.id, original.id);
    assert!(matches!(
        result.checkpoint, HookStatus::Failed(reason) if reason.contains(expected_refusal)
    ));
    assert!(checkpoints.0.lock().unwrap().is_empty());
    let activity = activity.0.lock().unwrap();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0].transaction_id, result.transaction_id);
    assert_eq!(activity[0].result, ActivityOutcome::Succeeded);
    drop(files);

    let reopened = SandboxProvider::new(temp.path()).unwrap();
    assert_eq!(reopened.metadata(&new).unwrap().id, original.id);
    assert_eq!(
        reopened.metadata(&old).unwrap_err().kind,
        FilesErrorKind::NotFound
    );
    reopened
}

#[test]
fn agent_mutation_fails_closed_when_activity_is_unavailable() {
    let mut service = memory_service();
    let error = service
        .create_folder(
            &Location::root(),
            &FileName::parse("agent-folder").unwrap(),
            Actor::Agent,
        )
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::ActivityUnavailable);
    assert!(service.list(&Location::root()).unwrap().is_empty());
}

#[test]
fn sandbox_agent_move_stops_before_checkpoint_when_activity_rejects_start() {
    struct RefusingActivity;
    impl ActivitySink for RefusingActivity {
        fn record(&mut self, event: &ActivityEvent) -> Result<(), String> {
            assert_eq!(event.result, ActivityOutcome::Started);
            Err("fixture refused the start record".into())
        }
    }

    let temp = TempSandbox::new();
    let source_path = Location::parse("report.txt").unwrap();
    let archive = Location::parse("archive").unwrap();
    fs::write(temp.path().join(source_path.as_str()), b"source bytes").unwrap();
    fs::create_dir(temp.path().join(archive.as_str())).unwrap();
    let checkpoint = CheckpointRecorder::default();
    let mut files = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    )
    .with_activity_sink(RefusingActivity)
    .with_checkpoint_hook(checkpoint.clone());
    let source = files.metadata(&source_path).unwrap();
    let target = archive.join(&source.name);

    let error = files
        .move_item(&source, &archive, &source.name, Actor::Agent)
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::ActivityFailure);
    assert!(checkpoint.0.lock().unwrap().is_empty());
    drop(files);

    let reopened = SandboxProvider::new(temp.path()).unwrap();
    assert_eq!(reopened.metadata(&source_path).unwrap().id, source.id);
    assert_eq!(
        reopened.read_file(&source_path, 32).unwrap(),
        b"source bytes"
    );
    assert_eq!(
        reopened.metadata(&target).unwrap_err().kind,
        FilesErrorKind::NotFound
    );
}

#[test]
fn sandbox_agent_move_collision_records_failure_without_replacing_either_resource() {
    let temp = TempSandbox::new();
    let source_path = Location::parse("report.txt").unwrap();
    let archive = Location::parse("archive").unwrap();
    let occupied_path = Location::parse("archive/report.txt").unwrap();
    fs::create_dir(temp.path().join(archive.as_str())).unwrap();
    fs::write(temp.path().join(source_path.as_str()), b"source bytes").unwrap();
    fs::write(
        temp.path().join(occupied_path.as_str()),
        b"destination bytes",
    )
    .unwrap();
    let activity = ActivityRecorder::default();
    let checkpoint = CheckpointRecorder::default();
    let mut files = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    )
    .with_activity_sink(activity.clone())
    .with_checkpoint_hook(checkpoint.clone());
    let source = files.metadata(&source_path).unwrap();
    let occupied = files.metadata(&occupied_path).unwrap();

    let error = files
        .move_item(&source, &archive, &source.name, Actor::Agent)
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::Conflict);
    drop(files);

    let reopened = SandboxProvider::new(temp.path()).unwrap();
    for (entry, expected) in [
        (&source, b"source bytes".as_slice()),
        (&occupied, b"destination bytes".as_slice()),
    ] {
        let path = entry.child_location();
        assert_eq!(reopened.metadata(&path).unwrap().id, entry.id);
        assert_eq!(reopened.read_file(&path, 32).unwrap(), expected);
    }
    let events = activity.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].result, ActivityOutcome::Started);
    assert_eq!(events[1].result, ActivityOutcome::Failed(error.kind));
    assert_eq!(events[1].transaction_id, events[0].transaction_id);
    assert_eq!(events[1].source.as_ref(), Some(&source_path));
    assert_eq!(events[1].destination.as_ref(), Some(&occupied_path));
    assert_eq!(events[1].target_resources, vec![source.id]);
    let snapshots = checkpoint.0.lock().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].transaction_id, events[1].transaction_id);
    assert_eq!(snapshots[0].source.as_ref(), Some(&source_path));
    assert_eq!(snapshots[0].affected, vec![source.id]);
}

#[test]
fn duplicate_action_has_its_own_action_id_and_preserves_the_source() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("notes.txt").unwrap(), b"contents")
        .unwrap();
    let (copy, result) = service
        .duplicate(&source, Actor::User, &CancellationToken::new())
        .unwrap();
    assert_eq!(result.action_id, "files.duplicate");
    assert_ne!(copy.id, source.id);
    assert_eq!(
        service
            .read_file(&Location::parse("notes.txt").unwrap())
            .unwrap(),
        b"contents"
    );
    assert_eq!(
        service.read_file(&copy.child_location()).unwrap(),
        b"contents"
    );
}

#[test]
fn sandbox_agent_duplicate_reports_completion_log_failure_after_a_confirmed_copy() {
    struct RefuseCompletion(Arc<Mutex<Vec<ActivityEvent>>>);
    impl ActivitySink for RefuseCompletion {
        fn record(&mut self, event: &ActivityEvent) -> Result<(), String> {
            self.0.lock().unwrap().push(event.clone());
            if event.result == ActivityOutcome::Started {
                Ok(())
            } else {
                Err("fixture could not record completion".into())
            }
        }
    }

    let temp = TempSandbox::new();
    let source_path = Location::parse("source.txt").unwrap();
    fs::write(temp.path().join(source_path.as_str()), b"original body").unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut files = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    )
    .with_activity_sink(RefuseCompletion(events.clone()));
    let source = files.metadata(&source_path).unwrap();
    let (copy, operation) = files
        .duplicate(&source, Actor::Agent, &CancellationToken::new())
        .unwrap();
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(
        operation.activity,
        HookStatus::Failed("fixture could not record completion".into())
    );
    assert_ne!(source.id, copy.id);
    drop(files);

    let reopened = SandboxProvider::new(temp.path()).unwrap();
    for entry in [&source, &copy] {
        let path = entry.child_location();
        assert_eq!(reopened.metadata(&path).unwrap().id, entry.id);
        assert_eq!(reopened.read_file(&path, 32).unwrap(), b"original body");
    }

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].result, ActivityOutcome::Started);
    assert_eq!(events[0].target_resources.as_slice(), &[source.id]);
    assert_eq!(events[1].result, ActivityOutcome::Succeeded);
    assert_eq!(events[1].target_resources, operation.affected);
    assert_eq!(events[1].target_resources.as_slice(), &[copy.id]);
    assert!(events.iter().all(|event| {
        event.transaction_id == operation.transaction_id && event.action_id == "files.duplicate"
    }));
}

#[test]
fn duplicate_uses_the_last_available_name_and_rejects_an_exhausted_directory() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("日本語.txt").unwrap(), b"source")
        .unwrap();
    let first = Location::parse("日本語 copy.txt").unwrap();
    let first_entry = service.provider_mut().insert_file(&first, b"existing").unwrap();
    for suffix in 2..1000 {
        let path = Location::parse(&format!("日本語 copy {suffix}.txt")).unwrap();
        service.provider_mut().insert_file(&path, b"existing").unwrap();
    }
    let (last, _) = service
        .duplicate(&source, Actor::User, &CancellationToken::new())
        .unwrap();
    assert_eq!(last.name.as_str(), "日本語 copy 1000.txt");
    assert_eq!(service.read_file(&last.child_location()).unwrap(), b"source");
    let before = service.list(&Location::root()).unwrap();
    let failure = service
        .duplicate(&source, Actor::User, &CancellationToken::new())
        .unwrap_err();
    assert_eq!(failure.kind, FilesErrorKind::Conflict);
    assert_eq!(service.list(&Location::root()).unwrap(), before);
    assert_eq!(service.metadata(&first).unwrap().id, first_entry.id);
    assert_eq!(service.read_file(&first).unwrap(), b"existing");
    assert_eq!(service.read_file(&source.child_location()).unwrap(), b"source");
}

#[test]
fn sandbox_duplicate_keeps_a_leading_dot_and_does_not_replace_a_folder() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join(".資料"), b"source").unwrap();
    fs::create_dir(temp.path().join(".資料 copy")).unwrap();
    fs::write(temp.path().join(".資料 copy/held"), b"folder member").unwrap();
    let source_path = Location::parse(".資料").unwrap();
    let folder_path = Location::parse(".資料 copy").unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    let folder_id = provider.metadata(&folder_path).unwrap().id;
    let mut service = FilesService::new(provider, full_capabilities());
    let source = service.metadata(&source_path).unwrap();

    let (copy, operation) = service
        .duplicate(&source, Actor::User, &CancellationToken::new())
        .unwrap();
    assert_eq!(operation.affected, vec![copy.id]);
    assert_ne!(copy.id, source.id);
    assert_eq!(copy.name.as_str(), ".資料 copy 2");
    drop(service);

    let provider = SandboxProvider::new(temp.path()).unwrap();
    assert_eq!(provider.metadata(&source_path).unwrap().id, source.id);
    assert_eq!(provider.metadata(&folder_path).unwrap().id, folder_id);
    assert_eq!(provider.metadata(&copy.child_location()).unwrap().id, copy.id);
    assert_file_bytes(temp.path().join(".資料"), b"source");
    assert_file_bytes(temp.path().join(".資料 copy/held"), b"folder member");
    assert_file_bytes(temp.path().join(".資料 copy 2"), b"source");
}

#[test]
fn duplicate_uses_the_first_exact_gap_and_keeps_the_final_extension() {
    let mut service = memory_service();
    let path = |name| Location::parse(name).unwrap();
    let original = service
        .provider_mut()
        .insert_file(&path("report.final.txt"), b"source")
        .unwrap();
    for name in [
        "report.final copy.txt",
        "report.final copy 20.txt",
        "report.final copy 02.txt",
        "report.final copy 2.txt.backup",
    ] {
        service.provider_mut().insert_file(&path(name), b"existing").unwrap();
    }

    let (copied, _) = service
        .duplicate(&original, Actor::User, &CancellationToken::new())
        .unwrap();
    assert_eq!(copied.name.as_str(), "report.final copy 2.txt");
    assert_ne!(copied.id, original.id);
    assert_eq!(
        service.read_file(&path("report.final copy 02.txt")).unwrap(),
        b"existing"
    );
    assert_eq!(service.read_file(&copied.child_location()).unwrap(), b"source");
}

#[test]
fn tags_are_resource_metadata_with_permission_checks_and_copy_identity_rules() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("tagged.txt").unwrap(), b"contents")
        .unwrap();
    let tags = [
        Tag::parse(" research ").unwrap(),
        Tag::parse("日本語").unwrap(),
    ];
    let (tagged, result) = service.set_tags(&source, &tags, Actor::User).unwrap();
    assert_eq!(result.action_id, "files.set_tags");
    assert_eq!(tagged.tags, vec!["research", "日本語"]);
    let (_, duplicate) = service
        .duplicate(&tagged, Actor::User, &CancellationToken::new())
        .unwrap();
    let copied = service
        .provider()
        .list(&Location::root())
        .unwrap()
        .into_iter()
        .find(|entry| entry.name.as_str() == "tagged copy.txt")
        .unwrap();
    assert_eq!(copied.tags, Vec::<String>::new());
    assert_eq!(duplicate.action_id, "files.duplicate");
    assert_eq!(
        Tag::parse("\n").unwrap_err().kind,
        FilesErrorKind::InvalidName
    );
}

#[test]
fn duplicate_normalized_tags_do_not_change_files_metadata_or_activity() {
    let activity = ActivityRecorder::default();
    let events = activity.0.clone();
    let mut provider = InMemoryProvider::new();
    let location = Location::parse("tagged.txt").unwrap();
    provider.insert_file(&location, b"original").unwrap();
    let original = provider.set_tags(&location, &["kept".to_owned()]).unwrap();
    let mut service = FilesService::new(provider, full_capabilities()).with_activity_sink(activity);

    let tags = [
        Tag::parse("new").unwrap(),
        Tag::parse("another").unwrap(),
        Tag::parse(" new ").unwrap(),
    ];
    assert_eq!(
        service
            .set_tags(&original, &tags, Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::InvalidName
    );
    assert_eq!(service.metadata(&location).unwrap().tags, ["kept"]);
    assert!(events.lock().unwrap().is_empty());
}

#[test]
fn workspace_action_adds_a_reference_without_moving_the_file() {
    let workspace = WorkspaceRecorder::default();
    let references = workspace.0.clone();
    let checkpoint = CheckpointRecorder::default();
    let checkpoint_requests = checkpoint.0.clone();
    let mut service = FilesService::new(InMemoryProvider::new(), full_capabilities())
        .with_workspace_sink(workspace)
        .with_checkpoint_hook(checkpoint);
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("project.txt").unwrap(), b"content")
        .unwrap();
    let result = service
        .add_to_workspace(&source, "workspace-42", Actor::User)
        .unwrap();
    assert_eq!(result.operation.action_id, "files.add_to_workspace");
    assert_eq!(result.reference, HookStatus::Recorded);
    assert_eq!(result.operation.checkpoint, HookStatus::Unavailable);
    assert_eq!(
        service
            .metadata(&Location::parse("project.txt").unwrap())
            .unwrap()
            .id,
        source.id
    );
    assert_eq!(
        service
            .provider()
            .read_file(
                &Location::parse("project.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"content"
    );
    assert_eq!(
        *references.lock().unwrap(),
        vec![("workspace-42".to_owned(), source.id)]
    );
    let removed = service
        .remove_from_workspace(&source, "workspace-42", Actor::User)
        .unwrap();
    assert_eq!(removed.operation.action_id, "files.remove_from_workspace");
    assert_eq!(removed.reference, HookStatus::Recorded);
    assert_eq!(removed.operation.checkpoint, HookStatus::Unavailable);
    assert!(checkpoint_requests.lock().unwrap().is_empty());
    assert!(references.lock().unwrap().is_empty());
    assert!(service
        .metadata(&Location::parse("project.txt").unwrap())
        .is_ok());
}

#[cfg(unix)]
#[test]
fn workspace_actions_use_the_same_resource_across_sandbox_rename_and_reopen() {
    let temp = TempSandbox::new();
    let source = Location::parse("project.txt").unwrap();
    fs::write(temp.path().join(source.as_str()), b"kept body").unwrap();
    let workspace = WorkspaceRecorder::default();
    let references = workspace.0.clone();
    let open = || {
        FilesService::new(SandboxProvider::new(temp.path()).unwrap(), full_capabilities())
            .with_workspace_sink(workspace.clone())
    };
    let mut service = open();
    let original = service.metadata(&source).unwrap();
    let added = FilesActionApi::execute(
        &mut service,
        FilesActionCall::AddToWorkspace {
            resource: original.clone(),
            workspace_id: "project".into(),
        },
        Actor::User,
    )
    .unwrap();
    assert!(matches!(
        added,
        FilesActionResponse::WorkspaceReference(result) if result.reference == HookStatus::Recorded
    ));
    assert_eq!(*references.lock().unwrap(), [("project".into(), original.id)]);
    let (renamed, _) = service
        .rename(&original, &FileName::parse("new name.txt").unwrap(), Actor::User)
        .unwrap();
    drop(service);

    let mut reopened = open();
    let current = reopened.metadata(&renamed.child_location()).unwrap();
    assert_eq!(current.id, original.id);
    let removed = FilesActionApi::execute(
        &mut reopened,
        FilesActionCall::RemoveFromWorkspace {
            resource: current.clone(),
            workspace_id: "project".into(),
        },
        Actor::User,
    )
    .unwrap();
    assert!(matches!(
        removed,
        FilesActionResponse::WorkspaceReference(result) if result.reference == HookStatus::Recorded
    ));
    assert!(references.lock().unwrap().is_empty());
    assert_eq!(reopened.read_file(&current.child_location()).unwrap(), b"kept body");
}

#[test]
fn workspace_actions_reject_a_stale_selection_after_same_name_replacement() {
    let workspace = WorkspaceRecorder::default();
    let references = workspace.0.clone();
    let mut service = memory_service().with_workspace_sink(workspace);
    let location = Location::parse("project.txt").unwrap();
    let original = service.provider_mut().insert_file(&location, b"original").unwrap();
    service.add_to_workspace(&original, "project", Actor::User).unwrap();
    let (trashed, _) = service.trash(&original, Actor::User).unwrap();
    let replacement = service.provider_mut().insert_file(&location, b"replacement").unwrap();

    for call in [
        FilesActionCall::AddToWorkspace {
            resource: original.clone(),
            workspace_id: "another project".into(),
        },
        FilesActionCall::RemoveFromWorkspace {
            resource: original.clone(),
            workspace_id: "project".into(),
        },
    ] {
        assert_eq!(
            FilesActionApi::execute(&mut service, call, Actor::User).unwrap_err().kind,
            FilesErrorKind::Conflict
        );
    }
    assert_eq!(*references.lock().unwrap(), [("project".into(), original.id)]);
    assert_eq!(service.metadata(&location).unwrap().id, replacement.id);
    assert_eq!(service.read_file(&location).unwrap(), b"replacement");
    assert_eq!(service.list_trash().unwrap(), vec![trashed]);
}

#[test]
fn workspace_remove_refusal_is_recorded_and_preserves_the_existing_reference() {
    struct AddOnly(WorkspaceRecorder);

    impl WorkspaceReferenceSink for AddOnly {
        fn add_reference(&mut self, workspace: &str, id: crate::ResourceId) -> Result<(), String> {
            self.0.add_reference(workspace, id)
        }
    }

    let workspace = WorkspaceRecorder::default();
    let references = workspace.0.clone();
    let activity = ActivityRecorder::default();
    let events = activity.0.clone();
    let mut service = memory_service()
        .with_workspace_sink(AddOnly(workspace))
        .with_activity_sink(activity);
    let location = Location::parse("project.txt").unwrap();
    let entry = service.provider_mut().insert_file(&location, b"content").unwrap();
    service.add_to_workspace(&entry, "project", Actor::User).unwrap();

    let error = service
        .remove_from_workspace(&entry, "project", Actor::User)
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::WorkspaceUnavailable);
    assert_eq!(*references.lock().unwrap(), [("project".into(), entry.id)]);
    assert_eq!(service.metadata(&location).unwrap().id, entry.id);
    assert_eq!(service.read_file(&location).unwrap(), b"content");

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].result, ActivityOutcome::Succeeded);
    assert_eq!(events[1].action_id, "files.remove_from_workspace");
    assert_eq!(
        events[1].result,
        ActivityOutcome::Failed(FilesErrorKind::WorkspaceUnavailable)
    );
}

#[test]
fn workspace_action_reports_missing_provider_without_changing_resource() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("project.txt").unwrap(), b"content")
        .unwrap();
    assert_eq!(
        service
            .add_to_workspace(&source, "workspace-42", Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::WorkspaceUnavailable
    );
    assert_eq!(
        service
            .provider()
            .read_file(
                &Location::parse("project.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"content"
    );
}

#[test]
fn selected_context_snapshot_is_published_through_a_typed_boundary() {
    let mut service = memory_service();
    service
        .provider_mut()
        .insert_file(&Location::parse("context.txt").unwrap(), b"x")
        .unwrap();
    let mut app = FilesApp::new(Location::root());
    app.refresh(&mut service).unwrap();
    let id = app.state.entries[0].id;
    app.state.select(id, false).unwrap();
    let mut publisher = ContextRecorder::default();
    app.publish_context(&mut publisher).unwrap();
    let published = publisher.0.unwrap();
    assert_eq!(published.current_location, Location::root());
    assert_eq!(published.selected_resources, vec![id]);
    assert_eq!(published.focused_resource, Some(id));
}

#[test]
fn files_component_lists_opens_and_draws_a_sandbox_provider_selection() {
    const CONTENTS: &[u8] = b"component preview\n";
    let temp = TempSandbox::new();
    fs::write(temp.path().join("component-preview.txt"), CONTENTS).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());

    component.refresh().unwrap();
    let entry = component.state().entries.first().unwrap();
    let id = entry.id;
    component.select(id, false).unwrap();
    let (contents, operation) = component.open_selected(Actor::User).unwrap().unwrap();

    assert_eq!(contents, CONTENTS);
    assert_eq!(operation.action_id, "files.open");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert!(component.state().selected.contains(&id));
    assert_eq!(component.state().focused, Some(id));
    assert_eq!(
        component.state().layout().inspector.as_ref().map(|entry| entry.id),
        Some(id)
    );

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 1);
    assert!(canvas
        .texts
        .iter()
        .any(|text| text.contains("component-preview.txt")));
    assert!(canvas.texts.iter().any(|text| text == "Metadata"));
}

#[test]
fn files_component_selects_the_resource_under_its_drawn_pointer_row() {
    let target = Location::parse("report.txt").unwrap();
    let mut provider = InMemoryProvider::new();
    let entry = provider.insert_file(&target, b"report").unwrap();
    let mut component = FilesComponent::new(
        FilesService::new(provider, full_capabilities()),
        Location::root(),
    );
    component.refresh().unwrap();
    let bounds = FilesCanvasRect::new(0, 0, 640, 360);
    let mut canvas = FilesComponentCanvas::default();
    component.draw(&mut canvas, bounds, "This folder is empty.", Locale::EnUs);
    let (row_text, text_bounds) = canvas
        .texts
        .iter()
        .zip(&canvas.text_bounds)
        .find(|(text, _)| text.contains("F: report.txt"))
        .expect("visible Files resource row is drawn");
    assert_eq!(row_text, "F: report.txt");

    assert_eq!(
        component
            .select_resource_at(bounds, text_bounds.x, text_bounds.y + 1)
            .unwrap(),
        Some(entry.id)
    );
    assert_eq!(
        component
            .state()
            .selected
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![entry.id]
    );
    assert_eq!(component.state().focused, Some(entry.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|item| item.id),
        Some(entry.id)
    );

    assert_eq!(
        component
            .select_resource_at(bounds, text_bounds.x - 5, text_bounds.y + 1)
            .unwrap(),
        None
    );
    assert_eq!(component.state().focused, Some(entry.id));
}

#[test]
fn files_component_selects_explicit_resource_id_after_refresh_before_open() {
    const CONTENTS: &[u8] = b"open the explicitly selected resource after refresh";
    let temp = TempSandbox::new();
    fs::write(temp.path().join("x-neighbor.txt"), b"neighbor").unwrap();
    fs::write(temp.path().join("z-target.txt"), CONTENTS).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let target = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "z-target.txt")
        .unwrap()
        .clone();
    let old_row = component
        .state()
        .entries
        .iter()
        .position(|entry| entry.id == target.id)
        .unwrap();

    fs::write(temp.path().join("a-arrival.txt"), b"arrived before the old rows").unwrap();
    component.refresh().unwrap();
    let new_row = component
        .state()
        .entries
        .iter()
        .position(|entry| entry.id == target.id)
        .unwrap();
    assert_ne!(old_row, new_row, "refresh changes the target's displayed row");
    assert_ne!(
        component.state().entries[old_row].id,
        target.id,
        "the stale row index now refers to a different ResourceId"
    );

    component.select(target.id, false).unwrap();
    assert_eq!(component.state().focused, Some(target.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(target.id)
    );
    let (opened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(opened, CONTENTS);
    assert_opened_resource(&operation, target.id);

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 1);
    assert!(canvas.texts.iter().any(|text| text == "F: z-target.txt"));
    assert!(canvas.texts.iter().any(|text| text == "z-target.txt"));
}

#[test]
fn files_component_displays_localized_open_failure_in_existing_status_area() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("private.txt"), b"must remain unread").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let private = component.state().entries[0].clone();
    component.select(private.id, false).unwrap();

    assert_eq!(
        component.open_selected(Actor::User).unwrap_err().kind,
        FilesErrorKind::PermissionDenied
    );
    assert_eq!(component.state().focused, Some(private.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(private.id),
        "the denied open keeps its target visible in the Inspector"
    );

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 120),
        "This folder is empty.",
        Locale::JaJp,
    );
    assert!(
        canvas
            .texts
            .iter()
            .any(|text| text == "この場所にアクセスする権限がありません。"),
        "the existing Files status area must explain why Open did not complete"
    );
}

#[test]
fn files_component_highlights_selected_resource_id_for_equal_width_japanese_rows() {
    const SELECTED_NAME: &str = "記録.txt";
    const SIBLING_NAME: &str = "資料.txt";

    // Both names use two full-width Japanese characters and the same ASCII suffix.
    let temp = TempSandbox::new();
    fs::write(temp.path().join(SELECTED_NAME), b"selected contents").unwrap();
    fs::write(temp.path().join(SIBLING_NAME), b"sibling contents").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();

    let selected = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == SELECTED_NAME)
        .unwrap()
        .clone();
    let sibling = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == SIBLING_NAME)
        .unwrap()
        .clone();
    assert_ne!(selected.id, sibling.id);
    component.select(selected.id, false).unwrap();

    let layout = component.state().layout();
    assert_eq!(
        layout.selected.iter().copied().collect::<Vec<_>>(),
        vec![selected.id]
    );
    assert_eq!(component.state().focused, Some(selected.id));
    assert_eq!(
        layout.inspector.as_ref().map(|entry| entry.id),
        Some(selected.id)
    );
    assert!(layout
        .resources
        .iter()
        .any(|entry| entry.id == selected.id && entry.name.as_str() == SELECTED_NAME));

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 1);
    assert_eq!(canvas.selected_row_bounds.len(), 1);
    assert_eq!(canvas.focused_row_bounds.len(), 1);
    let selected_row = canvas.selected_row_bounds[0];
    assert_eq!(canvas.focused_row_bounds[0], selected_row);

    let rendered_selected_row = canvas
        .texts
        .iter()
        .zip(&canvas.text_bounds)
        .find(|(text, bounds)| bounds.y == selected_row.y && text.contains(SELECTED_NAME))
        .map(|(_, bounds)| *bounds)
        .expect("the selected resource name is rendered on its highlighted row");
    let rendered_sibling_row = canvas
        .texts
        .iter()
        .zip(&canvas.text_bounds)
        .find(|(text, bounds)| bounds.y != selected_row.y && text.contains(SIBLING_NAME))
        .map(|(_, bounds)| *bounds)
        .expect("the equal-width sibling is rendered on a separate row");
    assert_eq!(rendered_selected_row.y, selected_row.y);
    assert_ne!(rendered_sibling_row.y, selected_row.y);

    let mut state = component.state().clone();
    state.toggle_inspector();
    assert!(!state.inspector_visible);
    assert_eq!(
        state.selected.iter().copied().collect::<Vec<_>>(),
        vec![selected.id]
    );
    assert_eq!(state.focused, Some(selected.id));
    assert!(state.layout().inspector.is_none());

    state.toggle_inspector();
    assert!(state.inspector_visible);
    assert_eq!(
        state.selected.iter().copied().collect::<Vec<_>>(),
        vec![selected.id]
    );
    assert_eq!(state.focused, Some(selected.id));
    assert_eq!(
        state.layout().inspector.as_ref().map(|entry| entry.id),
        Some(selected.id)
    );
    assert_ne!(state.focused, Some(sibling.id));
}

#[test]
fn files_component_opens_selected_long_japanese_name_by_resource_id() {
    const LONG_NAME: &str =
        "これは表示幅を超える長い日本語ファイル名のテストデータですこれでも同じIDを開ける.txt";
    const CONTENTS: &[u8] = b"the clipped Japanese row still opens the selected ResourceId";
    let temp = TempSandbox::new();
    fs::write(temp.path().join("a-sibling.txt"), b"sibling").unwrap();
    fs::write(temp.path().join(LONG_NAME), CONTENTS).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let selected = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == LONG_NAME)
        .unwrap()
        .clone();
    component.select(selected.id, false).unwrap();

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 160, 180),
        "This folder is empty.",
        Locale::JaJp,
    );
    let row_index = canvas
        .texts
        .iter()
        .position(|text| {
            text.strip_prefix("F: …")
                .is_some_and(|tail| !tail.is_empty() && LONG_NAME.ends_with(tail))
        })
        .expect("the canvas receives a shortened name with the original suffix");
    assert!(canvas.text_bounds[row_index].width < 7 * LONG_NAME.chars().count() as i32);
    assert_eq!(canvas.selected_rows, 1);
    let inspector = component.state().layout().inspector.unwrap();
    assert_eq!(inspector.id, selected.id);
    assert_eq!(inspector.name.as_str(), LONG_NAME);

    let (opened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(opened, CONTENTS);
    assert_opened_resource(&operation, selected.id);
}

#[test]
fn files_component_displays_extensionless_file_and_folder_by_entry_kind() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("README"), b"an extensionless regular file").unwrap();
    fs::create_dir(temp.path().join("Archive")).unwrap();

    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();

    let file = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "README")
        .unwrap();
    let folder = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "Archive")
        .unwrap();
    assert_eq!(file.kind, EntryKind::File);
    assert_eq!(folder.kind, EntryKind::Folder);
    assert_ne!(file.id, folder.id);

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(canvas.texts.iter().any(|text| text == "F: README"));
    assert!(canvas.texts.iter().any(|text| text == "D: Archive"));
}

#[test]
fn in_memory_listing_keeps_folders_first_and_preserves_equal_folded_names() {
    let mut provider = InMemoryProvider::new();
    for folder in ["Zulu", "alpha-folder"] {
        provider
            .insert_folder(&Location::parse(folder).unwrap())
            .unwrap();
    }
    for file in ["alpha.txt", "Été.txt", "Beta.txt", "Alpha.txt"] {
        provider
            .insert_file(&Location::parse(file).unwrap(), b"")
            .unwrap();
    }

    let entries = provider.list(&Location::root()).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        [
            "alpha-folder",
            "Zulu",
            "Alpha.txt",
            "alpha.txt",
            "Beta.txt",
            "Été.txt"
        ]
    );
}

#[test]
fn sandbox_listing_orders_real_entries_by_kind_and_folded_name() {
    let temp = TempSandbox::new();
    for folder in ["Zulu", "alpha-folder"] {
        fs::create_dir(temp.path().join(folder)).unwrap();
    }
    for file in ["Été.txt", "beta.txt", "Alpha.txt"] {
        fs::write(temp.path().join(file), b"").unwrap();
    }
    let provider = SandboxProvider::new(temp.path()).unwrap();
    let entries = provider.list(&Location::root()).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["alpha-folder", "Zulu", "Alpha.txt", "beta.txt", "Été.txt"]
    );
}

#[test]
fn files_component_orders_same_stem_extensions_in_listing() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("report.txt"), b"text document").unwrap();
    fs::write(temp.path().join("report.md"), b"markdown document").unwrap();

    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();

    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["report.md", "report.txt"]
    );
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    let file_rows = canvas
        .texts
        .iter()
        .filter(|text| text.starts_with("F: "))
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert_eq!(file_rows, vec!["F: report.md", "F: report.txt"]);
}

#[test]
fn files_component_keeps_nearly_named_file_and_folder_rows_distinct() {
    const FILE_CONTENTS: &[u8] = b"the file row opens this document";

    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("資料")).unwrap();
    fs::write(temp.path().join("資料.txt"), FILE_CONTENTS).unwrap();
    let folder_location = Location::parse("資料").unwrap();
    let file_location = Location::parse("資料.txt").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(folder_location.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(file_location.clone(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();

    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["資料", "資料.txt"]
    );
    let folder = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "資料")
        .unwrap()
        .clone();
    let file = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "資料.txt")
        .unwrap()
        .clone();
    assert_eq!(folder.kind, EntryKind::Folder);
    assert_eq!(file.kind, EntryKind::File);
    assert_ne!(folder.id, file.id);

    component.select(file.id, false).unwrap();
    let file_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(file_inspector.id, file.id);
    assert_eq!(file_inspector.kind, EntryKind::File);
    assert_eq!(file_inspector.size_bytes, Some(FILE_CONTENTS.len() as u64));
    assert_eq!(
        component
            .state()
            .selected
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![file.id]
    );
    assert_eq!(component.state().focused, Some(file.id));
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    let selected_row = canvas.selected_row_bounds[0];
    assert!(canvas
        .texts
        .iter()
        .zip(&canvas.text_bounds)
        .any(|(text, bounds)| text.contains("F: 資料.txt") && bounds.y == selected_row.y));
    let (opened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(opened, FILE_CONTENTS);
    assert_opened_resource(&operation, file.id);

    component.select(folder.id, false).unwrap();
    let folder_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(folder_inspector.id, folder.id);
    assert_eq!(folder_inspector.kind, EntryKind::Folder);
    assert_eq!(folder_inspector.size_bytes, None);
    assert_eq!(
        component
            .state()
            .selected
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![folder.id]
    );
    assert_eq!(component.state().focused, Some(folder.id));
    assert_eq!(
        component.open_selected(Actor::User).unwrap_err().kind,
        FilesErrorKind::UnsupportedEntry
    );
    let mut folder_canvas = FilesComponentCanvas::default();
    component.draw(
        &mut folder_canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    let selected_folder_row = folder_canvas.selected_row_bounds[0];
    assert!(folder_canvas
        .texts
        .iter()
        .zip(&folder_canvas.text_bounds)
        .any(|(text, bounds)| text.contains("D: 資料") && bounds.y == selected_folder_row.y));
    component.navigate(folder.child_location()).unwrap();
    assert_eq!(component.state().location, folder_location);
    assert!(component.state().entries.is_empty());
    assert!(component.state().layout().inspector.is_none());
    assert_eq!(component.state().load_state, crate::ViewLoadState::Ready);
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);

    let mut empty_folder_canvas = FilesComponentCanvas::default();
    component.draw(
        &mut empty_folder_canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(empty_folder_canvas.selected_rows, 0);
    assert!(empty_folder_canvas
        .texts
        .iter()
        .any(|text| text == "This folder is empty."));

    assert!(component.navigate_parent().unwrap());
    assert_eq!(component.state().location, Location::root());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    let returned_file = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "資料.txt")
        .unwrap()
        .clone();
    component.select(returned_file.id, false).unwrap();
    let returned_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(returned_inspector.id, returned_file.id);
    assert_eq!(returned_inspector.kind, EntryKind::File);
    assert_eq!(
        returned_inspector.size_bytes,
        Some(FILE_CONTENTS.len() as u64)
    );
    assert_eq!(component.state().focused, Some(returned_file.id));
}

#[test]
fn files_component_inspector_text_stays_inside_a_short_canvas() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("small-view.txt"), b"short view").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let selected = component.state().entries[0].id;
    component.select(selected, false).unwrap();

    let bounds = FilesCanvasRect::new(0, 0, 320, 120);
    let mut canvas = FilesComponentCanvas::default();
    component.draw(&mut canvas, bounds, "empty", Locale::EnUs);

    assert!(
        canvas.text_bounds.iter().all(|text| {
            text.x >= bounds.x
                && text.y >= bounds.y
                && text.x + text.width <= bounds.x + bounds.width
                && text.y + text.height <= bounds.y + bounds.height
        }),
        "text bounds must stay inside the Files canvas: {:?}",
        canvas.text_bounds
    );
}

#[test]
fn files_component_empty_message_stays_inside_a_very_short_canvas() {
    let temp = TempSandbox::new();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    assert!(component.state().entries.is_empty());

    let bounds = FilesCanvasRect::new(0, 0, 320, 50);
    let mut canvas = FilesComponentCanvas::default();
    component.draw(&mut canvas, bounds, "empty folder", Locale::EnUs);

    assert!(
        canvas.text_bounds.iter().all(|text| {
            text.x >= bounds.x
                && text.y >= bounds.y
                && text.x + text.width <= bounds.x + bounds.width
                && text.y + text.height <= bounds.y + bounds.height
        }),
        "text bounds must stay inside the Files canvas: {:?}",
        canvas.text_bounds
    );
}

#[test]
fn files_component_refresh_shows_external_entry_and_keeps_selection_inspector() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("c-current.txt"), b"already listed").unwrap();
    fs::write(temp.path().join("a-first.txt"), b"selected most recently").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let first = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "a-first.txt")
        .unwrap()
        .clone();
    let current = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "c-current.txt")
        .unwrap()
        .clone();
    component.select(current.id, false).unwrap();
    component.select(first.id, true).unwrap();
    assert_eq!(component.state().focused, Some(first.id));

    fs::write(
        temp.path().join("b-arrival.txt"),
        b"appeared outside this view",
    )
    .unwrap();
    component.refresh().unwrap();

    assert_eq!(component.state().load_state, crate::ViewLoadState::Ready);
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a-first.txt", "b-arrival.txt", "c-current.txt"]
    );
    assert!(component.state().selected.contains(&current.id));
    assert!(component.state().selected.contains(&first.id));
    assert_eq!(
        component
            .state()
            .selection_context()
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        vec![first.id, current.id],
        "multi-selection context follows the refreshed visible row order"
    );
    assert_eq!(component.state().focused, Some(first.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(first.id),
        "Inspector remains on the most recently selected resource"
    );

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 2);
    assert!(canvas.texts.iter().any(|text| text.contains("a-first.txt")));
    assert!(canvas
        .texts
        .iter()
        .any(|text| text.contains("b-arrival.txt")));
    assert!(canvas
        .texts
        .iter()
        .any(|text| text.contains("c-current.txt")));
    assert!(canvas.texts.iter().any(|text| text == "a-first.txt"));
}

#[test]
fn files_component_displays_failed_navigation_until_a_successful_read() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("available")).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    let missing = Location::parse("missing").unwrap();
    let failure = component.navigate(missing).unwrap_err();
    assert_eq!(failure.kind, FilesErrorKind::NotFound);
    let mut canvas = FilesComponentCanvas::default();
    let bounds = FilesCanvasRect::new(0, 0, 640, 360);
    let error = localization::error_message(Locale::EnUs, &failure);
    component.draw(&mut canvas, bounds, "This folder is empty.", Locale::EnUs);
    assert!(canvas.texts.contains(&error));
    assert!(!canvas.texts.iter().any(|text| text == "This folder is empty."));

    component.clear_selection();
    let mut after_clear = FilesComponentCanvas::default();
    component.draw(&mut after_clear, bounds, "This folder is empty.", Locale::EnUs);
    assert!(after_clear.texts.contains(&error));
    assert!(!after_clear.texts.iter().any(|text| text == "This folder is empty."));

    assert!(component.navigate_parent().unwrap());
    let mut recovered = FilesComponentCanvas::default();
    component.draw(
        &mut recovered,
        bounds,
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(!recovered.texts.contains(&error));
    assert_eq!(component.state().entries[0].name.as_str(), "available");
    component
        .navigate(Location::parse("available").unwrap())
        .unwrap();
    let mut empty = FilesComponentCanvas::default();
    component.draw(&mut empty, bounds, "This folder is empty.", Locale::EnUs);
    assert!(empty.texts.iter().any(|text| text == "This folder is empty."));
}

#[test]
fn files_component_displays_failure_returning_to_a_removed_parent() {
    let temp = TempSandbox::new();
    fs::create_dir_all(temp.path().join("parent/child")).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::parse("parent/child").unwrap());
    component.refresh().unwrap();
    fs::remove_dir(temp.path().join("parent/child")).unwrap();
    fs::remove_dir(temp.path().join("parent")).unwrap();
    let failure = component.navigate_parent().unwrap_err();
    assert_eq!(failure.kind, FilesErrorKind::NotFound);
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::JaJp,
    );
    let error = localization::error_message(Locale::JaJp, &failure);
    assert!(canvas.texts.contains(&error));
}

#[test]
fn files_component_refresh_prunes_removed_selection_and_inspector() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("a-retained.txt"), b"still present").unwrap();
    fs::write(temp.path().join("b-removed.txt"), b"removed outside Files").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let retained = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "a-retained.txt")
        .unwrap()
        .clone();
    let removed = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "b-removed.txt")
        .unwrap()
        .clone();
    component.select(retained.id, false).unwrap();
    component.select(removed.id, true).unwrap();
    assert_eq!(component.state().focused, Some(removed.id));

    fs::remove_file(temp.path().join("b-removed.txt")).unwrap();
    component.refresh().unwrap();

    assert_eq!(component.state().load_state, crate::ViewLoadState::Ready);
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a-retained.txt"]
    );
    assert_eq!(component.state().selected.len(), 1);
    assert!(component.state().selected.contains(&retained.id));
    assert!(!component.state().selected.contains(&removed.id));
    assert_eq!(component.state().focused, Some(retained.id));
    assert_eq!(
        component
            .state()
            .selection_context()
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        vec![retained.id]
    );
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(retained.id)
    );
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 1);
    assert!(canvas.texts.iter().any(|text| text == "a-retained.txt"));
    assert!(!canvas
        .texts
        .iter()
        .any(|text| text.contains("b-removed.txt")));

    fs::remove_file(temp.path().join("a-retained.txt")).unwrap();
    component.refresh().unwrap();

    assert_eq!(component.state().load_state, crate::ViewLoadState::Ready);
    assert!(component.state().entries.is_empty());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 0);
    assert!(!canvas
        .texts
        .iter()
        .any(|text| text.contains("a-retained.txt")));
}

#[cfg(unix)]
#[test]
fn files_component_refresh_replaced_same_name_prunes_old_selection_before_open() {
    const FILE_NAME: &str = "report.txt";
    const OLD_CONTENTS: &[u8] = b"the selected file before replacement\n";
    const NEW_CONTENTS: &[u8] = b"the replacement file with the same name\n";

    let temp = TempSandbox::new();
    let visible_path = temp.path().join(FILE_NAME);
    let staged_path = temp.path().join("replacement-staged.txt");
    fs::write(&visible_path, OLD_CONTENTS).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let original = component.state().entries[0].clone();
    assert_eq!(original.name.as_str(), FILE_NAME);
    component.select(original.id, false).unwrap();
    let (old_contents, old_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(old_operation.affected, vec![original.id]);
    assert_eq!(old_contents, OLD_CONTENTS);

    fs::write(&staged_path, NEW_CONTENTS).unwrap();
    fs::rename(&staged_path, &visible_path).unwrap();
    component.refresh().unwrap();

    assert_eq!(component.state().entries.len(), 1);
    let replacement = component.state().entries[0].clone();
    assert_eq!(replacement.name.as_str(), FILE_NAME);
    assert_ne!(replacement.id, original.id);
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    assert_eq!(
        component.select(original.id, false).unwrap_err().kind,
        FilesErrorKind::NotFound,
        "a stale same-name ResourceId cannot select the replacement row"
    );
    assert!(component.open_selected(Actor::User).unwrap().is_none());

    component.select(replacement.id, false).unwrap();
    assert_eq!(component.state().focused, Some(replacement.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(replacement.id)
    );
    let (new_contents, new_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_opened_resource(&new_operation, replacement.id);
    assert_eq!(new_contents, NEW_CONTENTS);
}

#[test]
fn files_component_clear_selection_disables_open_and_save() {
    const ORIGINAL: &[u8] = b"selection cleared before any write\n";
    const UNSELECTED_SAVE: &[u8] = b"must not replace the unselected file\n";

    let temp = TempSandbox::new();
    let file_path = temp.path().join("note.txt");
    fs::write(&file_path, ORIGINAL).unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let note = component.state().entries[0].clone();
    component.select(note.id, false).unwrap();
    assert_eq!(component.state().focused, Some(note.id));

    component.clear_selection();

    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 0);
    assert!(canvas.focused_row_bounds.is_empty());
    assert!(component.open_selected(Actor::User).unwrap().is_none());
    assert_eq!(
        component
            .save_selected(UNSELECTED_SAVE, Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::NotFound
    );
    assert_file_bytes(file_path, ORIGINAL);
}

#[cfg(unix)]
#[test]
fn authorized_root_fd_lists_saves_and_reopens_existing_file() {
    const ORIGINAL: &[u8] = b"before authorized-root save\n";
    const SAVED: &[u8] = b"after authorized-root save\n";
    let temp = TempSandbox::new();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let file_location = Location::parse("existing.txt").unwrap();
    fs::write(temp.path().join(file_location.as_str()), ORIGINAL).unwrap();

    let provider = SandboxProvider::from_authorized_root(File::open(temp.path()).unwrap()).unwrap();
    assert_eq!(provider.sandbox_root(), None);
    let service = FilesService::new(
        provider,
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Write),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    assert_eq!(component.state().entries.len(), 1);
    let original = component.state().entries[0].clone();
    assert_eq!(original.name.as_str(), "existing.txt");
    component.select(original.id, false).unwrap();

    let (saved, operation) = component.save_selected(SAVED, Actor::User).unwrap();
    assert_eq!(operation.action_id, "files.write");
    assert_eq!(saved.id, original.id);
    drop(component);

    // Reopen the same fixture profile by receiving a fresh directory FD. This
    // is one-host close/reopen coverage, not reboot durability or stable
    // logical ResourceId acceptance.
    let provider = SandboxProvider::from_authorized_root(File::open(temp.path()).unwrap()).unwrap();
    assert_eq!(provider.sandbox_root(), None);
    let service = FilesService::new(
        provider,
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]),
    );
    let mut reopened = FilesComponent::new(service, Location::root());
    reopened.refresh().unwrap();
    assert!(reopened.state().selected.is_empty());
    assert_eq!(reopened.state().focused, None);
    assert!(reopened.state().layout().inspector.is_none());
    let entry = reopened.state().entries.first().unwrap().clone();
    assert_eq!(entry.name.as_str(), "existing.txt");
    assert_eq!(
        entry.id, original.id,
        "the same saved item keeps its host-local resource identity after reopen"
    );
    assert_eq!(entry.size_bytes, Some(SAVED.len() as u64));
    reopened.select(entry.id, false).unwrap();
    assert_eq!(reopened.state().selected.len(), 1);
    assert!(reopened.state().selected.contains(&original.id));
    assert_eq!(reopened.state().focused, Some(original.id));
    let inspector = reopened.state().layout().inspector.unwrap();
    assert_eq!(inspector.id, original.id);
    assert_eq!(inspector.name.as_str(), "existing.txt");
    assert_eq!(inspector.size_bytes, Some(SAVED.len() as u64));
    let (contents, operation) = reopened.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(operation.action_id, "files.open");
    assert_eq!(contents, SAVED);
}

#[cfg(unix)]
#[test]
fn authorized_root_fd_starts_at_the_callers_initial_location() {
    const WORKSPACE_CONTENTS: &[u8] = b"selected development workspace file\n";

    let temp = TempSandbox::new();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(temp.path().join("workspace")).unwrap();
    fs::write(temp.path().join("root-only.txt"), b"root listing only\n").unwrap();
    fs::write(temp.path().join("workspace/note.txt"), WORKSPACE_CONTENTS).unwrap();

    let initial_location = Location::parse("workspace").unwrap();
    let workspace_file = Location::parse("workspace/note.txt").unwrap();
    let authorizer = CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
        CapabilityGrant::allow(initial_location.clone(), CapabilityRight::Enumerate),
        CapabilityGrant::allow(workspace_file, CapabilityRight::Read),
    ]);
    let mut component = FilesComponent::from_authorized_root(
        File::open(temp.path()).unwrap(),
        authorizer,
        initial_location.clone(),
    )
    .unwrap();

    assert_eq!(component.state().location, initial_location);
    component.refresh().unwrap();
    assert_eq!(component.state().entries.len(), 1);
    let note = component.state().entries[0].clone();
    assert_eq!(note.name.as_str(), "note.txt");

    let mut initial_canvas = FilesComponentCanvas::default();
    component.draw(
        &mut initial_canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(initial_canvas
        .texts
        .iter()
        .any(|text| text == "Home - workspace"));
    assert!(initial_canvas
        .texts
        .iter()
        .any(|text| text == "F: note.txt"));
    assert!(!initial_canvas
        .texts
        .iter()
        .any(|text| text.contains("root-only.txt")));

    component.select(note.id, false).unwrap();
    let mut selected_canvas = FilesComponentCanvas::default();
    component.draw(
        &mut selected_canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(selected_canvas.selected_rows, 1);
    assert!(selected_canvas
        .texts
        .iter()
        .any(|text| text == "F: note.txt"));
    let (opened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_opened_resource(&operation, note.id);
    assert_eq!(opened, WORKSPACE_CONTENTS);

    assert!(component.navigate_parent().unwrap());
    assert_eq!(component.state().location, Location::root());
    assert!(component
        .state()
        .entries
        .iter()
        .any(|entry| entry.name.as_str() == "root-only.txt"));
}

#[cfg(unix)]
#[test]
fn authorized_root_fd_does_not_fall_back_when_initial_location_is_denied() {
    let temp = TempSandbox::new();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(temp.path().join("workspace")).unwrap();
    fs::write(temp.path().join("root-only.txt"), b"must not be listed\n").unwrap();

    let initial_location = Location::parse("workspace").unwrap();
    let authorizer = CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
        CapabilityGrant::deny(initial_location.clone(), CapabilityRight::Enumerate),
    ]);
    let mut component = FilesComponent::from_authorized_root(
        File::open(temp.path()).unwrap(),
        authorizer,
        initial_location.clone(),
    )
    .unwrap();

    assert_eq!(component.state().location, initial_location);
    assert_eq!(
        component.refresh().unwrap_err().kind,
        FilesErrorKind::PermissionDenied
    );
    assert_eq!(component.state().location, initial_location);
    assert!(component.state().entries.is_empty());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
}

#[cfg(unix)]
#[test]
fn authorized_root_fd_rejects_lexical_escape_and_symlink_traversal() {
    let root = TempSandbox::new();
    let outside = TempSandbox::new();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(root.path().join("inside")).unwrap();
    fs::write(root.path().join("inside/secret.txt"), b"inside").unwrap();
    std::os::unix::fs::symlink(root.path().join("inside"), root.path().join("inside-link"))
        .unwrap();
    fs::write(outside.path().join("secret.txt"), b"outside").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        root.path().join("escape.txt"),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape-dir")).unwrap();

    let provider = SandboxProvider::from_authorized_root(File::open(root.path()).unwrap()).unwrap();
    let internal_symlink = provider
        .list(&Location::parse("inside-link").unwrap())
        .unwrap_err();
    assert_eq!(internal_symlink.kind, FilesErrorKind::SymlinkNotAllowed);
    let lexical_escape = Location::parse("../secret.txt").unwrap_err();
    assert_eq!(lexical_escape.kind, FilesErrorKind::SandboxEscape);
    let symlink_file = provider
        .read_file(&Location::parse("escape.txt").unwrap(), 64)
        .unwrap_err();
    assert_eq!(symlink_file.kind, FilesErrorKind::SymlinkNotAllowed);
    let symlink_directory = provider
        .read_file(&Location::parse("escape-dir/secret.txt").unwrap(), 64)
        .unwrap_err();
    assert_eq!(symlink_directory.kind, FilesErrorKind::SymlinkNotAllowed);
    assert_file_bytes(outside.path().join("secret.txt"), b"outside");

    let non_directory = File::open(outside.path().join("secret.txt")).unwrap();
    match SandboxProvider::from_authorized_root(non_directory) {
        Err(error) => assert_eq!(error.kind, FilesErrorKind::InvalidLocation),
        Ok(_) => panic!("a regular file FD is not an authorized Files root"),
    }

    let shared_root = TempSandbox::new();
    fs::set_permissions(shared_root.path(), fs::Permissions::from_mode(0o750)).unwrap();
    match SandboxProvider::from_authorized_root(File::open(shared_root.path()).unwrap()) {
        Err(error) => assert_eq!(error.kind, FilesErrorKind::PermissionDenied),
        Ok(_) => panic!("a group-accessible directory is not a private Files root"),
    }
}

#[cfg(unix)]
#[test]
fn authorized_root_fd_is_marked_close_on_exec() {
    let temp = TempSandbox::new();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let root = File::open(temp.path()).unwrap();
    let flags = rustix::io::fcntl_getfd(&root).unwrap();
    rustix::io::fcntl_setfd(&root, flags & !rustix::io::FdFlags::CLOEXEC).unwrap();
    assert!(
        !rustix::io::fcntl_getfd(&root)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );

    crate::sandbox::ensure_close_on_exec(&root).unwrap();

    assert!(
        rustix::io::fcntl_getfd(&root)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
}

#[test]
fn files_component_renames_selected_resource_through_service() {
    const CONTENTS: &[u8] = b"rename component fixture";
    const SIBLING_CONTENTS: &[u8] = b"the middle row remains unchanged";
    let temp = TempSandbox::new();
    fs::write(temp.path().join("before.txt"), CONTENTS).unwrap();
    fs::write(temp.path().join("middle.txt"), SIBLING_CONTENTS).unwrap();
    let original_location = Location::parse("before.txt").unwrap();
    let expected_tags = vec!["rename-check".to_owned(), "日本語".to_owned()];
    let mut seed_provider = SandboxProvider::new(temp.path()).unwrap();
    let tagged_source = seed_provider
        .set_tags(&original_location, &expected_tags)
        .unwrap();
    drop(seed_provider);
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("before.txt").unwrap(),
                CapabilityRight::Rename,
            ),
            CapabilityGrant::allow(
                Location::parse("z_after.txt").unwrap(),
                CapabilityRight::Read,
            ),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    assert_eq!(component.state().entries[0].name.as_str(), "before.txt");
    assert_eq!(component.state().entries[1].name.as_str(), "middle.txt");
    let source_id = component.state().entries[0].id;
    assert_eq!(source_id, tagged_source.id);
    assert_eq!(component.state().entries[0].tags, expected_tags);
    component.select(source_id, false).unwrap();

    let destination = FileName::parse("z_after.txt").unwrap();
    let (renamed, operation) = component
        .rename_selected(&destination, Actor::User)
        .unwrap();

    assert_eq!(renamed.id, source_id);
    assert_eq!(renamed.name.as_str(), "z_after.txt");
    assert_eq!(renamed.tags, expected_tags);
    assert_eq!(operation.action_id, "files.rename");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(component.state().entries.len(), 2);
    assert_eq!(component.state().entries[0].name.as_str(), "middle.txt");
    assert_eq!(component.state().entries[1].name.as_str(), "z_after.txt");
    assert!(component.state().selected.contains(&renamed.id));
    assert_eq!(component.state().focused, Some(renamed.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(source_id)
    );
    let reordered_inspector = component
        .state()
        .layout()
        .inspector
        .expect("Inspector follows the renamed resource after its row moves");
    assert_eq!(reordered_inspector.id, source_id);
    assert_eq!(reordered_inspector.name.as_str(), "z_after.txt");
    assert_file_bytes(temp.path().join("z_after.txt"), CONTENTS);
    assert!(!temp.path().join("before.txt").exists());
    assert_file_bytes(temp.path().join("middle.txt"), SIBLING_CONTENTS);
    let (reopened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(reopened, CONTENTS);
    assert_opened_resource(&operation, source_id);

    drop(component);
    let fresh_service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("z_after.txt").unwrap(),
                CapabilityRight::Read,
            ),
        ]),
    );
    let mut fresh_component = FilesComponent::new(fresh_service, Location::root());
    fresh_component.refresh().unwrap();
    let fresh_entry = fresh_component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "z_after.txt")
        .unwrap()
        .clone();
    assert_eq!(fresh_entry.id, source_id);
    assert_eq!(fresh_entry.tags, expected_tags);
    assert_eq!(fresh_entry.size_bytes, Some(CONTENTS.len() as u64));
    assert!(!fresh_component
        .state()
        .entries
        .iter()
        .any(|entry| entry.name.as_str() == "before.txt"));
    fresh_component.select(fresh_entry.id, false).unwrap();
    let fresh_inspector = fresh_component.state().layout().inspector.unwrap();
    assert_eq!(fresh_inspector.id, source_id);
    assert_eq!(fresh_inspector.name.as_str(), "z_after.txt");
    assert_eq!(fresh_inspector.tags, expected_tags);
    let (fresh_contents, fresh_operation) = fresh_component
        .open_selected(Actor::User)
        .unwrap()
        .unwrap();
    assert_eq!(fresh_contents, CONTENTS);
    assert_opened_resource(&fresh_operation, source_id);
}

#[test]
fn files_component_saves_selected_resource_through_service() {
    const ORIGINAL: &[u8] = b"before save";
    const SAVED: &[u8] = b"after save, then navigate back";
    const CHILD_CONTENTS: &[u8] = b"child entry";
    const CHILD_SAVED: &[u8] = b"child saved in the active folder\n";
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("browse")).unwrap();
    fs::write(temp.path().join("browse/inside.txt"), CHILD_CONTENTS).unwrap();
    fs::write(temp.path().join("draft.txt"), ORIGINAL).unwrap();
    let file_location = Location::parse("draft.txt").unwrap();
    let browse_location = Location::parse("browse").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(browse_location.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("browse/inside.txt").unwrap(),
                CapabilityRight::Write,
            ),
            CapabilityGrant::allow(
                Location::parse("browse/inside.txt").unwrap(),
                CapabilityRight::Read,
            ),
            CapabilityGrant::allow(file_location.clone(), CapabilityRight::Write),
            CapabilityGrant::allow(file_location, CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let selected_id = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "draft.txt")
        .unwrap()
        .id;
    component.select(selected_id, false).unwrap();

    let (saved, operation) = component.save_selected(SAVED, Actor::User).unwrap();

    assert_eq!(saved.name.as_str(), "draft.txt");
    assert_eq!(operation.action_id, "files.write");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(operation.affected, vec![selected_id]);
    assert_file_bytes(temp.path().join("draft.txt"), SAVED);
    assert_eq!(saved.id, selected_id);
    assert_eq!(saved.name.as_str(), "draft.txt");
    assert_eq!(saved.size_bytes, Some(SAVED.len() as u64));
    assert!(component.state().entries.contains(&saved));
    assert!(component.state().selected.contains(&saved.id));
    assert_eq!(component.state().focused, Some(saved.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(saved.id)
    );

    component.navigate(browse_location).unwrap();
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    let child_entry = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "inside.txt")
        .unwrap()
        .clone();
    component.select(child_entry.id, false).unwrap();
    let child_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(child_inspector.id, child_entry.id);
    assert_eq!(child_inspector.name.as_str(), "inside.txt");
    assert_eq!(
        child_inspector.size_bytes,
        Some(CHILD_CONTENTS.len() as u64)
    );
    let (saved_child, save_operation) = component.save_selected(CHILD_SAVED, Actor::User).unwrap();
    assert_eq!(save_operation.action_id, "files.write");
    assert_eq!(save_operation.outcome, OperationOutcome::Applied);
    assert_eq!(save_operation.affected, vec![child_entry.id]);
    assert_eq!(saved_child.id, child_entry.id);
    assert_eq!(saved_child.size_bytes, Some(CHILD_SAVED.len() as u64));
    assert_file_bytes(temp.path().join("browse/inside.txt"), CHILD_SAVED);
    assert!(component.state().selected.contains(&child_entry.id));
    assert_eq!(component.state().focused, Some(child_entry.id));
    let saved_child_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(saved_child_inspector.id, child_entry.id);
    assert_eq!(saved_child_inspector.name.as_str(), "inside.txt");
    assert_eq!(
        saved_child_inspector.size_bytes,
        Some(CHILD_SAVED.len() as u64)
    );
    let (child_contents, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(child_contents, CHILD_SAVED);
    assert_opened_resource(&operation, child_entry.id);

    assert!(component.navigate_parent().unwrap());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());

    let returned = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "draft.txt")
        .unwrap()
        .clone();
    assert_eq!(returned.id, saved.id);
    assert_eq!(returned.size_bytes, Some(SAVED.len() as u64));
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.id == saved.id)
            .count(),
        1
    );
    component.select(returned.id, false).unwrap();
    let inspector = component.state().layout().inspector.unwrap();
    assert_eq!(inspector.id, saved.id);
    assert_eq!(inspector.name.as_str(), "draft.txt");
    assert_eq!(inspector.size_bytes, Some(SAVED.len() as u64));

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(canvas.texts.iter().any(|text| text == "F: draft.txt"));
    assert!(canvas.texts.iter().any(|text| text == "draft.txt"));

    let (reopened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(reopened, SAVED);
    assert_eq!(operation.action_id, "files.open");
}

#[test]
fn files_component_trashes_selected_resource_and_restores_it_into_visible_listing() {
    const CONTENTS: &[u8] = b"trash restore component fixture";
    let temp = TempSandbox::new();
    fs::write(temp.path().join("recover.txt"), CONTENTS).unwrap();
    let file_location = Location::parse("recover.txt").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(file_location.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(file_location.clone(), CapabilityRight::Read),
            CapabilityGrant::allow(file_location.clone(), CapabilityRight::Delete),
            CapabilityGrant::allow(file_location, CapabilityRight::Restore),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    assert!(!temp.path().join(".nagi-files").exists());
    component.refresh().unwrap();
    assert!(!temp.path().join(".nagi-files").exists());
    let original = component.state().entries[0].clone();
    component.select(original.id, false).unwrap();

    let (trashed, trash_operation) = component.trash_selected(Actor::User).unwrap();

    assert!(temp.path().join(".nagi-files/trash").is_dir());
    assert_eq!(trashed.id, original.id);
    assert_eq!(trash_operation.action_id, "files.delete");
    assert_eq!(trash_operation.outcome, OperationOutcome::Applied);
    assert!(component.state().entries.is_empty());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert_eq!(component.state().layout().inspector, None);
    assert!(!temp.path().join("recover.txt").exists());
    assert_eq!(component.list_trash().unwrap(), vec![trashed.clone()]);

    let (restored, restore_operation) = component
        .restore_trash_item(trashed.id, Actor::User)
        .unwrap();

    assert_eq!(restored.id, original.id);
    assert_eq!(restored.name, original.name);
    assert_eq!(restored.location, original.location);
    assert_eq!(restore_operation.action_id, "files.restore");
    assert_eq!(restore_operation.outcome, OperationOutcome::Applied);
    assert_eq!(component.state().entries, vec![restored.clone()]);
    assert!(component.state().selected.contains(&restored.id));
    assert_eq!(component.state().focused, Some(restored.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(restored.id)
    );
    assert_eq!(component.list_trash().unwrap(), Vec::new());

    let (reopened, open_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(reopened, CONTENTS);
    assert_eq!(open_operation.action_id, "files.open");
    assert_file_bytes(temp.path().join("recover.txt"), CONTENTS);
}

#[test]
fn files_component_restore_then_parent_navigation_presents_item_once() {
    const CONTENTS: &[u8] = b"restored after navigating away";
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("browse")).unwrap();
    fs::write(temp.path().join("recover.txt"), CONTENTS).unwrap();
    fs::write(temp.path().join("browse/nested.txt"), b"nested").unwrap();

    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let original = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "recover.txt")
        .unwrap()
        .clone();
    component.select(original.id, false).unwrap();

    let (trashed, _) = component.trash_selected(Actor::User).unwrap();
    assert_eq!(trashed.id, original.id);
    component
        .navigate(Location::parse("browse").unwrap())
        .unwrap();

    let (restored, operation) = component
        .restore_trash_item(trashed.id, Actor::User)
        .unwrap();

    assert_eq!(restored.id, original.id);
    assert_eq!(restored.location, Location::root());
    assert_eq!(operation.action_id, "files.restore");
    assert_eq!(
        component.state().location,
        Location::parse("browse").unwrap()
    );
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.id == restored.id)
            .count(),
        0,
        "restoring outside the current view must not append a presented row"
    );

    assert!(component.navigate_parent().unwrap());

    let restored_rows = component
        .state()
        .entries
        .iter()
        .filter(|entry| entry.id == restored.id)
        .count();
    assert_eq!(restored_rows, 1);
    assert_eq!(component.state().entries.len(), 2);
    assert_eq!(component.state().selected.len(), 0);
    assert_eq!(component.state().focused, None);
    assert_eq!(component.list_trash().unwrap(), Vec::new());

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(
        canvas
            .texts
            .iter()
            .filter(|text| text.contains("recover.txt"))
            .count(),
        1,
        "the restored item must be presented once after returning to its parent"
    );
    assert_eq!(canvas.selected_rows, 0);
    assert_file_bytes(temp.path().join("recover.txt"), CONTENTS);
}

#[test]
fn files_component_parent_navigation_refreshes_external_parent_listing() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("browse")).unwrap();
    fs::write(temp.path().join("before.txt"), b"before parent navigation").unwrap();
    fs::write(
        temp.path().join("retained.txt"),
        b"unchanged while in the empty child folder",
    )
    .unwrap();

    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    assert_eq!(component.state().location, Location::root());
    assert_eq!(component.state().breadcrumbs.len(), 1);
    assert_eq!(component.state().breadcrumbs[0].label, "Home");
    assert_eq!(component.state().breadcrumbs[0].location, Location::root());
    let original_folder = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "browse")
        .unwrap()
        .clone();
    let before_entry = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "before.txt")
        .unwrap()
        .clone();
    assert!(component
        .state()
        .entries
        .iter()
        .any(|entry| entry.name.as_str() == "before.txt"));
    component.select(before_entry.id, false).unwrap();
    assert_eq!(component.state().focused, Some(before_entry.id));

    component
        .navigate(original_folder.child_location())
        .unwrap();
    assert_eq!(component.state().location, original_folder.child_location());
    assert_eq!(component.state().breadcrumbs.len(), 2);
    assert_eq!(component.state().breadcrumbs[0].label, "Home");
    assert_eq!(component.state().breadcrumbs[0].location, Location::root());
    assert_eq!(component.state().breadcrumbs[1].label, "browse");
    assert_eq!(
        component.state().breadcrumbs[1].location,
        original_folder.child_location()
    );
    assert!(component.state().entries.is_empty());
    assert_eq!(component.state().load_state, crate::ViewLoadState::Ready);
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());

    fs::rename(
        temp.path().join("before.txt"),
        temp.path().join("after.txt"),
    )
    .unwrap();
    fs::write(
        temp.path().join("arrived.txt"),
        b"arrived while in child folder",
    )
    .unwrap();

    assert!(component.navigate_parent().unwrap());

    assert_eq!(component.state().location, Location::root());
    assert_eq!(component.state().breadcrumbs.len(), 1);
    assert_eq!(component.state().breadcrumbs[0].label, "Home");
    assert_eq!(component.state().breadcrumbs[0].location, Location::root());
    assert_eq!(component.state().load_state, crate::ViewLoadState::Ready);
    assert_eq!(component.state().entries.len(), 4);
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    assert!(!component
        .state()
        .entries
        .iter()
        .any(|entry| entry.name.as_str() == "before.txt"));
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.name.as_str() == "browse")
            .count(),
        1
    );
    for name in ["after.txt", "arrived.txt", "retained.txt"] {
        assert_eq!(
            component
                .state()
                .entries
                .iter()
                .filter(|entry| entry.name.as_str() == name)
                .count(),
            1,
            "parent refresh should present {name} exactly once"
        );
    }
    let retained = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "retained.txt")
        .unwrap();
    assert_eq!(
        retained.size_bytes,
        Some(b"unchanged while in the empty child folder".len() as u64)
    );
    assert_file_bytes(
        temp.path().join("retained.txt"),
        b"unchanged while in the empty child folder",
    );

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(!canvas.texts.iter().any(|text| text.contains("before.txt")));
    for name in ["browse", "after.txt", "arrived.txt", "retained.txt"] {
        assert_eq!(
            canvas
                .texts
                .iter()
                .filter(|text| text.contains(name))
                .count(),
            1,
            "the refreshed parent view should draw {name} exactly once"
        );
    }
}

#[test]
fn files_component_parent_return_clears_inspector_and_reloads_saved_tags() {
    const CONTENTS: &[u8] = b"saved metadata survives leaving and returning to the parent";
    const CHILD_CONTENTS: &[u8] = b"child focus must not leak into its parent";

    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("browse")).unwrap();
    fs::write(temp.path().join("report.txt"), CONTENTS).unwrap();
    fs::write(temp.path().join("browse/inside.txt"), CHILD_CONTENTS).unwrap();
    let file_location = Location::parse("report.txt").unwrap();
    let saved_tags = vec!["archive".to_owned(), "日本語".to_owned()];
    let mut seed_provider = SandboxProvider::new(temp.path()).unwrap();
    let tagged = seed_provider.set_tags(&file_location, &saved_tags).unwrap();
    drop(seed_provider);

    let browse_location = Location::parse("browse").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(browse_location.clone(), CapabilityRight::Enumerate),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let before_navigation = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "report.txt")
        .unwrap()
        .clone();
    assert_eq!(before_navigation.id, tagged.id);
    assert_eq!(before_navigation.tags, saved_tags);
    assert_eq!(before_navigation.size_bytes, Some(CONTENTS.len() as u64));
    component.select(before_navigation.id, false).unwrap();
    let selected_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(selected_inspector.id, tagged.id);
    assert_eq!(selected_inspector.tags, saved_tags);
    assert_eq!(selected_inspector.size_bytes, Some(CONTENTS.len() as u64));

    component.navigate(browse_location).unwrap();
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    let child_entry = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "inside.txt")
        .unwrap()
        .clone();
    assert_ne!(child_entry.id, tagged.id);
    assert_eq!(child_entry.size_bytes, Some(CHILD_CONTENTS.len() as u64));
    component.select(child_entry.id, false).unwrap();
    let child_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(child_inspector.id, child_entry.id);
    assert_eq!(child_inspector.name.as_str(), "inside.txt");
    assert_eq!(
        child_inspector.size_bytes,
        Some(CHILD_CONTENTS.len() as u64)
    );

    assert!(component.navigate_parent().unwrap());
    assert_eq!(component.state().location, Location::root());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    let returned_entry = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "report.txt")
        .unwrap()
        .clone();
    assert!(!component
        .state()
        .entries
        .iter()
        .any(|entry| entry.id == child_entry.id));
    assert_eq!(returned_entry.id, tagged.id);
    assert_eq!(returned_entry.tags, saved_tags);
    assert_eq!(returned_entry.size_bytes, Some(CONTENTS.len() as u64));

    component.select(returned_entry.id, false).unwrap();
    let returned_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(returned_inspector.id, tagged.id);
    assert_eq!(returned_inspector.tags, saved_tags);
    assert_eq!(returned_inspector.size_bytes, Some(CONTENTS.len() as u64));
}

#[cfg(unix)]
#[test]
fn files_component_without_delete_right_does_not_create_trash_storage() {
    let temp = TempSandbox::new();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(temp.path().join("visible.txt"), b"read only").unwrap();
    let metadata_root = temp.path().join(".nagi-files");
    let trash_root = metadata_root.join("trash");

    let mut no_grants = FilesComponent::from_authorized_root(
        File::open(temp.path()).unwrap(),
        CapabilitySet::new(),
        Location::root(),
    )
    .unwrap();
    assert!(!metadata_root.exists());
    assert_eq!(
        no_grants.refresh().unwrap_err().kind,
        FilesErrorKind::PermissionDenied
    );
    assert!(!trash_root.exists());
    drop(no_grants);

    let read_only = CapabilitySet::from_grants([
        CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
        CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
    ]);
    let mut component = FilesComponent::from_authorized_root(
        File::open(temp.path()).unwrap(),
        read_only,
        Location::root(),
    )
    .unwrap();
    assert!(!metadata_root.exists());
    component.refresh().unwrap();
    assert_eq!(component.state().entries.len(), 1);
    assert!(!trash_root.exists());
    let selected = component.state().entries[0].id;
    component.select(selected, false).unwrap();
    assert_eq!(
        component.trash_selected(Actor::User).unwrap_err().kind,
        FilesErrorKind::PermissionDenied
    );
    assert!(!trash_root.exists());
    assert_file_bytes(temp.path().join("visible.txt"), b"read only");
}

#[test]
fn files_component_copies_selected_resource_to_another_folder_and_reads_it() {
    const CONTENTS: &[u8] = b"copy component fixture";
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("source")).unwrap();
    fs::create_dir(temp.path().join("destination")).unwrap();
    fs::write(temp.path().join("source/original.txt"), CONTENTS).unwrap();
    let source_location = Location::parse("source").unwrap();
    let destination = Location::parse("destination").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(source_location.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("source/original.txt").unwrap(),
                CapabilityRight::Read,
            ),
            CapabilityGrant::allow(destination.clone(), CapabilityRight::Create),
            CapabilityGrant::allow(destination.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("destination/copied.txt").unwrap(),
                CapabilityRight::Read,
            ),
        ]),
    );
    let mut component = FilesComponent::new(service, source_location.clone());
    component.refresh().unwrap();
    let source = component.state().entries[0].clone();
    component.select(source.id, false).unwrap();

    let (copied, operation) = component
        .copy_selected(
            &destination,
            &FileName::parse("copied.txt").unwrap(),
            Actor::User,
            &CancellationToken::new(),
        )
        .unwrap();

    assert_eq!(copied.location, destination);
    assert_eq!(copied.name.as_str(), "copied.txt");
    assert_eq!(operation.action_id, "files.copy");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(operation.affected, vec![copied.id]);
    assert_eq!(component.state().location, source_location);
    assert_eq!(component.state().entries, vec![source.clone()]);
    assert!(component.state().selected.contains(&source.id));
    assert_eq!(component.state().focused, Some(source.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(source.id)
    );

    component.navigate(destination.clone()).unwrap();
    assert_eq!(component.state().entries, vec![copied.clone()]);
    let listed_copy = &component.state().entries[0];
    assert_eq!(listed_copy.name.as_str(), "copied.txt");
    assert_eq!(listed_copy.size_bytes, Some(CONTENTS.len() as u64));
    component.select(copied.id, false).unwrap();
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(canvas.texts.iter().any(|text| text.contains("copied.txt")));
    assert!(canvas
        .texts
        .iter()
        .any(|text| text == &format!("{} B", CONTENTS.len())));
    let (contents, open_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(contents, CONTENTS);
    assert_eq!(open_operation.action_id, "files.open");
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(copied.id)
    );
    assert_file_bytes(temp.path().join("destination/copied.txt"), CONTENTS);

    assert!(component.navigate_parent().unwrap());
    assert_eq!(component.state().location, Location::root());
    for folder in ["source", "destination"] {
        assert_eq!(
            component
                .state()
                .entries
                .iter()
                .filter(|entry| {
                    entry.kind == crate::EntryKind::Folder && entry.name.as_str() == folder
                })
                .count(),
            1,
            "parent listing contains {folder} once after returning from the destination"
        );
    }
    assert!(component
        .state()
        .entries
        .iter()
        .all(|entry| entry.name.as_str() != "copied.txt"));

    component.navigate(source_location.clone()).unwrap();
    assert_eq!(component.state().entries.len(), 1);
    let original_after_return = &component.state().entries[0];
    assert_eq!(original_after_return.id, source.id);
    assert_eq!(original_after_return.name.as_str(), "original.txt");
    assert_eq!(
        original_after_return.size_bytes,
        Some(CONTENTS.len() as u64)
    );
    assert_file_bytes(temp.path().join("source/original.txt"), CONTENTS);
    component.select(original_after_return.id, false).unwrap();
    let (original_contents, original_open) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(original_open.action_id, "files.open");
    assert_eq!(original_contents, CONTENTS);
}

#[test]
fn files_component_keeps_tags_and_contents_with_same_name_in_distinct_folders() {
    const FILE_NAME: &str = "report.txt";
    const LEFT_CONTENTS: &[u8] = b"left report body";
    const RIGHT_CONTENTS: &[u8] = b"right report body";
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("left")).unwrap();
    fs::create_dir(temp.path().join("right")).unwrap();
    fs::write(temp.path().join("left").join(FILE_NAME), LEFT_CONTENTS).unwrap();
    fs::write(temp.path().join("right").join(FILE_NAME), RIGHT_CONTENTS).unwrap();

    let left_location = Location::parse("left/report.txt").unwrap();
    let right_location = Location::parse("right/report.txt").unwrap();
    let left_tags = vec!["left-only".to_owned(), "日本語".to_owned()];
    let mut seed_provider = SandboxProvider::new(temp.path()).unwrap();
    let tagged_left = seed_provider
        .set_tags(&left_location, &left_tags)
        .unwrap();
    let expected_right = seed_provider.metadata(&right_location).unwrap();
    assert_ne!(tagged_left.id, expected_right.id);
    drop(seed_provider);

    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();

    component.navigate(Location::parse("left").unwrap()).unwrap();
    let left = component.state().entries[0].clone();
    assert_eq!(left.id, tagged_left.id);
    assert_eq!(left.name.as_str(), FILE_NAME);
    assert_eq!(left.tags, left_tags);
    component.select(left.id, false).unwrap();
    let left_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(left_inspector.id, tagged_left.id);
    assert_eq!(left_inspector.tags, left_tags);
    let (opened_left, left_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(opened_left, LEFT_CONTENTS);
    assert_eq!(left_operation.affected, vec![tagged_left.id]);

    component.navigate(Location::parse("right").unwrap()).unwrap();
    let right = component.state().entries[0].clone();
    assert_eq!(right.id, expected_right.id);
    assert_eq!(right.name.as_str(), FILE_NAME);
    assert_ne!(right.id, tagged_left.id);
    assert!(right.tags.is_empty());
    component.select(right.id, false).unwrap();
    let right_inspector = component.state().layout().inspector.unwrap();
    assert_eq!(right_inspector.id, right.id);
    assert!(right_inspector.tags.is_empty());
    let (opened_right, right_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(opened_right, RIGHT_CONTENTS);
    assert_eq!(right_operation.affected, vec![right.id]);
}

#[test]
fn files_component_inspector_sizes_match_opened_kib_sized_files() {
    const FIRST_SIZE: usize = 1_536;
    const SECOND_SIZE: usize = 4_097;

    let temp = TempSandbox::new();
    let first_contents = vec![b'A'; FIRST_SIZE];
    let second_contents = vec![b'B'; SECOND_SIZE];
    fs::write(temp.path().join("first.bin"), &first_contents).unwrap();
    fs::write(temp.path().join("second.bin"), &second_contents).unwrap();
    let first_location = Location::parse("first.bin").unwrap();
    let second_location = Location::parse("second.bin").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let first = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.location.join(&entry.name) == first_location)
        .unwrap()
        .clone();
    let second = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.location.join(&entry.name) == second_location)
        .unwrap()
        .clone();

    for (entry, expected_contents) in [(&first, &first_contents), (&second, &second_contents)] {
        component.select(entry.id, false).unwrap();
        assert_eq!(component.state().selected.len(), 1);
        assert!(component.state().selected.contains(&entry.id));
        assert_eq!(component.state().focused, Some(entry.id));
        let inspector = component.state().layout().inspector.unwrap();
        assert_eq!(inspector.id, entry.id);
        assert_eq!(inspector.name, entry.name);
        assert_eq!(inspector.size_bytes, Some(expected_contents.len() as u64));

        let (opened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
        assert_opened_resource(&operation, entry.id);
        assert_eq!(opened.as_slice(), expected_contents);

        let inspector_after_open = component.state().layout().inspector.unwrap();
        assert_eq!(inspector_after_open.id, entry.id);
        assert_eq!(inspector_after_open.name, entry.name);
        assert_eq!(
            inspector_after_open.size_bytes,
            Some(expected_contents.len() as u64)
        );
        let mut canvas = FilesComponentCanvas::default();
        component.draw(
            &mut canvas,
            FilesCanvasRect::new(0, 0, 640, 360),
            "This folder is empty.",
            Locale::EnUs,
        );
        assert!(canvas.texts.iter().any(|text| text == entry.name.as_str()));
        assert!(canvas
            .texts
            .iter()
            .any(|text| text == &format!("{} B", expected_contents.len())));
    }

    fs::rename(
        temp.path().join("first.bin"),
        temp.path().join("z-first.bin"),
    )
    .unwrap();
    fs::rename(
        temp.path().join("second.bin"),
        temp.path().join("a-second.bin"),
    )
    .unwrap();
    component.refresh().unwrap();
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["a-second.bin", "z-first.bin"],
        "the display order changes before the reopened reads"
    );
    let second_after_reorder = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "a-second.bin")
        .unwrap()
        .clone();
    let first_after_reorder = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "z-first.bin")
        .unwrap()
        .clone();
    #[cfg(unix)]
    {
        assert!(component
            .state()
            .selected
            .contains(&second_after_reorder.id));
        assert_eq!(component.state().focused, Some(second_after_reorder.id));
        let inspector = component.state().layout().inspector.unwrap();
        assert_eq!(inspector.id, second_after_reorder.id);
        assert_eq!(inspector.size_bytes, Some(SECOND_SIZE as u64));
    }

    for (entry, expected_contents) in [
        (&second_after_reorder, second_contents.as_slice()),
        (&first_after_reorder, first_contents.as_slice()),
    ] {
        component.select(entry.id, false).unwrap();
        assert_eq!(component.state().selected.len(), 1);
        assert!(component.state().selected.contains(&entry.id));
        assert_eq!(component.state().focused, Some(entry.id));
        let inspector = component.state().layout().inspector.unwrap();
        assert_eq!(inspector.id, entry.id);
        assert_eq!(inspector.size_bytes, Some(expected_contents.len() as u64));

        let mut canvas = FilesComponentCanvas::default();
        component.draw(
            &mut canvas,
            FilesCanvasRect::new(0, 0, 640, 360),
            "This folder is empty.",
            Locale::EnUs,
        );
        assert!(canvas
            .texts
            .iter()
            .any(|text| text == &format!("{} B", expected_contents.len())));

        let (opened, operation) = component.open_selected(Actor::User).unwrap().unwrap();
        assert_opened_resource(&operation, entry.id);
        assert_eq!(opened.as_slice(), expected_contents);
    }
    assert_eq!(component.state().focused, Some(first_after_reorder.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| (entry.id, entry.size_bytes)),
        Some((first_after_reorder.id, Some(FIRST_SIZE as u64)))
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        fn allocated_bytes(path: &Path) -> std::io::Result<u64> {
            let metadata = fs::symlink_metadata(path)?;
            let own = metadata.blocks().saturating_mul(512);
            if metadata.is_dir() {
                fs::read_dir(path)?.try_fold(own, |total, entry| {
                    allocated_bytes(&entry?.path()).map(|size| total.saturating_add(size))
                })
            } else {
                Ok(own)
            }
        }

        println!(
            "NAGI_FILES_INSPECTOR_REORDER_SCRATCH path={} allocated_bytes={}",
            temp.path().display(),
            allocated_bytes(temp.path()).expect("measure task-owned scratch before cleanup")
        );
    }
}

#[test]
fn files_component_copies_selected_resource_within_visible_folder_and_selects_copy() {
    const CONTENTS: &[u8] = b"same-folder copy keeps its source independent";

    let temp = TempSandbox::new();
    let source_path = temp.path().join("source.txt");
    let copy_path = temp.path().join("copy.txt");
    fs::write(&source_path, CONTENTS).unwrap();
    let source_location = Location::parse("source.txt").unwrap();
    let copy_location = Location::parse("copy.txt").unwrap();
    let root = Location::root();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(root.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(root.clone(), CapabilityRight::Create),
            CapabilityGrant::allow(source_location.clone(), CapabilityRight::Read),
            CapabilityGrant::allow(copy_location.clone(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, root.clone());
    component.refresh().unwrap();
    let source = component.state().entries[0].clone();
    component.select(source.id, false).unwrap();

    let (copied, operation) = component
        .copy_selected(
            &root,
            &FileName::parse("copy.txt").unwrap(),
            Actor::User,
            &CancellationToken::new(),
        )
        .unwrap();

    assert_eq!(operation.action_id, "files.copy");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(operation.affected, vec![copied.id]);
    assert_ne!(copied.id, source.id);
    assert_eq!(copied.location, root);
    assert_eq!(copied.name.as_str(), "copy.txt");
    assert_eq!(component.state().entries.len(), 2);
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.id == source.id)
            .count(),
        1
    );
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.id == copied.id)
            .count(),
        1
    );
    assert_file_bytes(&source_path, CONTENTS);
    assert_file_bytes(&copy_path, CONTENTS);
    assert_eq!(component.state().selected.len(), 2);
    assert!(component.state().selected.contains(&source.id));
    assert!(component.state().selected.contains(&copied.id));
    assert_eq!(component.state().focused, Some(copied.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(copied.id)
    );

    component.refresh().unwrap();

    assert_eq!(component.state().location, root);
    assert_eq!(component.state().entries.len(), 2);
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.id == source.id)
            .count(),
        1
    );
    assert_eq!(
        component
            .state()
            .entries
            .iter()
            .filter(|entry| entry.id == copied.id && entry.name.as_str() == "copy.txt")
            .count(),
        1
    );
    assert!(component.state().selected.contains(&source.id));
    assert!(component.state().selected.contains(&copied.id));
    assert_eq!(component.state().focused, Some(copied.id));
    let inspector = component.state().layout().inspector.unwrap();
    assert_eq!(inspector.id, copied.id);
    assert_eq!(inspector.name.as_str(), "copy.txt");
    assert_eq!(inspector.size_bytes, Some(CONTENTS.len() as u64));

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(canvas.texts.iter().any(|text| text == "F: source.txt"));
    assert!(canvas.texts.iter().any(|text| text == "F: copy.txt"));
    assert!(canvas.texts.iter().any(|text| text == "copy.txt"));
    assert_eq!(canvas.selected_rows, 2);

    let (opened, open_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(open_operation.action_id, "files.open");
    assert_eq!(opened, CONTENTS);
}

#[test]
fn files_component_copy_to_another_folder_keeps_the_source_view_after_conflict() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("archive")).unwrap();
    fs::write(temp.path().join("report.txt"), b"source").unwrap();
    fs::write(temp.path().join("archive/report.txt"), b"occupied").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let source = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "report.txt")
        .unwrap()
        .id;
    component.select(source, false).unwrap();
    let archive = Location::parse("archive").unwrap();
    let cancellation = CancellationToken::new();
    let conflict = component
        .copy_selected(
            &archive,
            &FileName::parse("report.txt").unwrap(),
            Actor::User,
            &cancellation,
        )
        .unwrap_err();
    assert_eq!(conflict.kind, FilesErrorKind::Conflict);
    assert_eq!(component.state().focused, Some(source));
    assert_file_bytes(temp.path().join("archive/report.txt"), b"occupied");

    let (copied, operation) = component
        .copy_selected(
            &archive,
            &FileName::parse("report-copy.txt").unwrap(),
            Actor::User,
            &cancellation,
        )
        .unwrap();
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_ne!(copied.id, source);
    assert_eq!(component.state().location, Location::root());
    assert_eq!(component.state().focused, Some(source));
    assert!(!component
        .state()
        .entries
        .iter()
        .any(|row| row.id == copied.id));
    assert_file_bytes(temp.path().join("report.txt"), b"source");
    assert_file_bytes(temp.path().join("archive/report.txt"), b"occupied");

    component.navigate(archive).unwrap();
    component.select(copied.id, false).unwrap();
    let (contents, _) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(contents, b"source");
}

#[test]
fn files_component_moves_selected_resource_within_visible_folder_and_updates_row() {
    const CONTENTS: &[u8] = b"same-folder move preserves the resource";

    let temp = TempSandbox::new();
    let source_path = temp.path().join("before.txt");
    let moved_path = temp.path().join("after.txt");
    fs::write(&source_path, CONTENTS).unwrap();
    let source_location = Location::parse("before.txt").unwrap();
    let moved_location = Location::parse("after.txt").unwrap();
    let root = Location::root();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(root.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(root.clone(), CapabilityRight::Create),
            CapabilityGrant::allow(source_location.clone(), CapabilityRight::Move),
            CapabilityGrant::allow(moved_location.clone(), CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, root.clone());
    component.refresh().unwrap();
    let source = component.state().entries[0].clone();
    component.select(source.id, false).unwrap();

    let (moved, operation) = component
        .move_selected(&root, &FileName::parse("after.txt").unwrap(), Actor::User)
        .unwrap();

    assert_eq!(operation.action_id, "files.move");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(operation.affected, vec![moved.id]);
    assert_eq!(moved.id, source.id);
    assert_eq!(moved.location, root);
    assert_eq!(moved.name.as_str(), "after.txt");
    assert_eq!(component.state().entries.len(), 1);
    assert_eq!(component.state().entries[0].id, source.id);
    assert_eq!(component.state().entries[0].name.as_str(), "after.txt");
    assert!(!component
        .state()
        .entries
        .iter()
        .any(|entry| entry.name.as_str() == "before.txt"));
    assert!(!source_path.exists());
    assert_file_bytes(&moved_path, CONTENTS);
    assert_eq!(component.state().selected.len(), 1);
    assert!(component.state().selected.contains(&source.id));
    assert_eq!(component.state().focused, Some(source.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(source.id)
    );

    component.refresh().unwrap();

    assert_eq!(component.state().location, root);
    assert_eq!(component.state().entries.len(), 1);
    assert_eq!(component.state().entries[0].id, source.id);
    assert_eq!(component.state().entries[0].name.as_str(), "after.txt");
    assert_eq!(component.state().selected.len(), 1);
    assert!(component.state().selected.contains(&source.id));
    assert_eq!(component.state().focused, Some(source.id));
    let inspector = component.state().layout().inspector.unwrap();
    assert_eq!(inspector.id, source.id);
    assert_eq!(inspector.name.as_str(), "after.txt");
    assert_eq!(inspector.size_bytes, Some(CONTENTS.len() as u64));

    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert!(canvas.texts.iter().any(|text| text == "F: after.txt"));
    assert!(!canvas.texts.iter().any(|text| text == "F: before.txt"));
    assert!(canvas.texts.iter().any(|text| text == "after.txt"));
    assert_eq!(canvas.selected_rows, 1);

    let (opened, open_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(open_operation.action_id, "files.open");
    assert_eq!(opened, CONTENTS);
}

#[test]
fn files_component_moves_selected_resource_to_another_folder_and_reads_it() {
    const CONTENTS: &[u8] = b"move component fixture";
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("source")).unwrap();
    fs::create_dir(temp.path().join("destination")).unwrap();
    fs::write(temp.path().join("source/original.txt"), CONTENTS).unwrap();
    let source_location = Location::parse("source").unwrap();
    let destination = Location::parse("destination").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(source_location.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("source/original.txt").unwrap(),
                CapabilityRight::Move,
            ),
            CapabilityGrant::allow(destination.clone(), CapabilityRight::Create),
            CapabilityGrant::allow(destination.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(
                Location::parse("destination/moved.txt").unwrap(),
                CapabilityRight::Read,
            ),
        ]),
    );
    let mut component = FilesComponent::new(service, source_location.clone());
    component.refresh().unwrap();
    let source = component.state().entries[0].clone();
    component.select(source.id, false).unwrap();

    let (moved, operation) = component
        .move_selected(
            &destination,
            &FileName::parse("moved.txt").unwrap(),
            Actor::User,
        )
        .unwrap();

    assert_eq!(moved.location, destination);
    assert_eq!(moved.name.as_str(), "moved.txt");
    assert_eq!(operation.action_id, "files.move");
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(operation.affected, vec![moved.id]);
    assert!(component.state().entries.is_empty());
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert_eq!(component.state().layout().inspector, None);
    assert!(!temp.path().join("source/original.txt").exists());

    component.navigate(destination.clone()).unwrap();
    assert_eq!(component.state().entries, vec![moved.clone()]);
    component.select(moved.id, false).unwrap();
    let (contents, open_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(contents, CONTENTS);
    assert_eq!(open_operation.action_id, "files.open");
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(moved.id)
    );
    assert_file_bytes(temp.path().join("destination/moved.txt"), CONTENTS);

    assert!(component.navigate_parent().unwrap());
    assert_eq!(component.state().location, Location::root());
    for folder in ["source", "destination"] {
        assert_eq!(
            component
                .state()
                .entries
                .iter()
                .filter(|entry| {
                    entry.kind == crate::EntryKind::Folder && entry.name.as_str() == folder
                })
                .count(),
            1,
            "parent listing contains {folder} once after returning from the destination"
        );
    }

    component.navigate(source_location.clone()).unwrap();
    assert!(component.state().entries.is_empty());
    assert!(!temp.path().join("source/original.txt").exists());
    assert_file_bytes(temp.path().join("destination/moved.txt"), CONTENTS);
}

#[test]
fn files_component_move_out_keeps_the_other_selected_resource_openable() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("archive")).unwrap();
    fs::write(temp.path().join("keep.txt"), b"keep here").unwrap();
    fs::write(temp.path().join("move.txt"), b"move away").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let resource = |name| {
        component
            .state()
            .entries
            .iter()
            .find(|entry| entry.name.as_str() == name)
            .unwrap()
            .id
    };
    let retained = resource("keep.txt");
    let moved = resource("move.txt");
    component.select(retained, false).unwrap();
    component.select(moved, true).unwrap();
    let (entry, _) = component
        .move_selected(
            &Location::parse("archive").unwrap(),
            &FileName::parse("moved.txt").unwrap(),
            Actor::User,
        )
        .unwrap();
    assert_eq!(entry.id, moved);
    assert_eq!(component.state().selected, [retained].into_iter().collect());
    assert_eq!(component.state().focused, Some(retained));
    component.refresh().unwrap();
    assert_eq!(component.state().focused, Some(retained));
    let (contents, _) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(contents, b"keep here");
    assert_file_bytes(temp.path().join("archive/moved.txt"), b"move away");
}

#[test]
fn files_component_moves_folder_and_reselects_it_through_sandbox_provider() {
    const CONTENTS: &[u8] = b"moved folder remains readable after reselect\n";

    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("destination")).unwrap();
    fs::create_dir(temp.path().join("work-items")).unwrap();
    fs::write(temp.path().join("work-items/readme.txt"), CONTENTS).unwrap();

    let destination = Location::parse("destination").unwrap();
    let source_location = Location::parse("work-items").unwrap();
    let moved_folder_location = Location::parse("destination/work-items").unwrap();
    let document_location = Location::parse("destination/work-items/readme.txt").unwrap();
    let service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(source_location, CapabilityRight::Move),
            CapabilityGrant::allow(destination.clone(), CapabilityRight::Create),
            CapabilityGrant::allow(destination.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(moved_folder_location.clone(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(document_location, CapabilityRight::Read),
        ]),
    );
    let mut component = FilesComponent::new(service, Location::root());
    component.refresh().unwrap();
    let source = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "work-items")
        .unwrap()
        .clone();
    assert_eq!(source.kind, crate::EntryKind::Folder);
    component.select(source.id, false).unwrap();

    let (moved, operation) = component
        .move_selected(
            &destination,
            &FileName::parse("work-items").unwrap(),
            Actor::User,
        )
        .unwrap();

    assert_eq!(operation.action_id, "files.move");
    assert_eq!(moved.kind, crate::EntryKind::Folder);
    assert_eq!(moved.id, source.id);
    assert_eq!(moved.location, destination);
    assert!(component
        .state()
        .entries
        .iter()
        .all(|entry| entry.name.as_str() != "work-items"));
    assert!(component.state().selected.is_empty());
    assert_eq!(component.state().focused, None);
    assert!(component.state().layout().inspector.is_none());
    assert!(!temp.path().join("work-items/readme.txt").exists());

    component.navigate(destination).unwrap();
    let moved_after_refresh = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "work-items")
        .unwrap()
        .clone();
    assert_eq!(moved_after_refresh.id, source.id);
    component.select(moved_after_refresh.id, false).unwrap();
    assert_eq!(component.state().selected.len(), 1);
    assert!(component.state().selected.contains(&moved.id));
    assert_eq!(component.state().focused, Some(moved.id));
    assert_eq!(
        component
            .state()
            .layout()
            .inspector
            .as_ref()
            .map(|entry| entry.id),
        Some(moved.id)
    );
    let mut canvas = FilesComponentCanvas::default();
    component.draw(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 640, 360),
        "This folder is empty.",
        Locale::EnUs,
    );
    assert_eq!(canvas.selected_rows, 1);
    assert!(canvas.texts.iter().any(|text| text.contains("work-items")));

    component.navigate(moved_folder_location).unwrap();
    let document = component
        .state()
        .entries
        .iter()
        .find(|entry| entry.name.as_str() == "readme.txt")
        .unwrap()
        .clone();
    component.select(document.id, false).unwrap();
    let (contents, open_operation) = component.open_selected(Actor::User).unwrap().unwrap();
    assert_eq!(open_operation.action_id, "files.open");
    assert_eq!(contents, CONTENTS);
}

#[test]
fn sandbox_tags_survive_restart_move_and_trash_restore_without_sidecars() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("destination")).unwrap();
    fs::write(temp.path().join("report.txt"), b"report").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let entry = provider
        .metadata(&Location::parse("report.txt").unwrap())
        .unwrap();
    let tagged = provider
        .set_tags(
            &Location::parse("report.txt").unwrap(),
            &["finance".into(), "東京".into()],
        )
        .unwrap();
    assert_eq!(tagged.tags, vec!["finance", "東京"]);
    let moved = provider
        .move_item(
            &Location::parse("report.txt").unwrap(),
            &Location::parse("destination").unwrap(),
            &FileName::parse("report.txt").unwrap(),
        )
        .unwrap();
    assert_eq!(moved.id, entry.id);
    assert_eq!(moved.tags, vec!["finance", "東京"]);
    drop(provider);
    provider = SandboxProvider::new(temp.path()).unwrap();
    assert_eq!(
        provider
            .metadata(&Location::parse("destination/report.txt").unwrap())
            .unwrap()
            .tags,
        vec!["finance", "東京"]
    );
    let trashed = provider
        .trash(&Location::parse("destination/report.txt").unwrap())
        .unwrap();
    provider.restore(trashed.id).unwrap();
    assert_eq!(
        provider
            .metadata(&Location::parse("destination/report.txt").unwrap())
            .unwrap()
            .tags,
        vec!["finance", "東京"]
    );
    let internal_files = fs::read_dir(temp.path().join(".nagi-files"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .collect::<Vec<_>>();
    assert!(internal_files.iter().any(|name| name == "tags-v1"));
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
}

#[test]
fn permanent_delete_requires_a_bound_one_use_confirmation() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("old.txt").unwrap(), b"old")
        .unwrap();
    let (trash, _) = service.trash(&source, Actor::User).unwrap();
    let challenge = service.request_permanent_delete(trash.id).unwrap();
    assert_eq!(service.list_trash().unwrap().len(), 1);
    assert_eq!(
        service
            .confirm_permanent_delete(challenge.clone(), Actor::Agent)
            .unwrap_err()
            .kind,
        FilesErrorKind::PermissionRequired
    );
    assert_eq!(service.list_trash().unwrap().len(), 1);
    let replay = challenge.clone();
    let result = service
        .confirm_permanent_delete(challenge, Actor::User)
        .unwrap();
    assert_eq!(result.reversibility, Reversibility::Irreversible);
    assert_eq!(result.checkpoint, HookStatus::NotApplicable);
    assert!(service.list_trash().unwrap().is_empty());
    assert_eq!(
        service
            .confirm_permanent_delete(replay, Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::InvalidConfirmation
    );
}

#[test]
fn preview_input_navigation_selects_folder_in_three_pane_view() {
    let mut service = memory_service();
    let mut app = FilesApp::new(Location::root());

    dispatch_preview_input("ls", &mut service, &mut app).unwrap();
    assert!(app.state.entries.is_empty());
    dispatch_preview_input("mkdir LinuxFilesSmoke", &mut service, &mut app).unwrap();

    dispatch_preview_input("cd LinuxFilesSmoke", &mut service, &mut app).unwrap();
    assert_eq!(
        app.state.location,
        Location::parse("LinuxFilesSmoke").unwrap()
    );
    assert_eq!(
        app.state.breadcrumbs.last().unwrap().label,
        "LinuxFilesSmoke"
    );
    dispatch_preview_input("ls", &mut service, &mut app).unwrap();
    assert!(app.state.entries.is_empty());

    dispatch_preview_input("up", &mut service, &mut app).unwrap();
    assert_eq!(app.state.location, Location::root());
    dispatch_preview_input("select 1", &mut service, &mut app).unwrap();

    let layout = app.state.layout();
    let folder = layout.resources.first().unwrap();
    assert_eq!(folder.kind, EntryKind::Folder);
    assert!(layout.selected.contains(&folder.id));
    assert_eq!(layout.inspector.as_ref().unwrap().id, folder.id);
    let rendered = render_three_pane(&layout, "empty", Locale::EnUs);
    assert!(rendered.contains("1 *[D] LinuxFilesSmoke"));
    assert!(rendered.contains("Location: /"));
}

#[test]
fn preview_input_open_reads_and_displays_file_with_operation_result() {
    const EXPECTED_CONTENTS: &str = "Nagi Files open fixture contents\n";
    const BINARY_CONTENTS: &[u8] = &[0x00, 0xff, 0x80, 0x7f];

    let mut service = memory_service();
    let text_entry = service
        .provider_mut()
        .insert_file(
            &Location::parse("LinuxFilesOpenSmoke.txt").unwrap(),
            EXPECTED_CONTENTS.as_bytes(),
        )
        .unwrap();
    let binary_entry = service
        .provider_mut()
        .insert_file(
            &Location::parse("LinuxFilesOpenSmoke.bin").unwrap(),
            BINARY_CONTENTS,
        )
        .unwrap();
    let mut app = FilesApp::new(Location::root());
    let mut operations = Vec::new();
    let mut displayed_contents = Vec::new();

    dispatch_preview_input_recording(
        "ls",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    let text_index = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == text_entry.id)
        .unwrap()
        + 1;
    dispatch_preview_input_recording(
        &format!("select {text_index}"),
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    dispatch_preview_input_recording(
        "open",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    let binary_index = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == binary_entry.id)
        .unwrap()
        + 1;
    dispatch_preview_input_recording(
        &format!("select {binary_index}"),
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    dispatch_preview_input_recording(
        "open",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();

    assert_eq!(
        displayed_contents,
        [
            EXPECTED_CONTENTS.to_owned(),
            format!("Binary file ({} bytes).", BINARY_CONTENTS.len())
        ]
    );
    assert_eq!(operations.len(), 2);
    assert_eq!(operations[0].action_id, "files.open");
    assert_eq!(operations[0].outcome, crate::OperationOutcome::Applied);
    assert_eq!(
        operations[0].reversibility,
        crate::Reversibility::NoMutation
    );
    assert_eq!(operations[0].affected, vec![text_entry.id]);
    assert_eq!(operations[1].action_id, "files.open");
    assert_eq!(operations[1].outcome, crate::OperationOutcome::Applied);
    assert_eq!(
        operations[1].reversibility,
        crate::Reversibility::NoMutation
    );
    assert_eq!(operations[1].affected, vec![binary_entry.id]);
}

#[test]
fn preview_only_adjacent_selection_uses_current_resource_ids() {
    let mut service = memory_service();
    service
        .provider_mut()
        .insert_file(&Location::parse("alpha.txt").unwrap(), b"alpha")
        .unwrap();
    service
        .provider_mut()
        .insert_file(&Location::parse("bravo.txt").unwrap(), b"bravo")
        .unwrap();
    service
        .provider_mut()
        .insert_file(&Location::parse("charlie.txt").unwrap(), b"charlie")
        .unwrap();
    let mut app = FilesApp::new(Location::root());
    dispatch_preview_input("ls", &mut service, &mut app).unwrap();
    let ids = app
        .state
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 3);

    assert!(
        crate::preview_cli::dispatch_input_line("next", &mut service, &mut app, |_| {}, |_| {})
            .is_none(),
        "adjacent-selection commands are preview-only"
    );
    assert!(
        crate::preview_cli::dispatch_preview_only_line("next", &mut app)
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![ids[0]]
    );
    assert_eq!(app.state.focused, Some(ids[0]));

    assert!(
        crate::preview_cli::dispatch_preview_only_line("next", &mut app)
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![ids[1]]
    );
    assert!(
        crate::preview_cli::dispatch_preview_only_line("previous", &mut app)
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![ids[0]]
    );
    assert!(
        crate::preview_cli::dispatch_preview_only_line("previous", &mut app)
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![ids[0]]
    );
    assert!(
        crate::preview_cli::dispatch_preview_only_line("next", &mut app)
            .unwrap()
            .is_ok()
    );
    assert!(
        crate::preview_cli::dispatch_preview_only_line("next", &mut app)
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![ids[2]]
    );
    assert!(
        crate::preview_cli::dispatch_preview_only_line("next", &mut app)
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![ids[2]]
    );
}

#[test]
fn preview_input_open_without_index_uses_focused_selection_after_refresh_and_multi_selection() {
    const SELECTED_CONTENTS: &str = "originally selected file remains selected";
    const FOCUSED_CONTENTS: &str = "most recently selected file is opened";
    const SELECTED_NAME: &str = "資料.txt";
    const FOCUSED_NAME: &str = "alpha.txt";

    let mut service = memory_service();
    let folder_location = Location::parse("browse").unwrap();
    let folder = service
        .provider_mut()
        .insert_folder(&folder_location)
        .unwrap();
    let alpha = service
        .provider_mut()
        .insert_file(
            &Location::parse(FOCUSED_NAME).unwrap(),
            FOCUSED_CONTENTS.as_bytes(),
        )
        .unwrap();
    let selected = service
        .provider_mut()
        .insert_file(
            &Location::parse(SELECTED_NAME).unwrap(),
            SELECTED_CONTENTS.as_bytes(),
        )
        .unwrap();
    let mut app = FilesApp::new(Location::root());
    let mut operations = Vec::new();
    let mut displayed_contents = Vec::new();

    dispatch_preview_input_recording(
        "ls",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    let selected_index = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == selected.id)
        .unwrap()
        + 1;
    dispatch_preview_input_recording(
        &format!("select {selected_index}"),
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    let alpha_index = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == alpha.id)
        .unwrap()
        + 1;
    dispatch_preview_input_recording(
        &format!("select-add {alpha_index}"),
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    assert_eq!(app.state.selected.len(), 2);
    assert!(app.state.selected.contains(&selected.id));
    assert!(app.state.selected.contains(&alpha.id));
    assert_eq!(app.state.focused, Some(alpha.id));

    service
        .provider_mut()
        .insert_file(
            &Location::parse("0_arrived.txt").unwrap(),
            b"an earlier row inserted after selection",
        )
        .unwrap();
    dispatch_preview_input_recording(
        "ls",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    let selected_index_after_refresh = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == selected.id)
        .unwrap()
        + 1;
    assert_ne!(selected_index_after_refresh, selected_index);
    assert_ne!(app.state.entries[selected_index - 1].id, selected.id);
    let alpha_index_after_refresh = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == alpha.id)
        .unwrap()
        + 1;
    assert_ne!(alpha_index_after_refresh, alpha_index);
    assert_eq!(app.state.selected.len(), 2);
    assert!(app.state.selected.contains(&selected.id));
    assert!(app.state.selected.contains(&alpha.id));
    assert_eq!(app.state.focused, Some(alpha.id));
    assert_eq!(
        app.state.layout().inspector.as_ref().map(|entry| entry.id),
        Some(alpha.id)
    );
    dispatch_preview_input_recording(
        &format!("open {selected_index_after_refresh}"),
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    assert_eq!(displayed_contents, [SELECTED_CONTENTS]);
    assert_eq!(operations.len(), 1);
    assert_opened_resource(&operations[0], selected.id);
    assert_eq!(app.state.focused, Some(alpha.id));
    assert!(app.state.selected.contains(&selected.id));
    assert!(app.state.selected.contains(&alpha.id));

    dispatch_preview_input_recording(
        "open",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();

    assert_eq!(displayed_contents, [SELECTED_CONTENTS, FOCUSED_CONTENTS]);
    assert_eq!(operations.len(), 2);
    assert_opened_resource(&operations[1], alpha.id);
    assert_eq!(app.state.location, Location::root());
    assert_eq!(app.state.focused, Some(alpha.id));
    assert!(app.state.selected.contains(&selected.id));
    assert!(app.state.selected.contains(&alpha.id));

    let folder_index = app
        .state
        .entries
        .iter()
        .position(|entry| entry.id == folder.id)
        .unwrap()
        + 1;
    dispatch_preview_input_recording(
        &format!("select {folder_index}"),
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    dispatch_preview_input_recording(
        "open",
        &mut service,
        &mut app,
        &mut operations,
        &mut displayed_contents,
    )
    .unwrap();
    assert_eq!(app.state.location, folder_location);
    assert!(app.state.entries.is_empty());
    assert!(app.state.selected.is_empty());
    assert_eq!(app.state.focused, None);
    assert_eq!(folder.kind, EntryKind::Folder);

    dispatch_preview_input("up", &mut service, &mut app).unwrap();
    assert_eq!(app.state.location, Location::root());
    let parent_ids = app
        .state
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    assert_eq!(parent_ids.len(), 4);
    dispatch_preview_input("up", &mut service, &mut app).unwrap();
    assert_eq!(app.state.location, Location::root());
    assert_eq!(
        app.state
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        parent_ids,
        "Back at the Files root must not move outside the provider root"
    );
    assert_eq!(
        crate::preview_cli::resolve_location(&Location::root(), "..")
            .unwrap_err()
            .kind,
        crate::FilesErrorKind::SandboxEscape
    );
}

#[test]
fn files_ui_tracks_breadcrumbs_multi_selection_and_empty_loading_error_states() {
    let mut service = memory_service();
    let folder = service
        .provider_mut()
        .create_folder(&Location::root(), &FileName::parse("parent").unwrap())
        .unwrap();
    let nested = folder
        .child_location()
        .join(&FileName::parse("child").unwrap());
    service.provider_mut().insert_folder(&nested).unwrap();
    let first = service
        .provider_mut()
        .insert_file(&Location::parse("parent/first.txt").unwrap(), b"1")
        .unwrap();
    let second = service
        .provider_mut()
        .insert_file(&Location::parse("parent/second.txt").unwrap(), b"2")
        .unwrap();

    let mut app = FilesApp::new(Location::root());
    app.refresh(&mut service).unwrap();
    assert_eq!(app.state.load_state, crate::ViewLoadState::Ready);
    app.navigate(&mut service, Location::parse("parent").unwrap())
        .unwrap();
    assert_eq!(app.state.breadcrumbs.len(), 2);
    app.state.select(first.id, false).unwrap();
    app.state.select(second.id, true).unwrap();
    assert_eq!(app.state.selection_context().len(), 2);
    let layout = app.state.layout();
    let rendered = render_three_pane(&layout, "empty", Locale::JaJp);
    assert!(rendered.contains("場所"));
    assert!(rendered.contains("2 *[F] first.txt"));
    assert!(rendered.contains("3 *[F] second.txt"));
    assert!(rendered.contains("*"));

    app.navigate(&mut service, nested).unwrap();
    assert!(app.state.entries.is_empty());
    let rendered = render_three_pane(&app.state.layout(), "empty-state", Locale::EnUs);
    assert!(rendered.contains("empty-state"));
    assert!(app
        .navigate(&mut service, Location::parse("does-not-exist").unwrap())
        .is_err());
    assert!(matches!(
        app.state.load_state,
        crate::ViewLoadState::Error(FilesErrorKind::NotFound)
    ));
}

#[test]
fn selection_model_handles_a_large_directory_without_losing_identity() {
    let mut service = memory_service();
    for index in 0..2_000 {
        let location = Location::parse(&format!("item-{index:04}.txt")).unwrap();
        service.provider_mut().insert_file(&location, b"").unwrap();
    }
    let mut app = FilesApp::new(Location::root());
    app.refresh(&mut service).unwrap();
    assert_eq!(app.state.entries.len(), 2_000);
    let first = app.state.entries[17].id;
    let last = app.state.entries[1_997].id;
    app.state.select(first, false).unwrap();
    app.state.select(last, true).unwrap();
    assert_eq!(app.state.selected.len(), 2);
    assert!(app
        .state
        .select(crate::ResourceId(u128::MAX), true)
        .is_err());
}

#[test]
fn cancellable_search_visits_a_wide_directory_once() {
    let mut provider = ScopedProbeProvider::default();
    for index in 0..200 {
        let location = Location::parse(&format!("item-{index:03}.txt")).unwrap();
        provider.inner.insert_file(&location, b"").unwrap();
    }
    let expected = provider
        .inner
        .insert_file(&Location::parse("weekly plan.txt").unwrap(), b"")
        .unwrap();
    let primitive_calls = Arc::clone(&provider.primitive_calls);
    let scopes = Arc::clone(&provider.scopes);
    let mut service = FilesService::new(provider, full_capabilities());

    let records = FilesSearchProvider::default()
        .search_cancellable(&mut service, &Location::root(), "plan", 1, &mut || Ok(()))
        .unwrap();

    assert_eq!(records.len(), 1);
    assert_eq!(records[0].resource_id, expected.id);
    assert_eq!(scopes.load(Ordering::Relaxed), 1);
    // One directory enumeration and one authorized metadata readback.
    assert_eq!(primitive_calls.load(Ordering::Relaxed), 2);
}

#[test]
fn search_omits_a_listed_folder_when_the_provider_refuses_to_follow_it() {
    let mut inner = InMemoryProvider::new();
    let folder = Location::parse("archive").unwrap();
    let stable = Location::parse("current plan.txt").unwrap();
    inner.insert_folder(&folder).unwrap();
    inner
        .insert_file(&Location::parse("archive/old plan.txt").unwrap(), b"")
        .unwrap();
    let unchanged = inner.insert_file(&stable, b"").unwrap();
    let provider = ScopedProbeProvider {
        inner,
        list_error: Some((folder.clone(), FilesErrorKind::SymlinkNotAllowed)),
        ..ScopedProbeProvider::default()
    };
    let mut service = FilesService::new(provider, full_capabilities());
    let search = FilesSearchProvider::default();
    let records = search
        .search(&mut service, &Location::root(), "plan", 10)
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].resource_id, unchanged.id);
    assert_eq!(
        search
            .search(&mut service, &folder, "plan", 10)
            .unwrap_err()
            .kind,
        FilesErrorKind::SymlinkNotAllowed
    );
}

#[test]
fn search_omits_a_candidate_whose_metadata_path_is_no_longer_a_directory() {
    let mut inner = InMemoryProvider::new();
    let unavailable = Location::parse("old plan.txt").unwrap();
    inner.insert_file(&unavailable, b"").unwrap();
    let unchanged = inner
        .insert_file(&Location::parse("current plan.txt").unwrap(), b"")
        .unwrap();
    let provider = ScopedProbeProvider {
        inner,
        metadata_error: Some((unavailable, FilesErrorKind::NotDirectory)),
        ..ScopedProbeProvider::default()
    };
    let mut service = FilesService::new(provider, full_capabilities());
    let hits = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "plan", 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].resource_id, unchanged.id);
}

#[test]
fn sandbox_search_keeps_current_hits_when_a_listed_file_moves_before_metadata_readback() {
    check_search_after_listed_file_moves(false);
}

#[test]
fn sandbox_search_keeps_current_hits_when_a_listed_file_is_replaced_before_readback() {
    check_search_after_listed_file_moves(true);
}

fn check_search_after_listed_file_moves(replace: bool) {
    struct MoveBeforeFirstRead {
        grants: CapabilitySet,
        location: Location,
        source: PathBuf,
        destination: PathBuf,
        replace: bool,
        moved: std::cell::Cell<bool>,
    }

    impl CapabilityAuthorizer for MoveBeforeFirstRead {
        fn decide(&self, request: &crate::CapabilityRequest) -> PermissionDecision {
            let decision = self.grants.decide(request);
            if decision == PermissionDecision::Allow
                && request.right == CapabilityRight::Read
                && request.location == self.location
                && !self.moved.replace(true)
            {
                fs::rename(&self.source, &self.destination).unwrap();
                if self.replace {
                    fs::write(&self.source, b"replacement contents").unwrap();
                }
            }
            decision
        }
    }

    let temp = TempSandbox::new();
    let source = temp.path().join("plan.txt");
    let destination = temp.path().join("renamed.txt");
    fs::write(&source, b"moved contents").unwrap();
    fs::write(temp.path().join("current plan.txt"), b"stable contents").unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    let location = Location::parse("plan.txt").unwrap();
    #[cfg(unix)]
    let moving = provider.metadata(&location).unwrap();
    let stable = provider
        .metadata(&Location::parse("current plan.txt").unwrap())
        .unwrap();
    let mut service = FilesService::new(
        provider,
        MoveBeforeFirstRead {
            grants: full_capabilities(),
            location,
            source,
            destination,
            replace,
            moved: std::cell::Cell::new(false),
        },
    );
    let search = FilesSearchProvider::default();
    let hits = search
        .search(&mut service, &Location::root(), "plan", 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].resource_id, stable.id);
    let moved = Location::parse("renamed.txt").unwrap();
    #[cfg(unix)]
    assert_eq!(service.metadata(&moved).unwrap().id, moving.id);
    assert_eq!(service.read_file(&moved).unwrap(), b"moved contents");
}

#[test]
fn search_filters_inaccessible_resources_and_keeps_metadata_only_results() {
    let mut provider = InMemoryProvider::new();
    provider
        .insert_file(&Location::parse("secret-report.txt").unwrap(), b"secret")
        .unwrap();
    let capabilities = CapabilitySet::from_grants([CapabilityGrant::allow(
        Location::root(),
        CapabilityRight::Enumerate,
    )]);
    let mut service = FilesService::new(provider, capabilities);
    let results = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "secret", 10)
        .unwrap();
    assert!(results.is_empty());
}

#[test]
fn search_finds_filename_and_location_metadata_without_reading_content() {
    let mut provider = InMemoryProvider::new();
    let folder = provider
        .create_folder(&Location::root(), &FileName::parse("Reports").unwrap())
        .unwrap();
    provider
        .insert_file(
            &folder
                .child_location()
                .join(&FileName::parse("Annual.txt").unwrap()),
            b"body",
        )
        .unwrap();
    let mut service = FilesService::new(provider, full_capabilities());
    let results = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "annual", 10)
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "Annual.txt");
    assert_eq!(results[0].location.as_str(), "Reports/Annual.txt");
}

#[test]
fn search_normalizes_full_width_and_collapsed_whitespace_in_stored_names() {
    let mut provider = InMemoryProvider::new();
    provider
        .insert_file(&Location::parse("ＰＬＡＮ.txt").unwrap(), b"")
        .unwrap();
    provider
        .insert_file(&Location::parse("Quarterly   Plan.txt").unwrap(), b"")
        .unwrap();
    let mut service = FilesService::new(provider, full_capabilities());

    let full_width = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "plan", 10)
        .unwrap();
    let collapsed = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "quarterly plan", 10)
        .unwrap();

    assert!(full_width
        .iter()
        .any(|record| record.title == "ＰＬＡＮ.txt"));
    assert!(collapsed
        .iter()
        .any(|record| record.title == "Quarterly   Plan.txt"));
}

#[test]
fn search_matches_changed_tags_on_the_selected_refreshed_row_without_indexing_file_contents() {
    let mut service = memory_service();
    let source = service
        .provider_mut()
        .insert_file(&Location::parse("data.bin").unwrap(), b"secret body")
        .unwrap();
    let other = service
        .provider_mut()
        .insert_file(&Location::parse("other.bin").unwrap(), b"other body")
        .unwrap();
    let mut app = FilesApp::new(Location::root());
    app.refresh(&mut service).unwrap();
    app.state.select(source.id, false).unwrap();
    assert_eq!(app.state.focused, Some(source.id));
    assert_eq!(
        app.state.layout().inspector.as_ref().map(|entry| entry.id),
        Some(source.id)
    );

    let tagged = service
        .set_tags(&source, &[Tag::parse("quarterly").unwrap()], Actor::User)
        .unwrap()
        .0;
    app.refresh(&mut service).unwrap();
    let selected_row = app
        .state
        .entries
        .iter()
        .find(|entry| entry.id == source.id)
        .expect("the tagged file remains in the refreshed list");
    assert_eq!(selected_row.tags, vec!["quarterly"]);
    assert_eq!(
        app.state.selected.iter().copied().collect::<Vec<_>>(),
        vec![source.id]
    );
    assert_eq!(app.state.focused, Some(source.id));
    let inspector = app.state.layout().inspector.unwrap();
    assert_eq!(inspector.id, source.id);
    assert_eq!(inspector.tags, vec!["quarterly"]);

    let results = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "quarterly", 10)
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].resource_id, tagged.id);
    assert_eq!(results[0].resource_id, source.id);
    assert_eq!(results[0].tags, vec!["quarterly"]);
    assert!(!app
        .state
        .entries
        .iter()
        .any(|entry| entry.id == other.id && !entry.tags.is_empty()));
    assert!(FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "secret body", 10)
        .unwrap()
        .is_empty());
}

#[test]
fn localization_has_matching_nonempty_english_and_japanese_keys_and_fallback() {
    let english = localization::keys(localization::EN_US);
    let japanese = localization::keys(localization::JA_JP);
    for key in [
        "files.pointer.cancel",
        "files.pointer.apply",
        "files.pointer.back",
        "files.pointer.previous_item",
        "files.pointer.next_item",
        "files.pointer.restore",
        "files.pointer.rename",
        "files.pointer.move",
        "files.pointer.copy",
        "files.pointer.duplicate",
        "files.pointer.trash",
        "files.pointer.previous_page",
        "files.pointer.next_page",
        "files.pointer.parent",
        "files.pointer.open",
        "files.pointer.new",
        "files.pointer.bin",
        "files.pointer.close",
    ] {
        assert!(english.contains(&key), "missing Files pointer label {key}");
    }
    assert_eq!(english, japanese);
    assert!(english.iter().all(|key| {
        localization::text(Locale::EnUs, key).is_some_and(|value| !value.is_empty())
            && localization::text(Locale::JaJp, key).is_some_and(|value| !value.is_empty())
    }));
    assert_eq!(localization::Locale::parse("ja-JP"), Locale::JaJp);
    assert_eq!(localization::Locale::parse("ja"), Locale::JaJp);
    assert_eq!(localization::Locale::parse("fr-FR"), Locale::EnUs);
    assert_eq!(localization::text(Locale::JaJp, "missing.key"), None);
}

#[test]
fn sandbox_enumeration_navigation_unicode_empty_folder_and_metadata() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("empty")).unwrap();
    fs::create_dir(temp.path().join("資料")).unwrap();
    fs::write(temp.path().join("資料/日本語.txt"), "Nagi Files").unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    assert!(provider
        .list(&Location::parse("empty").unwrap())
        .unwrap()
        .is_empty());
    let entries = provider.list(&Location::parse("資料").unwrap()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name.as_str(), "日本語.txt");
    assert_eq!(entries[0].kind, EntryKind::File);
    assert_eq!(entries[0].size_bytes, Some(10));
    assert!(entries[0].modified_at.is_some());
    assert_eq!(
        provider
            .read_file(
                &Location::parse("資料/日本語.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"Nagi Files"
    );
}

#[test]
fn sandbox_rejects_hidden_internal_metadata_and_symlink_path_traversal() {
    let temp = TempSandbox::new();
    let outside = TempSandbox::new();
    fs::write(outside.path().join("secret.txt"), b"outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), temp.path().join("escape")).unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    #[cfg(unix)]
    assert_eq!(
        provider.list(&Location::root()).unwrap()[0].kind,
        EntryKind::Symlink
    );
    assert_eq!(
        provider
            .list(&Location::parse(".nagi-files/trash").unwrap())
            .unwrap_err()
            .kind,
        FilesErrorKind::SandboxEscape
    );
    assert_eq!(
        provider
            .list(&Location::parse(".NAGI-FILES/trash").unwrap())
            .unwrap_err()
            .kind,
        FilesErrorKind::SandboxEscape
    );
    #[cfg(unix)]
    assert_eq!(
        provider
            .list(&Location::parse("escape").unwrap())
            .unwrap_err()
            .kind,
        FilesErrorKind::SymlinkNotAllowed
    );
    assert_file_bytes(outside.path().join("secret.txt"), b"outside");
    #[cfg(unix)]
    {
        let root_alias = outside.path().join("sandbox-root-link");
        std::os::unix::fs::symlink(temp.path(), &root_alias).unwrap();
        assert!(SandboxProvider::new(&root_alias).is_err());
        fs::remove_file(root_alias).unwrap();
    }
}

#[test]
fn sandbox_symlinks_are_presented_but_never_followed_or_copied() {
    let temp = TempSandbox::new();
    let outside = TempSandbox::new();
    fs::write(outside.path().join("private.txt"), b"private").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("private.txt"),
        temp.path().join("link.txt"),
    )
    .unwrap();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    #[cfg(unix)]
    {
        let link = service.list(&Location::root()).unwrap().remove(0);
        assert_eq!(link.kind, EntryKind::Symlink);
        assert_eq!(
            service.open_file(&link, Actor::User).unwrap_err().kind,
            FilesErrorKind::UnsupportedEntry
        );
        assert_eq!(
            service
                .copy(
                    &link,
                    &Location::root(),
                    &FileName::parse("copy.txt").unwrap(),
                    Actor::User,
                    &CancellationToken::new()
                )
                .unwrap_err()
                .kind,
            FilesErrorKind::SymlinkNotAllowed
        );
    }
    assert_file_bytes(outside.path().join("private.txt"), b"private");
}

#[test]
fn sandbox_copy_nested_rename_move_identity_conflicts_and_descendant_guard() {
    let temp = TempSandbox::new();
    fs::create_dir_all(temp.path().join("source/nested")).unwrap();
    fs::create_dir(temp.path().join("destination")).unwrap();
    fs::write(temp.path().join("source/nested/file.txt"), b"payload").unwrap();
    fs::write(temp.path().join("conflict.txt"), b"keep").unwrap();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let source = service
        .list(&Location::root())
        .unwrap()
        .into_iter()
        .find(|item| item.name.as_str() == "source")
        .unwrap();
    let (copy, _) = service
        .copy(
            &source,
            &Location::root(),
            &FileName::parse("source-copy").unwrap(),
            Actor::User,
            &CancellationToken::new(),
        )
        .unwrap();
    assert_ne!(copy.id, source.id);
    assert_file_bytes(temp.path().join("source-copy/nested/file.txt"), b"payload");
    assert_eq!(
        service
            .copy(
                &source,
                &Location::root(),
                &FileName::parse("source-copy").unwrap(),
                Actor::User,
                &CancellationToken::new()
            )
            .unwrap_err()
            .kind,
        FilesErrorKind::Conflict
    );
    let same_directory_conflict = service
        .rename(
            &source,
            &FileName::parse("conflict.txt").unwrap(),
            Actor::User,
        )
        .unwrap_err();
    assert_eq!(same_directory_conflict.kind, FilesErrorKind::Conflict);
    let (renamed, _) = service
        .rename(&copy, &FileName::parse("renamed").unwrap(), Actor::User)
        .unwrap();
    assert_eq!(renamed.id, copy.id);
    let destination = Location::parse("destination").unwrap();
    let (moved, _) = service
        .move_item(
            &renamed,
            &destination,
            &FileName::parse("renamed").unwrap(),
            Actor::User,
        )
        .unwrap();
    assert_eq!(moved.id, copy.id);
    assert_file_bytes(
        temp.path().join("destination/renamed/nested/file.txt"),
        b"payload",
    );
    let error = service
        .move_item(
            &source,
            &Location::parse("source/nested").unwrap(),
            &FileName::parse("inside").unwrap(),
            Actor::User,
        )
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::DestinationInsideSource);
    assert_file_bytes(temp.path().join("conflict.txt"), b"keep");

    #[cfg(unix)]
    {
        drop(service);
        let mut reopened = FilesService::new(
            SandboxProvider::new(temp.path()).unwrap(),
            full_capabilities(),
        );
        let entry = reopened.metadata(&moved.child_location()).unwrap();
        assert_eq!(entry.id, copy.id);
        let nested = Location::parse("destination/renamed/nested/file.txt").unwrap();
        assert_eq!(reopened.read_file(&nested).unwrap(), b"payload");
    }
}

#[test]
fn sandbox_copy_deep_tree_keeps_file_buffers_off_the_recursion_stack() {
    let temp = TempSandbox::new();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let source = provider
        .create_folder(&Location::root(), &FileName::parse("source").unwrap())
        .unwrap();
    fs::write(temp.path().join("source/leaf.txt"), b"deep").unwrap();
    let mut current = source.child_location();
    for _ in 0..160 {
        current = provider
            .create_folder(&current, &FileName::parse("d").unwrap())
            .unwrap()
            .child_location();
    }

    provider
        .copy(
            &source.child_location(),
            &Location::root(),
            &FileName::parse("deep-copy").unwrap(),
            &CancellationToken::new(),
        )
        .unwrap();

    assert_eq!(
        provider
            .read_file(
                &Location::parse("deep-copy/leaf.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"deep"
    );

    let source = provider
        .metadata(&Location::parse("source").unwrap())
        .unwrap();
    let mut service = FilesService::new(provider, full_capabilities());
    let mut checks = 0;
    let error = service
        .copy_cancellable(
            &source,
            &Location::root(),
            &FileName::parse("deep-cancel").unwrap(),
            Actor::User,
            &CancellationToken::new(),
            || {
                checks += 1;
                if checks == 100 {
                    Err(crate::FilesError::new(FilesErrorKind::Cancelled))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();

    assert_eq!(error.kind, FilesErrorKind::Cancelled);
    assert_eq!(
        service
            .metadata(&Location::parse("deep-cancel").unwrap())
            .unwrap_err()
            .kind,
        FilesErrorKind::NotFound
    );
}

#[test]
fn sandbox_missing_source_and_invalid_destination_fail_without_side_effects() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("file.txt"), b"file").unwrap();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let stale = service.list(&Location::root()).unwrap().remove(0);
    fs::remove_file(temp.path().join("file.txt")).unwrap();
    assert_eq!(
        service
            .rename(
                &stale,
                &FileName::parse("renamed.txt").unwrap(),
                Actor::User
            )
            .unwrap_err()
            .kind,
        FilesErrorKind::NotFound
    );
    fs::write(temp.path().join("file.txt"), b"file").unwrap();
    let fresh = service
        .metadata(&Location::parse("file.txt").unwrap())
        .unwrap();
    assert_eq!(
        service
            .copy(
                &fresh,
                &Location::parse("missing").unwrap(),
                &FileName::parse("copy.txt").unwrap(),
                Actor::User,
                &CancellationToken::new()
            )
            .unwrap_err()
            .kind,
        FilesErrorKind::NotFound
    );
    assert!(!temp.path().join("missing/copy.txt").exists());
}

#[test]
fn sandbox_partial_copy_failure_rolls_back_new_destination() {
    let temp = TempSandbox::new();
    let outside = TempSandbox::new();
    fs::create_dir(temp.path().join("source")).unwrap();
    fs::write(temp.path().join("source/a.txt"), b"a").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), temp.path().join("source/escape")).unwrap();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let source = service.list(&Location::root()).unwrap().remove(0);
    assert_eq!(
        service
            .copy(
                &source,
                &Location::root(),
                &FileName::parse("partial-copy").unwrap(),
                Actor::User,
                &CancellationToken::new()
            )
            .unwrap_err()
            .kind,
        FilesErrorKind::SymlinkNotAllowed
    );
    assert!(!temp.path().join("partial-copy").exists());
}

#[test]
fn sandbox_copy_cancellation_creates_no_destination() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("source")).unwrap();
    fs::write(temp.path().join("source/file.txt"), b"contents").unwrap();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let source = service.list(&Location::root()).unwrap().remove(0);
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert_eq!(
        service
            .copy(
                &source,
                &Location::root(),
                &FileName::parse("cancelled-copy").unwrap(),
                Actor::User,
                &cancellation,
            )
            .unwrap_err()
            .kind,
        FilesErrorKind::Cancelled
    );
    assert!(!temp.path().join("cancelled-copy").exists());
    let entries = service.list(&Location::root()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, source.id);
    assert_file_bytes(temp.path().join("source/file.txt"), b"contents");
}

#[test]
fn sandbox_trash_persists_and_restore_preserves_resource_identity() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("restore.txt"), b"restore me").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let original = provider
        .metadata(&Location::parse("restore.txt").unwrap())
        .unwrap();
    let trashed = provider
        .trash(&Location::parse("restore.txt").unwrap())
        .unwrap();
    assert_eq!(trashed.id, original.id);
    assert!(!temp.path().join("restore.txt").exists());
    drop(provider);

    provider = SandboxProvider::new(temp.path()).unwrap();
    assert_eq!(provider.list_trash().unwrap().len(), 1);
    let restored = provider.restore(trashed.id).unwrap();
    assert_eq!(restored.id, original.id);
    assert_eq!(
        provider
            .read_file(
                &Location::parse("restore.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"restore me"
    );
    assert!(provider.list_trash().unwrap().is_empty());
}

#[test]
fn sandbox_trash_persists_across_process_reopen_and_restores_resource_identity() {
    const CHILD_ROOT: &str = "NAGI_FILES_TRASH_REOPEN_CHILD_ROOT";
    const CHILD_ID: &str = "NAGI_FILES_TRASH_REOPEN_CHILD_ID";
    const PARENT_PID: &str = "NAGI_FILES_TRASH_REOPEN_PARENT_PID";
    const CHILD_EXECUTABLE: &str = "NAGI_FILES_TRASH_REOPEN_CHILD_EXECUTABLE";
    const HOLD_OPEN: &str = "NAGI_FILES_TRASH_REOPEN_HOLD_OPEN";
    const TEST_NAME: &str =
        "tests::sandbox_trash_persists_across_process_reopen_and_restores_resource_identity";
    const CONTENTS: &[u8] = b"cross-process restore";

    let location = Location::parse("restore.txt").unwrap();
    let test_executable = std::env::var_os(CHILD_EXECUTABLE)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_exe().unwrap());
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let expected_id = std::env::var(CHILD_ID).expect("child ResourceId");
        let parent_pid = std::env::var(PARENT_PID)
            .expect("parent process id")
            .parse::<u32>()
            .expect("valid parent process id");
        assert_ne!(std::process::id(), parent_pid, "child must be a new process");

        let mut provider = SandboxProvider::new(PathBuf::from(root)).unwrap();
        let trash = provider.list_trash().unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].id.to_string(), expected_id);

        let restored = provider.restore(trash[0].id).unwrap();
        assert_eq!(restored.id.to_string(), expected_id);
        assert_eq!(provider.read_file(&location, crate::MAX_PREVIEW_BYTES).unwrap(), CONTENTS);
        return;
    }

    let temp = TempSandbox::new();
    fs::write(temp.path().join("restore.txt"), CONTENTS).unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let original = provider.metadata(&location).unwrap();
    let trashed = provider.trash(&location).unwrap();
    assert_eq!(trashed.id, original.id);
    drop(provider);

    let child = std::process::Command::new(&test_executable)
        .arg("--exact")
        .arg(TEST_NAME)
        .arg("--nocapture")
        .env(CHILD_ROOT, temp.path())
        .env(CHILD_ID, original.id.to_string())
        .env(PARENT_PID, std::process::id().to_string())
        .env(CHILD_EXECUTABLE, &test_executable)
        .output()
        .expect("launch child test process");
    assert!(
        child.status.success(),
        "child test process failed: status={}\nstdout:\n{}\nstderr:\n{}",
        child.status,
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr),
    );
    assert!(
        String::from_utf8_lossy(&child.stdout).contains("1 passed"),
        "child test harness did not execute the selected test: {}",
        String::from_utf8_lossy(&child.stdout),
    );

    let provider = SandboxProvider::new(temp.path()).unwrap();
    assert!(provider.list_trash().unwrap().is_empty());
    assert_eq!(provider.metadata(&location).unwrap().id, original.id);
    assert_eq!(provider.read_file(&location, crate::MAX_PREVIEW_BYTES).unwrap(), CONTENTS);

    if std::env::var_os(HOLD_OPEN).is_some() {
        println!(
            "NAGI_FILES_CROSS_PROCESS_TRASH_PASS child_reopened=true resource_id={} bytes_match=true trash_empty=true pid1_held=true",
            original.id,
        );
        loop {
            std::thread::sleep(std::time::Duration::from_secs(300));
        }
    }
}

#[cfg(unix)]
#[test]
fn existing_file_save_preserves_tags_and_same_root_hard_link_identity() {
    #[derive(Default)]
    struct SaveCheckpoint(Arc<Mutex<Vec<crate::CheckpointSnapshot>>>);

    impl CheckpointHook for SaveCheckpoint {
        fn checkpoint_before(&mut self, _: &WaybackCheckpointRequest) -> Result<String, String> {
            Err("expected an existing file snapshot".into())
        }

        fn checkpoint_before_with_snapshots(
            &mut self,
            _: &WaybackCheckpointRequest,
            snapshots: &[crate::CheckpointSnapshot],
        ) -> Result<String, String> {
            self.0.lock().unwrap().extend_from_slice(snapshots);
            Ok("save-checkpoint".into())
        }
    }

    let sandbox = TempSandbox::new();
    let location = Location::parse("item.txt").unwrap();
    let alias = Location::parse("alias.txt").unwrap();
    let path = sandbox.path().join(location.as_str());
    let alias_path = sandbox.path().join(alias.as_str());
    fs::write(&path, b"the original longer body").unwrap();
    fs::hard_link(&path, &alias_path).unwrap();

    let mut provider = SandboxProvider::new(sandbox.path()).unwrap();
    let original = provider.set_tags(&location, &["kept".to_owned()]).unwrap();
    let checkpoint = SaveCheckpoint::default();
    let captured = checkpoint.0.clone();
    let mut service =
        FilesService::new(provider, full_capabilities()).with_checkpoint_hook(checkpoint);
    let (saved, result) = service.write_file(&original, b"short", Actor::User).unwrap();
    assert_eq!(saved.id, original.id);
    assert_eq!(result.checkpoint, HookStatus::Created("save-checkpoint".into()));
    let snapshots = captured.lock().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].resource_id, original.id);
    assert_eq!(snapshots[0].location, location);
    assert_eq!(snapshots[0].contents, b"the original longer body");
    drop(service);

    let reopened = SandboxProvider::new(sandbox.path()).unwrap();
    for path in [&location, &alias] {
        let entry = reopened.metadata(path).unwrap();
        assert_eq!(entry.id, original.id);
        assert_eq!(entry.tags, ["kept"]);
        assert_eq!(reopened.read_file(path, 32).unwrap(), b"short");
    }
}

#[cfg(unix)]
#[test]
fn sandbox_resource_read_requires_the_selected_identity() {
    let sandbox = TempSandbox::new();
    let selected = Location::parse("selected.txt").unwrap();
    let other = Location::parse("other.txt").unwrap();
    fs::write(sandbox.path().join(selected.as_str()), b"selected").unwrap();
    fs::write(sandbox.path().join(other.as_str()), b"other").unwrap();
    let provider = SandboxProvider::new(sandbox.path()).unwrap();
    let id = provider.metadata(&selected).unwrap().id;

    assert_eq!(
        provider.read_file_for_resource(&selected, id, 32).unwrap(),
        b"selected"
    );
    assert_eq!(
        provider
            .read_file_for_resource(&other, id, 32)
            .unwrap_err()
            .kind,
        FilesErrorKind::Conflict
    );
}

#[test]
fn write_grant_without_read_does_not_capture_the_old_body_for_wayback() {
    let sandbox = TempSandbox::new();
    let item = Location::parse("private.txt").unwrap();
    let path = sandbox.path().join(item.as_str());
    fs::write(&path, b"original").unwrap();
    let provider = SandboxProvider::new(sandbox.path()).unwrap();
    let original = provider.metadata(&item).unwrap();

    let grants = CapabilitySet::from_grants([
        CapabilityGrant::allow(item.clone(), CapabilityRight::Write),
        CapabilityGrant::deny(item.clone(), CapabilityRight::Read),
    ]);
    let checkpoints = CheckpointRecorder::default();
    let requests = checkpoints.0.clone();
    let mut service = FilesService::new(provider, grants).with_checkpoint_hook(checkpoints);

    let (saved, result) = service
        .write_file(&original, b"updated", Actor::User)
        .unwrap();
    assert_eq!(saved.id, original.id);
    assert_eq!(result.outcome, OperationOutcome::Applied);
    assert!(matches!(result.checkpoint, HookStatus::Failed(_)));
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(
        service.read_file(&item).unwrap_err().kind,
        FilesErrorKind::PermissionDenied
    );
    assert_file_bytes(&path, b"updated");
}

#[test]
fn read_grant_without_write_leaves_the_body_and_checkpoint_untouched() {
    let sandbox = TempSandbox::new();
    let item = Location::parse("document.txt").unwrap();
    fs::write(sandbox.path().join(item.as_str()), b"original").unwrap();
    let provider = SandboxProvider::new(sandbox.path()).unwrap();
    let original = provider.metadata(&item).unwrap();
    let grants = CapabilitySet::from_grants([
        CapabilityGrant::allow(item.clone(), CapabilityRight::Read),
        CapabilityGrant::deny(item.clone(), CapabilityRight::Write),
    ]);
    let checkpoints = CheckpointRecorder::default();
    let requests = checkpoints.0.clone();
    let mut service = FilesService::new(provider, grants).with_checkpoint_hook(checkpoints);

    let error = service
        .write_file(&original, b"updated", Actor::User)
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::PermissionDenied);
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(service.read_file(&item).unwrap(), b"original");
    let reopened = SandboxProvider::new(sandbox.path()).unwrap();
    assert_eq!(reopened.metadata(&item).unwrap().id, original.id);
}

#[test]
fn sandbox_reloads_unindexed_trash_and_restores_the_payload() {
    let temp = TempSandbox::new();
    let internal = temp.path().join(".nagi-files");
    fs::create_dir_all(internal.join("trash")).unwrap();
    // Model a payload moved by an older writer that did not commit an index.
    fs::write(internal.join("trash/1-1700000000"), b"recover me").unwrap();
    let index = internal.join("trash-index-v1");

    let mut reopened = SandboxProvider::new(temp.path()).unwrap();
    let entries = reopened.list_trash().unwrap();
    assert_eq!(entries.len(), 1);
    assert!(
        !index.exists(),
        "opening the provider must remain read-only"
    );
    let restored = reopened.restore(entries[0].id).unwrap();
    assert!(restored.location.is_root());
    assert_file_bytes(temp.path().join(restored.name.as_str()), b"recover me");
    assert!(reopened.list_trash().unwrap().is_empty());
}

#[test]
fn sandbox_hides_dangling_trash_rows_and_rewrites_index_on_next_trash() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("first"), b"first").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    provider.trash(&Location::parse("first").unwrap()).unwrap();
    drop(provider);

    let storage = temp.path().join(".nagi-files");
    let index = storage.join("trash-index-v1");
    let stale_index = fs::read(&index).unwrap();
    let payload = fs::read_dir(storage.join("trash"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    fs::remove_file(payload.path()).unwrap();

    let mut reopened = SandboxProvider::new(temp.path()).unwrap();
    assert!(reopened.list_trash().unwrap().is_empty());
    assert_eq!(fs::read(&index).unwrap(), stale_index);
    fs::write(temp.path().join("second"), b"second").unwrap();
    let second = reopened.trash(&Location::parse("second").unwrap()).unwrap();
    let final_index = fs::read_to_string(index).unwrap();
    assert_eq!(final_index.lines().count(), 1);
    assert!(final_index.starts_with(&second.id.to_string()));
}

#[test]
fn sandbox_root_fallback_requires_restore_permission_at_the_destination() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join("gone")).unwrap();
    fs::write(temp.path().join("gone/item.txt"), b"payload").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let original = Location::parse("gone/item.txt").unwrap();
    let trashed = provider.trash(&original).unwrap();
    fs::remove_dir(temp.path().join("gone")).unwrap();

    let mut denied = FilesService::new(
        provider,
        CapabilitySet::from_grants([CapabilityGrant::allow(original, CapabilityRight::Restore)]),
    );
    assert_eq!(
        denied.restore(trashed.id, Actor::User).unwrap_err().kind,
        FilesErrorKind::PermissionDenied,
    );
    assert!(!temp.path().join("item.txt").exists());
    let mut allowed = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let (entry, _) = allowed.restore(trashed.id, Actor::User).unwrap();
    assert!(entry.location.is_root());
    assert_file_bytes(temp.path().join("item.txt"), b"payload");
}

#[test]
fn sandbox_restore_as_preserves_an_occupied_original_name() {
    let temp = TempSandbox::new();
    let original = Location::parse("item.txt").unwrap();
    fs::write(temp.path().join("item.txt"), b"trashed").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let trashed = provider.trash(&original).unwrap();
    fs::write(temp.path().join("item.txt"), b"current").unwrap();
    let mut service = FilesService::new(provider, full_capabilities());
    let alternate = FileName::parse("item (restored).txt").unwrap();
    service
        .restore_as(trashed.id, &Location::root(), &alternate, Actor::User)
        .unwrap();
    assert_file_bytes(temp.path().join("item.txt"), b"current");
    assert_file_bytes(temp.path().join(alternate.as_str()), b"trashed");
}

#[test]
fn sandbox_restore_conflict_preserves_trash_for_later_restore() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("item.txt"), b"old").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let trashed = provider
        .trash(&Location::parse("item.txt").unwrap())
        .unwrap();
    fs::write(temp.path().join("item.txt"), b"new").unwrap();
    assert_eq!(
        provider.restore(trashed.id).unwrap_err().kind,
        FilesErrorKind::Conflict
    );
    assert_eq!(provider.list_trash().unwrap().len(), 1);
    assert_file_bytes(temp.path().join("item.txt"), b"new");
    fs::remove_file(temp.path().join("item.txt")).unwrap();
    provider.restore(trashed.id).unwrap();
    assert_file_bytes(temp.path().join("item.txt"), b"old");
}

#[test]
fn sandbox_permanent_delete_requires_confirmation_and_removes_trash_data() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("erase.txt"), b"erase").unwrap();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    );
    let source = service.list(&Location::root()).unwrap().remove(0);
    let (trash, _) = service.trash(&source, Actor::User).unwrap();
    let challenge = service.request_permanent_delete(trash.id).unwrap();
    assert_eq!(service.list_trash().unwrap().len(), 1);
    let result = service
        .confirm_permanent_delete(challenge, Actor::User)
        .unwrap();
    assert_eq!(result.reversibility, Reversibility::Irreversible);
    assert!(service.list_trash().unwrap().is_empty());
    assert!(temp
        .path()
        .join(".nagi-files/trash")
        .read_dir()
        .unwrap()
        .next()
        .is_none());
}

#[test]
fn sandbox_restore_records_applied_activity_without_claiming_a_trash_snapshot() {
    let temp = TempSandbox::new();
    let original = Location::parse("document.txt").unwrap();
    fs::write(temp.path().join(original.as_str()), b"restored fixture contents").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let id = provider.metadata(&original).unwrap().id;
    let trash = provider.trash(&original).unwrap();
    assert_eq!(trash.id, id);
    drop(provider);

    let activity = ActivityRecorder::default();
    let checkpoint = CheckpointRecorder::default();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        full_capabilities(),
    )
    .with_activity_sink(activity.clone())
    .with_checkpoint_hook(checkpoint.clone());
    let (restored, result) = service.restore(id, Actor::User).unwrap();
    assert_eq!(restored.id, id);
    assert_eq!(result.outcome, OperationOutcome::Applied);
    assert!(matches!(result.checkpoint, HookStatus::Failed(_)));
    assert!(checkpoint.0.lock().unwrap().is_empty());
    let events = activity.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].transaction_id, result.transaction_id);
    assert_eq!(events[0].action_id, "files.restore");
    assert_eq!(events[0].target_resources.as_slice(), &[id]);
    assert_eq!(events[0].destination.as_ref(), Some(&original));
    assert_eq!(events[0].result, ActivityOutcome::Succeeded);
    drop(service);

    let reopened = SandboxProvider::new(temp.path()).unwrap();
    assert_eq!(reopened.metadata(&original).unwrap().id, id);
    assert_eq!(reopened.read_file(&original, 100).unwrap(), b"restored fixture contents");
    assert!(reopened.list_trash().unwrap().is_empty());
}

#[test]
fn sandbox_search_rebuilds_from_the_reopened_files_store() {
    let temp = TempSandbox::new();
    let original = Location::parse("source-title.txt").unwrap();
    let revised = FileName::parse("revised-title.txt").unwrap();
    let contents = b"existing file body";
    fs::write(temp.path().join(original.as_str()), contents).unwrap();

    let reopen = || {
        FilesService::new(
            SandboxProvider::new(temp.path()).unwrap(),
            full_capabilities(),
        )
    };
    let search = FilesSearchProvider::default();
    let root = Location::root();
    let (id, renamed_location) = {
        let mut files = reopen();
        let hits = search
            .search(&mut files, &root, original.as_str(), 1)
            .unwrap();
        assert_eq!(hits.len(), 1);
        let entry = files.metadata(&hits[0].location).unwrap();
        let (renamed, _) = files.rename(&entry, &revised, Actor::User).unwrap();
        assert_eq!(renamed.id, entry.id);
        (entry.id, renamed.child_location())
    };

    let mut files = reopen();
    assert!(search
        .search(&mut files, &root, original.as_str(), 10)
        .unwrap()
        .is_empty());
    let hits = search.search(&mut files, &root, revised.as_str(), 1).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].resource_id, id);
    assert_eq!(hits[0].location, renamed_location);
    assert_eq!(files.read_file(&hits[0].location).unwrap(), contents);

    let renamed_entry = files.metadata(&renamed_location).unwrap();
    let (trashed, _) = files.trash(&renamed_entry, Actor::User).unwrap();
    drop(files);

    let mut files = reopen();
    assert!(search
        .search(&mut files, &root, revised.as_str(), 10)
        .unwrap()
        .is_empty());
    assert!(search
        .search(&mut files, &root, "title", 10)
        .unwrap()
        .is_empty());
    let trash_entries = files.list_trash().unwrap();
    assert_eq!(trash_entries.len(), 1);
    assert_eq!(trash_entries[0].id, trashed.id);
    assert_eq!(trash_entries[0].original_location, renamed_location);

    let final_name = FileName::parse("restored-title.txt").unwrap();
    let (restored, _) = files
        .restore_as(trashed.id, &root, &final_name, Actor::User)
        .unwrap();
    assert_eq!(restored.id, id);
    drop(files);

    let mut files = reopen();
    let hits = search.search(&mut files, &root, "title", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].resource_id, id);
    assert_eq!(hits[0].title, final_name.as_str());
    assert_eq!(hits[0].location, root.join(&final_name));
    assert_eq!(files.read_file(&hits[0].location).unwrap(), contents);
    assert!(files.list_trash().unwrap().is_empty());
}

#[test]
fn sandbox_search_tracks_moved_duplicate_and_confirmed_permanent_delete() {
    let temp = TempSandbox::new();
    let source_path = Location::parse("report.txt").unwrap();
    let destination = Location::parse("archive").unwrap();
    let hidden = Location::parse("archive/hidden-report.txt").unwrap();
    fs::create_dir(temp.path().join(destination.as_str())).unwrap();
    fs::write(temp.path().join(source_path.as_str()), b"original report").unwrap();
    fs::write(temp.path().join(hidden.as_str()), b"restricted").unwrap();

    let mut capabilities = full_capabilities();
    capabilities.grant(CapabilityGrant::deny(hidden, CapabilityRight::Read));
    let activity = ActivityRecorder::default();
    let events = activity.0.clone();
    let checkpoints = CheckpointRecorder::default();
    let requests = checkpoints.0.clone();
    let mut service = FilesService::new(
        SandboxProvider::new(temp.path()).unwrap(),
        capabilities.clone(),
    )
    .with_activity_sink(activity)
    .with_checkpoint_hook(checkpoints);
    let source = service.metadata(&source_path).unwrap();
    let (duplicate, copied) = service
        .duplicate(&source, Actor::User, &CancellationToken::new())
        .unwrap();
    assert_ne!(duplicate.id, source.id);
    let (moved, moved_result) = service
        .move_item(&duplicate, &destination, &duplicate.name, Actor::User)
        .unwrap();
    assert_eq!(moved.id, duplicate.id);
    assert!(matches!(copied.checkpoint, HookStatus::Created(_)));
    assert!(matches!(moved_result.checkpoint, HookStatus::Created(_)));

    let (trashed, _) = {
        let search = FilesSearchProvider::default();
        let results = search
            .search(&mut service, &destination, "report", 10)
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].resource_id, duplicate.id);
        assert_eq!(results[0].location, moved.child_location());
        assert_eq!(
            service.read_file(&results[0].location).unwrap(),
            b"original report"
        );
        service.trash(&moved, Actor::User).unwrap()
    };
    let confirmation = service.request_permanent_delete(trashed.id).unwrap();
    assert_eq!(service.list_trash().unwrap().len(), 1);
    let deleted = service
        .confirm_permanent_delete(confirmation, Actor::User)
        .unwrap();
    assert_eq!(deleted.reversibility, Reversibility::Irreversible);
    assert_eq!(deleted.checkpoint, HookStatus::NotApplicable);
    drop(service);

    let mut reopened = FilesService::new(SandboxProvider::new(temp.path()).unwrap(), capabilities);
    let results = FilesSearchProvider::default()
        .search(&mut reopened, &Location::root(), "report", 10)
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].resource_id, source.id);
    assert_eq!(results[0].location, source_path);
    assert_eq!(
        reopened.read_file(&source_path).unwrap(),
        b"original report"
    );
    assert!(reopened.list_trash().unwrap().is_empty());

    let events = events.lock().unwrap();
    for result in [&copied, &moved_result, &deleted] {
        let matching: Vec<_> = events
            .iter()
            .filter(|event| {
                event.transaction_id == result.transaction_id
                    && event.result == ActivityOutcome::Succeeded
            })
            .collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].action_id, result.action_id);
        assert_eq!(
            matching[0].reversible,
            result.reversibility == Reversibility::Reversible
        );
    }
    let requests = requests.lock().unwrap();
    assert!(requests
        .iter()
        .any(|request| request.transaction_id == moved_result.transaction_id));
    assert!(!requests
        .iter()
        .any(|request| request.transaction_id == deleted.transaction_id));
}

#[test]
fn localization_resources_include_navigation_error_selection_and_conflict_strings() {
    for required in [
        "files.sidebar.home",
        "files.sidebar.trash",
        "files.empty",
        "files.loading",
        "files.selection.count",
        "files.error.permission",
        "files.error.partial_failure",
        "files.error.partial_close",
        "files.error.partial_check",
        "files.error.conflict",
        "files.confirm.permanent_delete",
    ] {
        assert!(
            localization::text(Locale::EnUs, required).is_some(),
            "missing en-US {required}"
        );
        assert!(
            localization::text(Locale::JaJp, required).is_some(),
            "missing ja-JP {required}"
        );
    }
}

#[test]
fn memory_trash_and_restore_keep_identity_and_conflict_state() {
    let mut provider = InMemoryProvider::new();
    let source = provider
        .insert_file(&Location::parse("item.txt").unwrap(), b"data")
        .unwrap();
    let trash = provider
        .trash(&Location::parse("item.txt").unwrap())
        .unwrap();
    assert_eq!(trash.id, source.id);
    let restored = provider.restore(trash.id).unwrap();
    assert_eq!(restored.id, source.id);
    assert_eq!(
        provider
            .read_file(
                &Location::parse("item.txt").unwrap(),
                crate::MAX_PREVIEW_BYTES
            )
            .unwrap(),
        b"data"
    );
}

#[test]
fn memory_restore_as_preserves_nested_identity_and_refuses_overwrite() {
    let mut service = memory_service();
    let source = Location::parse("original").unwrap();
    let nested = Location::parse("original/nested").unwrap();
    let destination = Location::parse("destination").unwrap();
    let name = FileName::parse("restored").unwrap();
    let provider = service.provider_mut();
    let original = provider.insert_folder(&source).unwrap();
    provider.insert_folder(&nested).unwrap();
    provider.insert_folder(&destination).unwrap();
    let original_file = provider
        .insert_file(
            &nested.join(&FileName::parse("report.txt").unwrap()),
            b"original",
        )
        .unwrap();
    let occupied = destination.join(&name);
    provider.insert_file(&occupied, b"keep").unwrap();
    let item = provider.trash(&source).unwrap();

    assert_eq!(
        service
            .restore_as(item.id, &destination, &name, Actor::User)
            .unwrap_err()
            .kind,
        FilesErrorKind::Conflict
    );
    assert_eq!(service.read_file(&occupied).unwrap(), b"keep");
    assert_eq!(service.list_trash().unwrap(), vec![item.clone()]);

    let alternate = FileName::parse("alternate").unwrap();
    let (restored, operation) = service
        .restore_as(item.id, &destination, &alternate, Actor::User)
        .unwrap();
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert_eq!(restored.id, original.id);
    assert_eq!(restored.location, destination);
    let restored_nested = Location::parse("destination/alternate/nested").unwrap();
    let children = service.list(&restored_nested).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, original_file.id);
    assert_eq!(
        service
            .read_file(&restored_nested.join(&children[0].name))
            .unwrap(),
        b"original"
    );
    assert!(service.list_trash().unwrap().is_empty());
}

#[test]
fn memory_restore_falls_back_only_when_the_original_parent_is_missing() {
    let mut service = memory_service();
    let parent = Location::parse("old").unwrap();
    let source = Location::parse("old/item.txt").unwrap();
    let provider = service.provider_mut();
    provider.insert_folder(&parent).unwrap();
    let original = provider.insert_file(&source, b"payload").unwrap();
    let item = provider.trash(&source).unwrap();
    let deleted_parent = provider.trash(&parent).unwrap();
    provider.insert_file(&parent, b"replacement").unwrap();

    let error = service.restore(item.id, Actor::User).unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::NotDirectory);
    assert_eq!(service.read_file(&parent).unwrap(), b"replacement");
    service.provider_mut().trash(&parent).unwrap();

    let (restored, operation) = service.restore(item.id, Actor::User).unwrap();
    assert_eq!(operation.outcome, OperationOutcome::Applied);
    assert!(restored.location.is_root());
    assert_eq!(restored.id, original.id);
    let restored_path = restored.location.join(&restored.name);
    assert_eq!(service.read_file(&restored_path).unwrap(), b"payload");
    let trash = service.list_trash().unwrap();
    assert!(trash.iter().all(|item| item.id != original.id));
    assert!(trash.contains(&deleted_parent));
}

#[test]
fn operation_preconditions_distinguish_reversible_and_irreversible_actions() {
    assert_eq!(
        OperationKind::Trash.reversibility(),
        Reversibility::Reversible
    );
    assert_eq!(
        OperationKind::PermanentDelete.reversibility(),
        Reversibility::Irreversible
    );
    assert_eq!(
        OperationKind::Open.reversibility(),
        Reversibility::NoMutation
    );
    assert_eq!(
        CapabilitySet::from_grants([CapabilityGrant::deny(
            Location::root(),
            CapabilityRight::Delete
        )])
        .decide(&crate::CapabilityRequest {
            right: CapabilityRight::Delete,
            location: Location::parse("x").unwrap()
        }),
        PermissionDecision::Deny
    );
}

#[test]
fn files_action_catalog_has_stable_ids_rights_and_destructive_risk() {
    assert_eq!(crate::FILES_ACTIONS.len(), 16);
    assert!(crate::FILES_ACTIONS.iter().all(|action| {
        action.id.starts_with("files.")
            && action.input_schema.ends_with(".v1")
            && !action.required_rights.is_empty()
    }));
    assert_eq!(
        crate::find_action("files.delete_permanently").unwrap().risk,
        crate::ActionRisk::Destructive
    );
    assert!(
        !crate::find_action("files.delete_permanently")
            .unwrap()
            .reversible
    );
    assert_eq!(
        crate::find_action("files.write").unwrap().required_rights,
        &[CapabilityRight::Write]
    );
    assert!(crate::find_action("files.write").unwrap().reversible);
    assert!(crate::find_action("files.unknown").is_none());
}

#[test]
fn files_action_catalog_preserves_v1_schema_mapping() {
    let v1 = [
        ("files.list", "files.entries.v1"),
        ("files.search", "files.search_results.v1"),
        ("files.open", "files.open_result.v1"),
        ("files.write", "files.resource.v1"),
        ("files.create_folder", "files.resource.v1"),
        ("files.copy", "files.resource.v1"),
        ("files.move", "files.resource.v1"),
        ("files.rename", "files.resource.v1"),
        ("files.duplicate", "files.resource.v1"),
        ("files.delete", "files.trash_entry.v1"),
        ("files.restore", "files.resource.v1"),
        ("files.get_metadata", "files.metadata.v1"),
        ("files.set_tags", "files.metadata.v1"),
        ("files.add_to_workspace", "files.workspace_reference.v1"),
        (
            "files.remove_from_workspace",
            "files.workspace_reference.v1",
        ),
        ("files.delete_permanently", "files.operation_result.v1"),
    ];

    assert_eq!(crate::FILES_ACTIONS.len(), v1.len());
    for (id, output_schema) in v1 {
        let descriptor = crate::find_action(id).expect(id);
        let input_schema = format!("{id}.v1");
        assert_eq!(descriptor.input_schema, input_schema, "{id}");
        assert_eq!(descriptor.output_schema, output_schema, "{id}");
        assert!(crate::find_action(&input_schema).is_none(), "{id}");
    }
}

#[test]
fn typed_action_api_dispatches_calls_through_files_service() {
    let mut service = memory_service();
    let created = FilesActionApi::execute(
        &mut service,
        FilesActionCall::CreateFolder {
            parent: Location::root(),
            name: FileName::parse("reports").unwrap(),
        },
        Actor::User,
    )
    .unwrap();
    let FilesActionResponse::ResourceChanged {
        resource: folder,
        operation,
    } = created
    else {
        panic!("create-folder action must return the created resource");
    };
    assert_eq!(operation.action_id, "files.create_folder");

    let listed = FilesActionApi::execute(
        &mut service,
        FilesActionCall::List {
            location: Location::root(),
        },
        Actor::User,
    )
    .unwrap();
    assert!(
        matches!(listed, FilesActionResponse::Listed(entries) if entries == vec![folder.clone()])
    );

    let search = FilesActionApi::execute(
        &mut service,
        FilesActionCall::Search {
            start: Location::root(),
            query: "reports".to_owned(),
            limit: 10,
        },
        Actor::User,
    )
    .unwrap();
    assert!(
        matches!(search, FilesActionResponse::SearchResults(records) if records.len() == 1 && records[0].resource_id == folder.id)
    );

    let file_location = Location::parse("reports/draft.txt").unwrap();
    service
        .provider_mut()
        .insert_file(&file_location, b"before save")
        .unwrap();
    let draft = service.provider().metadata(&file_location).unwrap();
    let written = FilesActionApi::execute(
        &mut service,
        FilesActionCall::Write {
            resource: draft,
            contents: b"saved through the typed action".to_vec(),
        },
        Actor::User,
    )
    .unwrap();
    let FilesActionResponse::ResourceChanged {
        resource: saved,
        operation,
    } = written
    else {
        panic!("write action must return the updated resource");
    };
    assert_eq!(operation.action_id, "files.write");
    assert_eq!(
        service.read_file(&saved.child_location()).unwrap(),
        b"saved through the typed action"
    );
}

#[test]
fn typed_action_api_keeps_agent_mutations_fail_closed_without_activity() {
    let mut service = memory_service();
    let error = FilesActionApi::execute(
        &mut service,
        FilesActionCall::CreateFolder {
            parent: Location::root(),
            name: FileName::parse("agent-folder").unwrap(),
        },
        Actor::Agent,
    )
    .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::ActivityUnavailable);
    assert!(service.list(&Location::root()).unwrap().is_empty());
}

#[test]
fn sandbox_symlink_at_internal_storage_boundary_fails_closed() {
    let temp = TempSandbox::new();
    let outside = TempSandbox::new();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), temp.path().join(".nagi-files")).unwrap();
        assert!(matches!(
            SandboxProvider::new(temp.path()),
            Err(error) if error.kind == FilesErrorKind::SymlinkNotAllowed
        ));
    }
}

#[test]
#[cfg(unix)]
fn sandbox_trash_handle_fails_closed_if_internal_store_is_moved_outside_root() {
    let temp = TempSandbox::new();
    let outside = TempSandbox::new();
    fs::write(temp.path().join("discard.txt"), b"discard me").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let trashed = provider
        .trash(&Location::parse("discard.txt").unwrap())
        .unwrap();
    let moved_store = outside.path().join("moved-store");
    fs::rename(temp.path().join(".nagi-files"), &moved_store).unwrap();
    fs::create_dir(temp.path().join(".nagi-files")).unwrap();
    fs::create_dir(temp.path().join(".nagi-files/trash")).unwrap();

    assert_eq!(
        provider.permanently_delete(trashed.id).unwrap_err().kind,
        FilesErrorKind::SandboxEscape
    );
    assert!(moved_store
        .join("trash")
        .read_dir()
        .unwrap()
        .next()
        .is_some());
}

#[test]
fn sandbox_rejects_duplicate_resource_ids_in_trash_index() {
    let temp = TempSandbox::new();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    for name in ["first.txt", "second.txt"] {
        fs::write(temp.path().join(name), name).unwrap();
        provider.trash(&Location::parse(name).unwrap()).unwrap();
    }
    drop(provider);

    let index = temp.path().join(".nagi-files/trash-index-v1");
    let contents = fs::read_to_string(&index).unwrap();
    let rows: Vec<_> = contents.lines().collect();
    assert_eq!(rows.len(), 2);
    let (first_id, _) = rows[0].split_once('\t').unwrap();
    let (second_id, second_fields) = rows[1].split_once('\t').unwrap();
    assert_ne!(first_id, second_id);
    fs::write(
        &index,
        format!("{}\n{first_id}\t{second_fields}\n", rows[0]),
    )
    .unwrap();

    assert!(matches!(
        SandboxProvider::new(temp.path()),
        Err(error) if error.kind == FilesErrorKind::CorruptMetadata
    ));
}

#[test]
fn sandbox_rejects_corrupt_trash_manifest_paths() {
    let temp = TempSandbox::new();
    fs::create_dir(temp.path().join(".nagi-files")).unwrap();
    fs::create_dir(temp.path().join(".nagi-files/trash")).unwrap();
    fs::write(
        temp.path().join(".nagi-files/trash-index-v1"),
        "00000000000000000000000000000001\t0\tf\t-\t7365637265742e747874\t2e2e\n",
    )
    .unwrap();
    assert!(matches!(
        SandboxProvider::new(temp.path()),
        Err(error) if error.kind == FilesErrorKind::CorruptMetadata
    ));
}

#[test]
fn sandbox_copy_accepts_japanese_filename_without_normalizing_text() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("日本語.txt"), "東京").unwrap();
    let mut provider = SandboxProvider::new(temp.path()).unwrap();
    let entry = provider.list(&Location::root()).unwrap().remove(0);
    assert_eq!(entry.name.as_str(), "日本語.txt");
    let copy = provider
        .copy(
            &entry.child_location(),
            &Location::root(),
            &FileName::parse("複製.txt").unwrap(),
            &CancellationToken::new(),
        )
        .unwrap();
    assert_eq!(copy.name.as_str(), "複製.txt");
    assert_eq!(
        fs::read_to_string(temp.path().join("複製.txt")).unwrap(),
        "東京"
    );
}

#[test]
fn sandbox_metadata_contains_path_identity_kind_and_availability() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("metadata.txt"), "12345").unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    let entry = provider
        .metadata(&Location::parse("metadata.txt").unwrap())
        .unwrap();
    assert_eq!(entry.location, Location::root());
    assert_eq!(entry.kind, EntryKind::File);
    assert_eq!(entry.size_bytes, Some(5));
    assert!(entry.modified_at.is_some());
    assert_eq!(entry.availability, crate::EntryAvailability::Available);
}

#[test]
fn open_preview_has_a_bounded_read_size() {
    let mut provider = InMemoryProvider::new();
    let source = provider
        .insert_file(
            &Location::parse("large.txt").unwrap(),
            &vec![b'x'; crate::MAX_PREVIEW_BYTES + 1],
        )
        .unwrap();
    let mut service = FilesService::new(provider, full_capabilities());
    assert_eq!(
        service.open_file(&source, Actor::User).unwrap_err().kind,
        FilesErrorKind::FileTooLarge
    );
    assert_eq!(
        service
            .read_file(&source.child_location())
            .unwrap_err()
            .kind,
        FilesErrorKind::FileTooLarge
    );
}

#[test]
fn sandbox_preview_reader_enforces_the_requested_byte_limit() {
    let temp = TempSandbox::new();
    fs::write(temp.path().join("bounded.txt"), vec![b'x'; 64]).unwrap();
    let provider = SandboxProvider::new(temp.path()).unwrap();
    let error = provider
        .read_file(&Location::parse("bounded.txt").unwrap(), 16)
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::FileTooLarge);
}

#[test]
fn in_memory_copy_cannot_put_a_folder_inside_itself() {
    let mut provider = InMemoryProvider::new();
    let source = Location::parse("source").unwrap();
    let nested = Location::parse("source/nested").unwrap();
    provider.insert_folder(&source).unwrap();
    let nested_entry = provider.insert_folder(&nested).unwrap();
    let name = FileName::parse("copy").unwrap();

    let root_error = provider
        .copy(&Location::root(), &nested, &name, &CancellationToken::new())
        .unwrap_err();
    assert_eq!(root_error.kind, FilesErrorKind::InvalidLocation);

    let error = provider
        .copy(&source, &nested, &name, &CancellationToken::new())
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::DestinationInsideSource);
    assert_eq!(provider.list(&source).unwrap(), vec![nested_entry]);
    assert!(provider.list(&nested).unwrap().is_empty());
}

#[test]
fn in_memory_move_cannot_relocate_the_root() {
    let mut provider = InMemoryProvider::new();
    let root = Location::root();
    let source = Location::parse("source").unwrap();
    let original = provider.insert_folder(&source).unwrap();
    let error = provider
        .move_item(&root, &source, &FileName::parse("root").unwrap())
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::InvalidLocation);
    assert_eq!(provider.list(&root).unwrap(), vec![original]);
    assert!(provider.list(&source).unwrap().is_empty());
}

#[test]
fn in_memory_copy_checks_token_after_the_final_activity_poll() {
    let mut provider = InMemoryProvider::new();
    let root = Location::root();
    let source = Location::parse("source").unwrap();
    let original = provider.insert_file(&source, b"payload").unwrap();
    let cancellation = CancellationToken::new();
    let mut checks = 0;
    let error = provider
        .copy_cancellable(
            &source,
            &root,
            &FileName::parse("copy").unwrap(),
            &cancellation,
            &mut || {
                checks += 1;
                if checks == 3 {
                    cancellation.cancel();
                }
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::Cancelled);
    assert_eq!(provider.list(&root).unwrap(), vec![original]);
}
