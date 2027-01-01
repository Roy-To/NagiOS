use crate::{
    Actor, CancellationToken, CapabilityAuthorizer, CapabilityRequest, CapabilityRight,
    ConfirmationChallenge, DurableResourceId, EntryKind, FileEntry, FileName, FilesError,
    FilesErrorKind, FilesOperationScopeToken, FilesystemProvider, ListingCursor, ListingDirection,
    ListingPage, Location, OperationIntent, OperationKind, PermissionDecision,
    ProviderAvailability, ResourceId, Reversibility, TransactionId, TrashEntry,
};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CHECKPOINT_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PENDING_CONFIRMATIONS: usize = 1024;

pub(crate) enum SearchEntryReadMode<'a> {
    Metadata(Option<DurableResourceId>),
    ExistingIdentity {
        root: &'a Location,
        expected: ResourceId,
    },
}

type SearchEntryRead<'a> =
    dyn Fn(&Location, SearchEntryReadMode<'_>) -> Result<Option<FileEntry>, FilesError> + 'a;

struct CopyControl<'a> {
    cancellation: &'a CancellationToken,
    check_active: &'a mut dyn FnMut() -> Result<(), FilesError>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActivityEvent {
    pub transaction_id: TransactionId,
    pub actor: Actor,
    pub app_id: &'static str,
    pub action_id: &'static str,
    pub source: Option<Location>,
    pub destination: Option<Location>,
    pub target_resources: Vec<ResourceId>,
    pub timestamp_epoch_seconds: i64,
    pub result: ActivityOutcome,
    pub reversible: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActivityOutcome {
    Started,
    Succeeded,
    Failed(FilesErrorKind),
    Denied,
}

pub trait ActivitySink: Send {
    fn record(&mut self, event: &ActivityEvent) -> Result<(), String>;
}

pub trait CheckpointHook: Send {
    fn checkpoint_before(&mut self, request: &WaybackCheckpointRequest) -> Result<String, String>;

    /// Optional snapshot-aware path. Older hooks remain source-compatible and
    /// receive the original metadata-only request through the default method.
    fn checkpoint_before_with_snapshots(
        &mut self,
        request: &WaybackCheckpointRequest,
        _snapshots: &[CheckpointSnapshot],
    ) -> Result<String, String> {
        self.checkpoint_before(request)
    }
}

pub trait WorkspaceReferenceSink: Send {
    fn add_reference(&mut self, workspace_id: &str, resource_id: ResourceId) -> Result<(), String>;

    fn remove_reference(
        &mut self,
        _workspace_id: &str,
        _resource_id: ResourceId,
    ) -> Result<(), String> {
        Err("workspace remove operation unavailable".into())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceReferenceResult {
    pub operation: OperationResult,
    pub reference: HookStatus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaybackCheckpointRequest {
    pub transaction_id: TransactionId,
    pub actor: Actor,
    pub action_id: &'static str,
    pub source: Option<Location>,
    pub destination: Option<Location>,
    pub affected: Vec<ResourceId>,
    pub reversibility: Reversibility,
}

/// A read-authorized pre-operation file version passed only to a trusted
/// checkpoint hook. Contents are private checkpoint payload and must never be
/// copied to Activity records, Search text, or logs.
#[derive(Clone, Eq, PartialEq)]
pub struct CheckpointSnapshot {
    pub resource_id: ResourceId,
    pub location: Location,
    pub contents: Vec<u8>,
    pub modified_at_epoch_seconds: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HookStatus {
    Recorded,
    Created(String),
    NotApplicable,
    Unavailable,
    Failed(String),
}

pub struct NoopActivitySink;

impl ActivitySink for NoopActivitySink {
    fn record(&mut self, _event: &ActivityEvent) -> Result<(), String> {
        Err("activity service unavailable".into())
    }
}

pub struct NoopCheckpointHook;

impl CheckpointHook for NoopCheckpointHook {
    fn checkpoint_before(&mut self, _request: &WaybackCheckpointRequest) -> Result<String, String> {
        Err("checkpoint service unavailable".into())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OperationOutcome {
    Applied,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperationResult {
    pub transaction_id: TransactionId,
    pub action_id: &'static str,
    pub outcome: OperationOutcome,
    pub affected: Vec<ResourceId>,
    pub reversibility: Reversibility,
    pub activity: HookStatus,
    pub checkpoint: HookStatus,
}

#[derive(Clone)]
struct PendingConfirmation {
    transaction_id: TransactionId,
    target: ResourceId,
    trash_id: ResourceId,
}

pub struct FilesService<P, A> {
    provider: P,
    authorizer: A,
    activity: Option<Box<dyn ActivitySink>>,
    checkpoint: Option<Box<dyn CheckpointHook>>,
    workspace: Option<Box<dyn WorkspaceReferenceSink>>,
    pending_confirmations: HashMap<u64, PendingConfirmation>,
    next_confirmation: u64,
}

impl<P, A> FilesService<P, A>
where
    P: FilesystemProvider,
    A: CapabilityAuthorizer,
{
    pub fn new(provider: P, authorizer: A) -> Self {
        Self {
            provider,
            authorizer,
            activity: None,
            checkpoint: None,
            workspace: None,
            pending_confirmations: HashMap::new(),
            next_confirmation: 1,
        }
    }

    pub fn with_activity_sink(mut self, sink: impl ActivitySink + 'static) -> Self {
        self.activity = Some(Box::new(sink));
        self
    }

    pub fn with_checkpoint_hook(mut self, hook: impl CheckpointHook + 'static) -> Self {
        self.checkpoint = Some(Box::new(hook));
        self
    }

    pub fn with_workspace_sink(mut self, sink: impl WorkspaceReferenceSink + 'static) -> Self {
        self.workspace = Some(Box::new(sink));
        self
    }

    pub fn provider(&self) -> &P {
        &self.provider
    }

    pub fn provider_mut(&mut self) -> &mut P {
        &mut self.provider
    }

    pub fn provider_availability(&self) -> ProviderAvailability {
        self.provider.availability()
    }

    fn with_operation<R>(
        &mut self,
        operation: impl for<'scope> FnOnce(
            &mut FilesServiceOperation<'scope, A>,
        ) -> Result<R, FilesError>,
    ) -> Result<R, FilesError> {
        let Self {
            provider,
            authorizer,
            activity,
            checkpoint,
            workspace,
            pending_confirmations,
            next_confirmation,
        } = self;
        provider.with_operation_scope(&FilesOperationScopeToken::new(), |provider| {
            let mut operation_service = FilesServiceOperation {
                provider,
                authorizer,
                activity,
                checkpoint,
                workspace,
                pending_confirmations,
                next_confirmation,
            };
            operation(&mut operation_service)
        })
    }

    pub fn list(&mut self, location: &Location) -> Result<Vec<FileEntry>, FilesError> {
        self.with_operation(|service| service.list(location))
    }

    /// Visits a directory under Enumerate authority. The callback can repeat
    /// the ordinary Read check or read an existing durable ID without
    /// acquiring another scope.
    pub(crate) fn visit_search_entries(
        &mut self,
        location: &Location,
        mut visit: impl FnMut(FileEntry, &SearchEntryRead<'_>) -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize(CapabilityRight::Enumerate, location)?;
            service.provider.visit_entries(location, &mut |entry| {
                visit(entry, &|child, mode| match mode {
                    SearchEntryReadMode::Metadata(hint) => {
                        service.metadata_with_index_hint(child, hint).map(Some)
                    }
                    SearchEntryReadMode::ExistingIdentity { root, expected } => {
                        service.authorize_search_path(root, child)?;
                        let entry = service
                            .provider
                            .existing_current_durable_resource(child, expected)?;
                        if entry.as_ref().is_some_and(|(entry, _)| entry.kind == EntryKind::Folder) {
                            service.authorize(CapabilityRight::Enumerate, child)?;
                        }
                        Ok(entry.map(|(entry, _)| entry))
                    }
                })
            })
        })
    }

    /// Lists one bounded page. Every page repeats the ordinary Enumerate
    /// authorization and remains inside the provider's operation scope.
    pub fn list_page(
        &mut self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
    ) -> Result<ListingPage, FilesError> {
        self.with_operation(|service| service.list_page(location, cursor, direction))
    }

    /// Lists one page and checks the exact owner channel during a streamed
    /// provider scan. The callback remains inside the ordinary authorized
    /// provider operation scope.
    pub fn list_page_cancellable(
        &mut self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        mut check_active: impl FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        self.with_operation(|service| {
            service.list_page_cancellable(location, cursor, direction, &mut check_active)
        })
    }

    pub fn metadata(&mut self, location: &Location) -> Result<FileEntry, FilesError> {
        self.with_operation(|service| service.metadata(location))
    }

    /// Get the current entry and its durable reference under one Read
    /// authorization. This is a fresh observation, never a conversion of an
    /// earlier FileEntry or its transient resource key.
    pub fn observe_durable_resource(
        &mut self,
        location: &Location,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize(CapabilityRight::Read, location)?;
            service.provider.observe_durable_resource(location)
        })
    }

    /// Assign or read the identity only if the selected entry still matches
    /// the authorized listing. The owner performs that check at the open.
    pub(crate) fn observe_current_durable_resource(
        &mut self,
        start: &Location,
        location: &Location,
        expected: ResourceId,
    ) -> Result<(FileEntry, DurableResourceId), FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize_search_path(start, location)?;
            service.provider.observe_current_durable_resource(location, expected)
        })
    }

    pub(crate) fn existing_current_durable_resource(
        &mut self,
        start: &Location,
        location: &Location,
        expected: ResourceId,
    ) -> Result<Option<(FileEntry, DurableResourceId)>, FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize_search_path(start, location)?;
            service
                .provider
                .existing_current_durable_resource(location, expected)
        })
    }

    /// Recheck Read authority and compare an existing durable identity. An
    /// unrelated entry at the supplied location cannot receive an ID here.
    pub fn verify_durable_resource(
        &mut self,
        location: &Location,
        id: DurableResourceId,
    ) -> Result<FileEntry, FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize(CapabilityRight::Read, location)?;
            service.provider.verify_durable_resource(location, id)
        })
    }

    /// Resolve a previously shown search result under the current Files
    /// owner scope. The caller supplies the location from its own delivered
    /// results and must hold the existing live caller authorization.
    pub fn resolve_durable_search_hit(
        &mut self,
        location: &Location,
        id: DurableResourceId,
    ) -> Result<FileEntry, FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize_search_path(&Location::root(), location)?;
            service.provider.verify_durable_resource(location, id)
        })
    }

    /// Open the first page of an already authorized selection without
    /// substituting a different directory at the same location.
    pub fn list_durable_directory(
        &mut self,
        location: &Location,
        id: DurableResourceId,
        check_active: impl FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        self.list_durable_directory_page(location, id, None, ListingDirection::First, check_active)
    }

    /// Every page of a Home selection repeats the scope and identity checks.
    pub(crate) fn list_durable_directory_page(
        &mut self,
        location: &Location,
        id: DurableResourceId,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        mut check_active: impl FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        self.with_operation(|service| {
            check_active()?;
            service.ensure_available()?;
            service.authorize_search_path(&Location::root(), location)?;
            service.authorize(CapabilityRight::Enumerate, location)?;
            let page = service
                .provider
                .list_durable_directory_page(location, id, cursor, direction, &mut check_active)?;
            check_active()?;
            Ok(page)
        })
    }

    pub fn read_file(&mut self, location: &Location) -> Result<Vec<u8>, FilesError> {
        self.with_operation(|service| service.read_file(location))
    }

    /// Read a bounded preview after reauthorizing the location and matching
    /// the durable identity on the descriptor that supplies the bytes.
    pub fn read_durable_file(
        &mut self,
        location: &Location,
        id: DurableResourceId,
    ) -> Result<Vec<u8>, FilesError> {
        self.with_operation(|service| {
            service.ensure_available()?;
            service.authorize(CapabilityRight::Read, location)?;
            let contents = service.provider.read_file_for_durable_resource(
                location,
                id,
                crate::MAX_PREVIEW_BYTES,
            )?;
            bounded_preview(contents, location)
        })
    }

    pub fn write_file(
        &mut self,
        source: &FileEntry,
        contents: &[u8],
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.write_file(source, contents, actor))
    }

    pub fn open_file(
        &mut self,
        source: &FileEntry,
        actor: Actor,
    ) -> Result<(Vec<u8>, OperationResult), FilesError> {
        self.with_operation(|service| service.open_file(source, actor))
    }

    pub fn add_to_workspace(
        &mut self,
        source: &FileEntry,
        workspace_id: &str,
        actor: Actor,
    ) -> Result<WorkspaceReferenceResult, FilesError> {
        self.with_operation(|service| service.add_to_workspace(source, workspace_id, actor))
    }

    pub fn remove_from_workspace(
        &mut self,
        source: &FileEntry,
        workspace_id: &str,
        actor: Actor,
    ) -> Result<WorkspaceReferenceResult, FilesError> {
        self.with_operation(|service| service.remove_from_workspace(source, workspace_id, actor))
    }

    pub fn set_tags(
        &mut self,
        source: &FileEntry,
        tags: &[crate::Tag],
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.set_tags(source, tags, actor))
    }

    pub fn list_trash(&mut self) -> Result<Vec<TrashEntry>, FilesError> {
        self.with_operation(|service| service.list_trash())
    }

    pub fn create_folder(
        &mut self,
        parent: &Location,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.create_folder(parent, name, actor))
    }

    pub fn rename(
        &mut self,
        source: &FileEntry,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.rename(source, name, actor))
    }

    pub fn copy(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        actor: Actor,
        cancellation: &CancellationToken,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.copy(source, destination, name, actor, cancellation))
    }

    pub(crate) fn copy_cancellable(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        actor: Actor,
        cancellation: &CancellationToken,
        mut check_active: impl FnMut() -> Result<(), FilesError>,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| {
            service.copy_cancellable(
                source,
                destination,
                name,
                actor,
                cancellation,
                &mut check_active,
            )
        })
    }

    pub fn move_item(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.move_item(source, destination, name, actor))
    }

    pub fn duplicate(
        &mut self,
        source: &FileEntry,
        actor: Actor,
        cancellation: &CancellationToken,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.duplicate(source, actor, cancellation))
    }

    pub(crate) fn duplicate_cancellable(
        &mut self,
        source: &FileEntry,
        actor: Actor,
        cancellation: &CancellationToken,
        mut check_active: impl FnMut() -> Result<(), FilesError>,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| {
            service.duplicate_cancellable(source, actor, cancellation, &mut check_active)
        })
    }

    pub fn trash(
        &mut self,
        source: &FileEntry,
        actor: Actor,
    ) -> Result<(TrashEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.trash(source, actor))
    }

    pub fn restore(
        &mut self,
        trash_id: ResourceId,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.restore(trash_id, actor))
    }

    pub fn restore_as(
        &mut self,
        trash_id: ResourceId,
        destination: &Location,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.with_operation(|service| service.restore_as(trash_id, destination, name, actor))
    }

    pub fn request_permanent_delete(
        &mut self,
        trash_id: ResourceId,
    ) -> Result<ConfirmationChallenge, FilesError> {
        self.with_operation(|service| service.request_permanent_delete(trash_id))
    }

    pub fn confirm_permanent_delete(
        &mut self,
        challenge: ConfirmationChallenge,
        actor: Actor,
    ) -> Result<OperationResult, FilesError> {
        self.confirm_permanent_delete_with_check(challenge, actor, || Ok(()))
    }

    /// Complete an owner-held confirmation only while its external owner is
    /// still current. The check runs inside the provider scope before deletion.
    pub fn confirm_permanent_delete_with_check(
        &mut self,
        challenge: ConfirmationChallenge,
        actor: Actor,
        check_owner: impl FnOnce() -> Result<(), FilesError>,
    ) -> Result<OperationResult, FilesError> {
        if actor != Actor::User {
            return Err(FilesError::new(FilesErrorKind::PermissionRequired));
        }
        let (nonce, transaction_id, target) = challenge.binding();
        // An attempted confirmation is spent even if the provider cannot
        // enter its operation scope. Retrying requires a new user decision.
        let pending = self
            .pending_confirmations
            .remove(&nonce)
            .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidConfirmation))?;
        if pending.transaction_id != transaction_id || pending.target != target {
            return Err(FilesError::new(FilesErrorKind::InvalidConfirmation));
        }
        self.with_operation(|service| service.confirm_permanent_delete(pending, actor, check_owner))
    }
}

struct FilesServiceOperation<'a, A> {
    provider: &'a mut dyn FilesystemProvider,
    authorizer: &'a A,
    activity: &'a mut Option<Box<dyn ActivitySink>>,
    checkpoint: &'a mut Option<Box<dyn CheckpointHook>>,
    workspace: &'a mut Option<Box<dyn WorkspaceReferenceSink>>,
    pending_confirmations: &'a mut HashMap<u64, PendingConfirmation>,
    next_confirmation: &'a mut u64,
}

impl<'a, A> FilesServiceOperation<'a, A>
where
    A: CapabilityAuthorizer,
{
    fn list(&self, location: &Location) -> Result<Vec<FileEntry>, FilesError> {
        self.ensure_available()?;
        self.authorize(CapabilityRight::Enumerate, location)?;
        self.provider.list(location)
    }

    fn list_page(
        &self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
    ) -> Result<ListingPage, FilesError> {
        self.ensure_available()?;
        self.authorize(CapabilityRight::Enumerate, location)?;
        self.provider.list_page(
            location,
            cursor,
            direction,
            crate::backend::DIRECTORY_PAGE_SIZE,
        )
    }

    fn list_page_cancellable(
        &self,
        location: &Location,
        cursor: Option<&ListingCursor>,
        direction: ListingDirection,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<ListingPage, FilesError> {
        self.ensure_available()?;
        self.authorize(CapabilityRight::Enumerate, location)?;
        self.provider.list_page_cancellable(
            location,
            cursor,
            direction,
            crate::backend::DIRECTORY_PAGE_SIZE,
            check_active,
        )
    }

    fn metadata(&self, location: &Location) -> Result<FileEntry, FilesError> {
        self.metadata_with_index_hint(location, None)
    }

    fn metadata_with_index_hint(
        &self,
        location: &Location,
        hint: Option<DurableResourceId>,
    ) -> Result<FileEntry, FilesError> {
        self.ensure_available()?;
        self.authorize(CapabilityRight::Read, location)?;
        if let Some(id) = hint {
            if let Ok(entry) = self.provider.verify_durable_resource(location, id) {
                return Ok(entry);
            }
        }
        self.provider.metadata(location)
    }

    fn read_file(&self, location: &Location) -> Result<Vec<u8>, FilesError> {
        self.ensure_available()?;
        self.authorize(CapabilityRight::Read, location)?;
        let contents = self
            .provider
            .read_file(location, crate::MAX_PREVIEW_BYTES)?;
        bounded_preview(contents, location)
    }

    fn write_file(
        &mut self,
        source: &FileEntry,
        contents: &[u8],
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        if source.kind != EntryKind::File {
            return Err(
                FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.child_location())
            );
        }
        let location = source.child_location();
        self.authorize(CapabilityRight::Write, &location)?;
        self.provider.verify_resource(source.id, &location)?;
        let mut intent = OperationIntent::new(OperationKind::Write, actor);
        intent.source = Some(location.clone());
        intent.affected.push(source.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::SourceExists);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.write_file(&location, contents) {
            Ok(entry) => {
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn open_file(
        &mut self,
        source: &FileEntry,
        actor: Actor,
    ) -> Result<(Vec<u8>, OperationResult), FilesError> {
        self.ensure_available()?;
        if source.kind != EntryKind::File {
            return Err(
                FilesError::new(FilesErrorKind::UnsupportedEntry).at(source.child_location())
            );
        }
        let location = source.child_location();
        self.authorize(CapabilityRight::Read, &location)?;
        self.provider.verify_resource(source.id, &location)?;
        let mut intent = OperationIntent::new(OperationKind::Open, actor);
        intent.source = Some(location.clone());
        intent.affected.push(source.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::SourceExists);
        self.begin_operation(&intent)?;
        match self
            .provider
            .read_file_for_resource(&location, source.id, crate::MAX_PREVIEW_BYTES)
        {
            Ok(contents) if contents.len() <= crate::MAX_PREVIEW_BYTES => {
                let result = self.success(&intent, vec![source.id], HookStatus::NotApplicable);
                Ok((contents, result))
            }
            Ok(_) => {
                let error = FilesError::new(FilesErrorKind::FileTooLarge).at(location);
                self.failure(&intent, &error);
                Err(error)
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    /// Adds a resource reference to a workspace. The provider item stays at its
    /// original path; this API never implements workspace membership as move.
    fn add_to_workspace(
        &mut self,
        source: &FileEntry,
        workspace_id: &str,
        actor: Actor,
    ) -> Result<WorkspaceReferenceResult, FilesError> {
        self.ensure_available()?;
        if workspace_id.trim().is_empty() || workspace_id.len() > 128 {
            return Err(FilesError::new(FilesErrorKind::InvalidName));
        }
        let location = source.child_location();
        self.authorize(CapabilityRight::Read, &location)?;
        self.authorize(CapabilityRight::WorkspaceReference, &location)?;
        self.provider.verify_resource(source.id, &location)?;
        let mut intent = OperationIntent::new(OperationKind::AddToWorkspace, actor);
        intent.source = Some(location);
        intent.affected.push(source.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::SourceExists);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        let Some(workspace) = self.workspace.as_mut() else {
            self.failure(
                &intent,
                &FilesError::new(FilesErrorKind::WorkspaceUnavailable),
            );
            return Err(FilesError::new(FilesErrorKind::WorkspaceUnavailable));
        };
        if workspace.add_reference(workspace_id, source.id).is_err() {
            let error = FilesError::new(FilesErrorKind::ProviderFailure);
            self.failure(&intent, &error);
            return Err(error);
        }
        let operation = self.success(&intent, vec![source.id], checkpoint);
        Ok(WorkspaceReferenceResult {
            operation,
            reference: HookStatus::Recorded,
        })
    }

    fn remove_from_workspace(
        &mut self,
        source: &FileEntry,
        workspace_id: &str,
        actor: Actor,
    ) -> Result<WorkspaceReferenceResult, FilesError> {
        self.ensure_available()?;
        if workspace_id.trim().is_empty() || workspace_id.len() > 128 {
            return Err(FilesError::new(FilesErrorKind::InvalidName));
        }
        let location = source.child_location();
        self.authorize(CapabilityRight::Read, &location)?;
        self.authorize(CapabilityRight::WorkspaceReference, &location)?;
        self.provider.verify_resource(source.id, &location)?;
        let mut intent = OperationIntent::new(OperationKind::RemoveFromWorkspace, actor);
        intent.source = Some(location);
        intent.affected.push(source.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::SourceExists);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        let Some(workspace) = self.workspace.as_mut() else {
            self.failure(
                &intent,
                &FilesError::new(FilesErrorKind::WorkspaceUnavailable),
            );
            return Err(FilesError::new(FilesErrorKind::WorkspaceUnavailable));
        };
        if workspace.remove_reference(workspace_id, source.id).is_err() {
            let error = FilesError::new(FilesErrorKind::WorkspaceUnavailable);
            self.failure(&intent, &error);
            return Err(error);
        }
        let operation = self.success(&intent, vec![source.id], checkpoint);
        Ok(WorkspaceReferenceResult {
            operation,
            reference: HookStatus::Recorded,
        })
    }

    fn set_tags(
        &mut self,
        source: &FileEntry,
        tags: &[crate::Tag],
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        if tags.len() > crate::model::MAX_TAGS_PER_RESOURCE {
            return Err(FilesError::new(FilesErrorKind::InvalidName));
        }
        let location = source.child_location();
        self.authorize(CapabilityRight::SetMetadata, &location)?;
        self.provider.verify_resource(source.id, &location)?;
        let mut normalized = tags
            .iter()
            .map(|tag| tag.as_str().to_owned())
            .collect::<Vec<_>>();
        normalized.sort();
        if normalized.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(FilesError::new(FilesErrorKind::InvalidName));
        }
        let mut intent = OperationIntent::new(OperationKind::SetTags, actor);
        intent.source = Some(location.clone());
        intent.affected.push(source.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::SourceExists);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.set_tags(&location, &normalized) {
            Ok(entry) => {
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn list_trash(&self) -> Result<Vec<TrashEntry>, FilesError> {
        self.ensure_available()?;
        let mut visible = Vec::new();
        for item in self.provider.list_trash()? {
            if self
                .authorize(CapabilityRight::Enumerate, &item.original_location)
                .is_ok()
            {
                visible.push(item);
            }
        }
        Ok(visible)
    }

    fn create_folder(
        &mut self,
        parent: &Location,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        self.authorize(CapabilityRight::Create, parent)?;
        let destination = parent.join(name);
        let mut intent = OperationIntent::new(OperationKind::CreateFolder, actor);
        intent.destination = Some(destination.clone());
        intent
            .preconditions
            .push(crate::OperationPrecondition::DestinationAbsent);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.create_folder(parent, name) {
            Ok(entry) => {
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn rename(
        &mut self,
        source: &FileEntry,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        let source_location = source.child_location();
        self.authorize(CapabilityRight::Rename, &source_location)?;
        self.provider.verify_resource(source.id, &source_location)?;
        let destination = source.location.join(name);
        let mut intent = OperationIntent::new(OperationKind::Rename, actor);
        intent.source = Some(source_location.clone());
        intent.destination = Some(destination);
        intent.affected.push(source.id);
        intent.preconditions.extend([
            crate::OperationPrecondition::SourceExists,
            crate::OperationPrecondition::DestinationAbsent,
        ]);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.rename(&source_location, name) {
            Ok(entry) => {
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn copy(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        actor: Actor,
        cancellation: &CancellationToken,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        let mut check_active = || Ok(());
        let mut control = CopyControl {
            cancellation,
            check_active: &mut check_active,
        };
        self.copy_with_kind(
            source,
            destination,
            name,
            OperationKind::Copy,
            actor,
            &mut control,
        )
    }

    fn copy_cancellable(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        actor: Actor,
        cancellation: &CancellationToken,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        let mut control = CopyControl {
            cancellation,
            check_active,
        };
        self.copy_with_kind(
            source,
            destination,
            name,
            OperationKind::Copy,
            actor,
            &mut control,
        )
    }

    fn copy_with_kind(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        kind: OperationKind,
        actor: Actor,
        control: &mut CopyControl<'_>,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        let source_location = source.child_location();
        self.authorize(CapabilityRight::Read, &source_location)?;
        self.provider.verify_resource(source.id, &source_location)?;
        self.authorize(CapabilityRight::Create, destination)?;
        let target = destination.join(name);
        if target != source_location && target.is_within(&source_location) {
            return Err(FilesError::new(FilesErrorKind::DestinationInsideSource).at(target));
        }
        let mut intent = OperationIntent::new(kind, actor);
        intent.source = Some(source_location.clone());
        intent.destination = Some(target);
        intent.affected.push(source.id);
        intent.preconditions.extend([
            crate::OperationPrecondition::SourceExists,
            crate::OperationPrecondition::DestinationAbsent,
        ]);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.copy_cancellable(
            &source_location,
            destination,
            name,
            control.cancellation,
            control.check_active,
        ) {
            Ok(entry) => {
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn move_item(
        &mut self,
        source: &FileEntry,
        destination: &Location,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        let source_location = source.child_location();
        self.authorize(CapabilityRight::Move, &source_location)?;
        self.provider.verify_resource(source.id, &source_location)?;
        self.authorize(CapabilityRight::Create, destination)?;
        let target = destination.join(name);
        let mut intent = OperationIntent::new(OperationKind::Move, actor);
        intent.source = Some(source_location.clone());
        intent.destination = Some(target);
        intent.affected.push(source.id);
        intent.preconditions.extend([
            crate::OperationPrecondition::SourceExists,
            crate::OperationPrecondition::DestinationAbsent,
        ]);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.move_item(&source_location, destination, name) {
            Ok(entry) => {
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn duplicate(
        &mut self,
        source: &FileEntry,
        actor: Actor,
        cancellation: &CancellationToken,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        let mut check_active = || Ok(());
        let mut control = CopyControl {
            cancellation,
            check_active: &mut check_active,
        };
        self.duplicate_with_control(source, actor, &mut control)
    }

    fn duplicate_cancellable(
        &mut self,
        source: &FileEntry,
        actor: Actor,
        cancellation: &CancellationToken,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        let mut control = CopyControl {
            cancellation,
            check_active,
        };
        self.duplicate_with_control(source, actor, &mut control)
    }

    fn duplicate_with_control(
        &mut self,
        source: &FileEntry,
        actor: Actor,
        control: &mut CopyControl<'_>,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        (control.check_active)()?;
        let parent = source.location.clone();
        let entries = self.list(&parent)?;
        (control.check_active)()?;
        let duplicate_name = available_copy_name(&source.name, &entries)?;
        self.copy_with_kind(
            source,
            &parent,
            &duplicate_name,
            OperationKind::Duplicate,
            actor,
            control,
        )
    }

    fn trash(
        &mut self,
        source: &FileEntry,
        actor: Actor,
    ) -> Result<(TrashEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        let source_location = source.child_location();
        if source.kind == EntryKind::Symlink {
            return Err(FilesError::new(FilesErrorKind::UnsupportedEntry).at(source_location));
        }
        self.authorize(CapabilityRight::Delete, &source_location)?;
        self.provider.verify_resource(source.id, &source_location)?;
        let mut intent = OperationIntent::new(OperationKind::Trash, actor);
        intent.source = Some(source_location);
        intent.affected.push(source.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::SourceExists);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self
            .provider
            .trash(intent.source.as_ref().expect("set above"))
        {
            Ok(trash_entry) => {
                let result = self.success(&intent, vec![trash_entry.id], checkpoint);
                Ok((trash_entry, result))
            }
            Err(error) => {
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn restore(
        &mut self,
        trash_id: ResourceId,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.restore_with_destination(trash_id, None, actor)
    }

    fn restore_as(
        &mut self,
        trash_id: ResourceId,
        parent: &Location,
        name: &FileName,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.restore_with_destination(trash_id, Some(parent.join(name)), actor)
    }

    fn restore_with_destination(
        &mut self,
        trash_id: ResourceId,
        destination: Option<Location>,
        actor: Actor,
    ) -> Result<(FileEntry, OperationResult), FilesError> {
        self.ensure_available()?;
        let item = self
            .provider
            .list_trash()?
            .into_iter()
            .find(|entry| entry.id == trash_id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        self.authorize(CapabilityRight::Restore, &item.original_location)?;
        let destination = match destination {
            Some(explicit) => explicit,
            None => self.provider.restore_destination(&item)?,
        };
        if destination != item.original_location {
            self.authorize(CapabilityRight::Restore, &destination)?;
        }
        let mut intent = OperationIntent::new(OperationKind::Restore, actor);
        intent.source = Some(Location::parse(".nagi-files/trash")?);
        intent.destination = Some(destination.clone());
        intent.affected.push(trash_id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::DestinationAbsent);
        self.begin_operation(&intent)?;
        let checkpoint = self.checkpoint_before(&intent);
        match self.provider.restore_to(trash_id, &destination) {
            Ok(entry) => {
                self.retire_delete_confirmations(trash_id);
                let result = self.success(&intent, vec![entry.id], checkpoint);
                Ok((entry, result))
            }
            Err(error) => {
                if error.kind == FilesErrorKind::PartialFailure {
                    self.retire_delete_confirmations(trash_id);
                }
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn retire_delete_confirmations(&mut self, trash_id: ResourceId) {
        self.pending_confirmations
            .retain(|_, pending| pending.trash_id != trash_id);
    }

    fn request_permanent_delete(
        &mut self,
        trash_id: ResourceId,
    ) -> Result<ConfirmationChallenge, FilesError> {
        self.ensure_available()?;
        let item = self
            .provider
            .list_trash()?
            .into_iter()
            .find(|entry| entry.id == trash_id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        self.authorize(CapabilityRight::PermanentDelete, &item.original_location)?;
        let transaction_id = TransactionId::new();
        let nonce = *self.next_confirmation;
        *self.next_confirmation = self.next_confirmation.wrapping_add(1).max(1);
        if self.pending_confirmations.len() >= MAX_PENDING_CONFIRMATIONS {
            if let Some(oldest) = self.pending_confirmations.keys().min().copied() {
                self.pending_confirmations.remove(&oldest);
            }
        }
        self.pending_confirmations.insert(
            nonce,
            PendingConfirmation {
                transaction_id,
                target: item.id,
                trash_id,
            },
        );
        Ok(ConfirmationChallenge::new(
            nonce,
            transaction_id,
            item.id,
            item.original_location
                .file_name()
                .unwrap_or("item")
                .to_owned(),
        ))
    }

    fn confirm_permanent_delete(
        &mut self,
        pending: PendingConfirmation,
        actor: Actor,
        check_owner: impl FnOnce() -> Result<(), FilesError>,
    ) -> Result<OperationResult, FilesError> {
        self.ensure_available()?;
        let item = self
            .provider
            .list_trash()?
            .into_iter()
            .find(|entry| entry.id == pending.trash_id)
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        self.authorize(CapabilityRight::PermanentDelete, &item.original_location)?;
        let mut intent = OperationIntent::new(OperationKind::PermanentDelete, actor);
        intent.transaction_id = pending.transaction_id;
        intent.source = Some(item.original_location.clone());
        intent.affected.push(item.id);
        intent
            .preconditions
            .push(crate::OperationPrecondition::UserConfirmed);
        self.begin_operation(&intent)?;
        let checkpoint = HookStatus::NotApplicable;
        let mut check_owner = Some(check_owner);
        let mut admit = || {
            let check = check_owner
                .take()
                .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidConfirmation))?;
            check()
        };
        match self
            .provider
            .permanently_delete_with_admission(pending.trash_id, &mut admit)
        {
            Ok(()) => {
                self.retire_delete_confirmations(pending.trash_id);
                Ok(self.success(&intent, vec![item.id], checkpoint))
            }
            Err(error) => {
                if error.kind == FilesErrorKind::PartialFailure {
                    self.retire_delete_confirmations(pending.trash_id);
                }
                self.failure(&intent, &error);
                Err(error)
            }
        }
    }

    fn authorize_search_path(
        &self,
        start: &Location,
        location: &Location,
    ) -> Result<(), FilesError> {
        if location == start || !location.is_within(start) {
            return Err(FilesError::new(FilesErrorKind::InvalidLocation).at(location.clone()));
        }
        let mut ancestor = location.parent();
        while let Some(directory) = ancestor {
            self.authorize(CapabilityRight::Enumerate, &directory)?;
            if directory == *start {
                break;
            }
            ancestor = directory.parent();
        }
        self.authorize(CapabilityRight::Read, location)
    }

    fn ensure_available(&self) -> Result<(), FilesError> {
        match self.provider.availability() {
            ProviderAvailability::Available => Ok(()),
            ProviderAvailability::Unavailable(_) => {
                Err(FilesError::new(FilesErrorKind::ProviderUnavailable))
            }
        }
    }

    fn authorize(&self, right: CapabilityRight, location: &Location) -> Result<(), FilesError> {
        let request = CapabilityRequest {
            right,
            location: location.clone(),
        };
        match self.authorizer.decide(&request) {
            PermissionDecision::Allow => Ok(()),
            PermissionDecision::Ask => {
                Err(FilesError::new(FilesErrorKind::PermissionRequired).at(location.clone()))
            }
            PermissionDecision::Deny => {
                Err(FilesError::new(FilesErrorKind::PermissionDenied).at(location.clone()))
            }
            PermissionDecision::Unavailable => {
                Err(FilesError::new(FilesErrorKind::CapabilityUnavailable).at(location.clone()))
            }
        }
    }

    fn checkpoint_before(&mut self, intent: &OperationIntent) -> HookStatus {
        if intent.reversibility != Reversibility::Reversible {
            return HookStatus::NotApplicable;
        }
        // Workspace membership is restored by the Workspace owner. A Files
        // snapshot contains file bytes and cannot recover the prior membership.
        if matches!(
            intent.kind,
            OperationKind::AddToWorkspace | OperationKind::RemoveFromWorkspace
        ) {
            return HookStatus::Unavailable;
        }
        if self.checkpoint.is_none() {
            return HookStatus::Unavailable;
        }
        let request = WaybackCheckpointRequest {
            transaction_id: intent.transaction_id,
            actor: intent.actor,
            action_id: intent.kind.action_id(),
            source: intent.source.clone(),
            destination: intent.destination.clone(),
            affected: intent.affected.clone(),
            reversibility: intent.reversibility,
        };
        let snapshots = match self.capture_checkpoint_snapshots(&request) {
            Ok(snapshots) => snapshots,
            Err(error) => return HookStatus::Failed(error),
        };
        let Some(hook) = self.checkpoint.as_mut() else {
            return HookStatus::Unavailable;
        };
        match hook.checkpoint_before_with_snapshots(&request, &snapshots) {
            Ok(id) => HookStatus::Created(id),
            Err(error) => HookStatus::Failed(error),
        }
    }

    fn capture_checkpoint_snapshots(
        &self,
        request: &WaybackCheckpointRequest,
    ) -> Result<Vec<CheckpointSnapshot>, String> {
        if request.affected.is_empty() {
            return Ok(Vec::new());
        }
        if request.affected.len() != 1 {
            return Err("Files host checkpoint capture supports one affected resource".to_owned());
        }
        let location = request
            .source
            .as_ref()
            .ok_or_else(|| "Files checkpoint has no pre-operation source location".to_owned())?;
        self.authorize(CapabilityRight::Read, location)
            .map_err(|error| format!("Files checkpoint read permission unavailable: {error:?}"))?;
        let entry = self
            .provider
            .verify_resource(request.affected[0], location)
            .map_err(|error| format!("Files checkpoint source verification failed: {error:?}"))?;
        if entry.kind != EntryKind::File {
            return Err(
                "Files host checkpoint capture currently supports regular files only".into(),
            );
        }
        let contents = self
            .provider
            .read_file_for_resource(location, entry.id, MAX_CHECKPOINT_CAPTURE_BYTES)
            .map_err(|error| format!("Files checkpoint source read failed: {error:?}"))?;
        if contents.len() > MAX_CHECKPOINT_CAPTURE_BYTES {
            return Err("Files checkpoint source exceeds the 16 MiB host capture limit".into());
        }
        Ok(vec![CheckpointSnapshot {
            resource_id: entry.id,
            location: location.clone(),
            contents,
            modified_at_epoch_seconds: entry.modified_at,
        }])
    }

    fn begin_operation(&mut self, intent: &OperationIntent) -> Result<(), FilesError> {
        if intent.actor == Actor::App && intent.reversibility != Reversibility::NoMutation {
            let _ = self.record_activity(intent, &intent.affected, ActivityOutcome::Started);
            return Ok(());
        }
        if intent.actor != Actor::Agent {
            return Ok(());
        }
        match self.record_activity(intent, &intent.affected, ActivityOutcome::Started) {
            HookStatus::Recorded => Ok(()),
            HookStatus::Unavailable => Err(FilesError::new(FilesErrorKind::ActivityUnavailable)),
            HookStatus::Failed(_) => Err(FilesError::new(FilesErrorKind::ActivityFailure)),
            _ => Err(FilesError::new(FilesErrorKind::ActivityFailure)),
        }
    }

    fn success(
        &mut self,
        intent: &OperationIntent,
        affected: Vec<ResourceId>,
        checkpoint: HookStatus,
    ) -> OperationResult {
        let activity = self.record_activity(intent, &affected, ActivityOutcome::Succeeded);
        OperationResult {
            transaction_id: intent.transaction_id,
            action_id: intent.kind.action_id(),
            outcome: OperationOutcome::Applied,
            affected,
            reversibility: intent.reversibility,
            activity,
            checkpoint,
        }
    }

    fn failure(&mut self, intent: &OperationIntent, error: &FilesError) {
        if intent.actor == Actor::App && intent.kind.requires_reconciliation(error.kind) {
            // Preserve the started record until the owner can determine the outcome.
            return;
        }
        let _ = self.record_activity(
            intent,
            &intent.affected,
            ActivityOutcome::Failed(error.kind),
        );
    }

    fn record_activity(
        &mut self,
        intent: &OperationIntent,
        target_resources: &[ResourceId],
        outcome: ActivityOutcome,
    ) -> HookStatus {
        let Some(sink) = self.activity.as_mut() else {
            return HookStatus::Unavailable;
        };
        let event = ActivityEvent {
            transaction_id: intent.transaction_id,
            actor: intent.actor,
            app_id: "com.nagi.files",
            action_id: intent.kind.action_id(),
            source: intent.source.clone(),
            destination: intent.destination.clone(),
            target_resources: target_resources.to_vec(),
            timestamp_epoch_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs() as i64),
            result: outcome,
            reversible: intent.reversibility == Reversibility::Reversible,
        };
        match sink.record(&event) {
            Ok(()) => HookStatus::Recorded,
            Err(error) => HookStatus::Failed(error),
        }
    }
}
fn bounded_preview(contents: Vec<u8>, location: &Location) -> Result<Vec<u8>, FilesError> {
    if contents.len() > crate::MAX_PREVIEW_BYTES {
        return Err(FilesError::new(FilesErrorKind::FileTooLarge).at(location.clone()));
    }
    Ok(contents)
}

fn available_copy_name(original: &FileName, entries: &[FileEntry]) -> Result<FileName, FilesError> {
    let stem = original.as_str();
    let (base, extension) = match stem.rsplit_once('.') {
        Some((base, extension)) if !base.is_empty() => (base, Some(extension)),
        _ => (stem, None),
    };
    let make_name = |suffix: &str| match extension {
        Some(extension) => FileName::parse(&format!("{base} {suffix}.{extension}")),
        None => FileName::parse(&format!("{base} {suffix}")),
    };
    let first = make_name("copy")?;
    if !entries.iter().any(|entry| entry.name == first) {
        return Ok(first);
    }
    let occupied: HashSet<&str> = entries
        .iter()
        .map(|entry| entry.name.as_str())
        .filter(|name| name.strip_prefix(base).is_some_and(|rest| rest.starts_with(" copy ")))
        .collect();
    for index in 2..=1000 {
        let name = make_name(&format!("copy {index}"))?;
        if !occupied.contains(name.as_str()) {
            return Ok(name);
        }
    }
    Err(FilesError::new(FilesErrorKind::Conflict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CapabilityGrant, CapabilitySet, InMemoryProvider};

    #[test]
    fn durable_observation_checks_read_authority_before_provider_lookup() {
        let mut provider = InMemoryProvider::new();
        let location = Location::parse("report.txt").unwrap();
        let observed = provider.insert_file(&location, b"report").unwrap();
        let mut service = FilesService::new(provider, CapabilitySet::from_grants([]));
        assert_eq!(
            service.observe_durable_resource(&location).unwrap_err().kind,
            FilesErrorKind::PermissionDenied
        );
        assert_eq!(
            service
                .observe_current_durable_resource(&Location::root(), &location, observed.id)
                .unwrap_err()
                .kind,
            FilesErrorKind::PermissionDenied
        );
        assert_eq!(
            service
                .verify_durable_resource(&location, DurableResourceId(1))
                .unwrap_err()
                .kind,
            FilesErrorKind::PermissionDenied
        );
        assert_eq!(
            service
                .read_durable_file(&location, DurableResourceId(1))
                .unwrap_err()
                .kind,
            FilesErrorKind::PermissionDenied
        );
        service
            .authorizer
            .grant(CapabilityGrant::allow(location.clone(), CapabilityRight::Read));
        assert_eq!(
            service.observe_durable_resource(&location).unwrap_err().kind,
            FilesErrorKind::ProviderUnavailable
        );
        assert_eq!(
            service
                .observe_current_durable_resource(&Location::root(), &location, observed.id)
                .unwrap_err()
                .kind,
            FilesErrorKind::PermissionDenied
        );
        assert_eq!(
            service
                .resolve_durable_search_hit(&location, DurableResourceId(1))
                .unwrap_err()
                .kind,
            FilesErrorKind::PermissionDenied
        );
        service.authorizer.grant(CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        ));
        assert_eq!(
            service
                .observe_current_durable_resource(&Location::root(), &location, observed.id)
                .unwrap_err()
                .kind,
            FilesErrorKind::ProviderUnavailable
        );
        assert_eq!(
            service
                .resolve_durable_search_hit(&location, DurableResourceId(1))
                .unwrap_err()
                .kind,
            FilesErrorKind::ProviderUnavailable
        );
    }

    fn trash_confirmation_fixture() -> (FilesService<InMemoryProvider, CapabilitySet>, TrashEntry) {
        let mut service = FilesService::new(
            InMemoryProvider::new(),
            CapabilitySet::from_grants(
                [CapabilityRight::Delete, CapabilityRight::Restore, CapabilityRight::PermanentDelete]
                    .map(|right| CapabilityGrant::allow(Location::root(), right)),
            ),
        );
        let source = service
            .provider_mut()
            .insert_file(&Location::parse("report.txt").unwrap(), b"report")
            .unwrap();
        let (trashed, _) = service.trash(&source, Actor::User).unwrap();
        (service, trashed)
    }

    #[test]
    fn permanent_delete_rechecks_permission_after_confirmation_is_requested() {
        let (mut service, trashed) = trash_confirmation_fixture();
        let challenge = service.request_permanent_delete(trashed.id).unwrap();
        let allowed = service.authorizer.clone();
        service.authorizer.grant(CapabilityGrant::deny(
            trashed.original_location.clone(),
            CapabilityRight::PermanentDelete,
        ));
        assert_eq!(
            service
                .confirm_permanent_delete(challenge.clone(), Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::PermissionDenied
        );
        assert_eq!(service.provider().list_trash().unwrap(), vec![trashed.clone()]);

        service.authorizer = allowed;
        assert_eq!(
            service
                .confirm_permanent_delete(challenge, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation
        );
        let fresh = service.request_permanent_delete(trashed.id).unwrap();
        service.confirm_permanent_delete(fresh, Actor::User).unwrap();
        assert!(service.provider().list_trash().unwrap().is_empty());
    }

    #[test]
    fn delete_confirmation_rechecks_launch_immediately_before_mutation() {
        let (mut service, trashed) = trash_confirmation_fixture();
        let challenge = service.request_permanent_delete(trashed.id).unwrap();
        assert_eq!(
            service.confirm_permanent_delete_with_check(challenge.clone(), Actor::User, || {
                Err(FilesError::new(FilesErrorKind::InvalidConfirmation))
            })
            .unwrap_err()
            .kind,
            FilesErrorKind::InvalidConfirmation
        );
        assert_eq!(
            service.confirm_permanent_delete(challenge, Actor::User).unwrap_err().kind,
            FilesErrorKind::InvalidConfirmation
        );
        assert_eq!(service.provider().list_trash().unwrap(), vec![trashed]);
    }

    #[test]
    fn a_previous_delete_confirmation_cannot_delete_a_retrashed_resource() {
        let (mut service, trashed) = trash_confirmation_fixture();
        let previous = service.request_permanent_delete(trashed.id).unwrap();
        let (restored, _) = service.restore(trashed.id, Actor::User).unwrap();
        let (retrashed, _) = service.trash(&restored, Actor::User).unwrap();
        assert_eq!(retrashed.id, trashed.id);

        assert_eq!(
            service
                .confirm_permanent_delete(previous, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation
        );
        assert_eq!(service.provider().list_trash().unwrap(), vec![retrashed.clone()]);
        let (restored_again, _) = service.restore(retrashed.id, Actor::User).unwrap();
        assert_eq!(restored_again.id, restored.id);
        assert_eq!(
            service.provider().read_file(&restored_again.child_location(), 32).unwrap(),
            b"report"
        );
    }

    #[test]
    fn unavailable_provider_keeps_trash_until_the_user_confirms_again() {
        let (mut service, trashed) = trash_confirmation_fixture();
        let challenge = service.request_permanent_delete(trashed.id).unwrap();
        service.provider_mut().set_unavailable("offline");
        assert_eq!(
            service
                .confirm_permanent_delete(challenge.clone(), Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::ProviderUnavailable
        );

        service.provider_mut().set_available();
        assert_eq!(
            service.provider().list_trash().unwrap(),
            vec![trashed.clone()]
        );
        assert_eq!(
            service
                .confirm_permanent_delete(challenge, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation
        );
        assert_eq!(
            service.provider().list_trash().unwrap(),
            vec![trashed.clone()]
        );
        let fresh = service.request_permanent_delete(trashed.id).unwrap();
        service
            .confirm_permanent_delete(fresh, Actor::User)
            .unwrap();
        assert!(service.provider().list_trash().unwrap().is_empty());
    }

    #[test]
    fn restoring_a_file_retires_its_pending_delete_confirmations() {
        let mut service = FilesService::new(
            InMemoryProvider::new(),
            CapabilitySet::from_grants(
                [CapabilityRight::Delete, CapabilityRight::Restore, CapabilityRight::PermanentDelete]
                    .map(|right| CapabilityGrant::allow(Location::root(), right)),
            ),
        );
        let original = Location::parse("restore.txt").unwrap();
        let source = service.provider_mut().insert_file(&original, b"restore").unwrap();
        let other = service
            .provider_mut()
            .insert_file(&Location::parse("other.txt").unwrap(), b"other")
            .unwrap();
        let (trash, _) = service.trash(&source, Actor::User).unwrap();
        let (other_trash, _) = service.trash(&other, Actor::User).unwrap();
        service.request_permanent_delete(trash.id).unwrap();
        service.request_permanent_delete(trash.id).unwrap();
        service.request_permanent_delete(other_trash.id).unwrap();

        let replacement = service
            .provider_mut()
            .insert_file(&original, b"replacement")
            .unwrap();
        assert_eq!(
            service.restore(trash.id, Actor::User).unwrap_err().kind,
            FilesErrorKind::Conflict
        );
        assert_eq!(service.pending_confirmations.len(), 3);
        assert_eq!(service.provider.metadata(&original).unwrap().id, replacement.id);
        service
            .provider_mut()
            .rename(&original, &FileName::parse("replacement.txt").unwrap())
            .unwrap();

        let (restored, _) = service.restore(trash.id, Actor::User).unwrap();
        assert_eq!(restored.id, source.id);
        assert_eq!(restored.child_location(), original);
        assert_eq!(service.pending_confirmations.len(), 1);
        assert_eq!(
            service.pending_confirmations.values().next().unwrap().trash_id,
            other_trash.id
        );
    }

    #[test]
    fn pending_permanent_delete_confirmations_are_bounded() {
        let mut service = FilesService::new(
            InMemoryProvider::new(),
            CapabilitySet::from_grants([
                CapabilityGrant::allow(Location::root(), CapabilityRight::Delete),
                CapabilityGrant::allow(Location::root(), CapabilityRight::PermanentDelete),
            ]),
        );
        let source = service
            .provider_mut()
            .insert_file(&Location::parse("old.txt").unwrap(), b"old")
            .unwrap();
        let (trash, _) = service.trash(&source, Actor::User).unwrap();
        let other_source = service
            .provider_mut()
            .insert_file(&Location::parse("other.txt").unwrap(), b"other")
            .unwrap();
        let (other_trash, _) = service.trash(&other_source, Actor::User).unwrap();
        let first = service.request_permanent_delete(other_trash.id).unwrap();
        let mut latest = None;
        for _ in 1..=MAX_PENDING_CONFIRMATIONS {
            latest = Some(service.request_permanent_delete(trash.id).unwrap());
        }

        assert_eq!(
            service.pending_confirmations.len(),
            MAX_PENDING_CONFIRMATIONS
        );
        assert_eq!(
            service
                .confirm_permanent_delete(first, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation
        );
        service.request_permanent_delete(other_trash.id).unwrap();
        let current = latest.unwrap();
        service
            .confirm_permanent_delete(current.clone(), Actor::User)
            .unwrap();
        assert_eq!(
            service
                .confirm_permanent_delete(current, Actor::User)
                .unwrap_err()
                .kind,
            FilesErrorKind::InvalidConfirmation
        );
        assert_eq!(service.pending_confirmations.len(), 1);
        assert_eq!(
            service.pending_confirmations.values().next().unwrap().trash_id,
            other_trash.id
        );
        assert_eq!(service.provider.list_trash().unwrap(), vec![other_trash]);
    }
}
