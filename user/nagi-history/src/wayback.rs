//! Checkpoint metadata, restore planning, and backend boundaries.
//!
//! A checkpoint stores references to versioned objects and a backend handle. The
//! snapshot bytes live behind `SnapshotBackend`; this module never treats an
//! Activity event or a checkpoint record as snapshot data.

use crate::activity::RevisionId;
use crate::activity::{
    ActionKind, ActivityDraft, ActivityError, ActivitySink, Actor, CausalParent, CheckpointId,
    CorrelationId, EventId, EventResult, FailureCode, Provenance, Timestamp, TransactionId,
};
use crate::{ActivityContext, ObjectId, WorkspaceId};

pub const MAX_CHECKPOINTS: usize = 64;
pub const MAX_CHECKPOINT_OBJECTS: usize = 8;
pub const MAX_RESTORE_ITEMS: usize = MAX_CHECKPOINT_OBJECTS;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotBackendRef(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckpointObject {
    object_id: ObjectId,
    revision_id: RevisionId,
}

impl CheckpointObject {
    pub const fn new(object_id: ObjectId, revision_id: RevisionId) -> Self {
        Self {
            object_id,
            revision_id,
        }
    }

    pub const fn object_id(self) -> ObjectId {
        self.object_id
    }

    pub const fn revision_id(self) -> RevisionId {
        self.revision_id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointScope {
    Document,
    Workspace,
    Transaction,
    System,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointOrigin {
    User,
    Agent,
    Application,
    Automation,
    System,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointReason {
    UserRequested,
    BeforeAgentChange,
    TransactionBoundary,
    AutomaticHistory,
    SystemMaintenance,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointValidity {
    Available,
    Expired,
    Unavailable,
    Corrupt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckpointDraft {
    created_at: Timestamp,
    actor: Actor,
    context: ActivityContext,
    provenance: Provenance,
    scope: CheckpointScope,
    origin: CheckpointOrigin,
    reason: CheckpointReason,
    backend_ref: SnapshotBackendRef,
    objects: [Option<CheckpointObject>; MAX_CHECKPOINT_OBJECTS],
    object_count: u8,
    transaction_id: Option<TransactionId>,
}

impl CheckpointDraft {
    pub const fn new(
        created_at: Timestamp,
        actor: Actor,
        context: ActivityContext,
        scope: CheckpointScope,
        origin: CheckpointOrigin,
        reason: CheckpointReason,
        backend_ref: SnapshotBackendRef,
    ) -> Self {
        Self {
            created_at,
            actor,
            context,
            provenance: Provenance::Direct {
                originating_intent: None,
            },
            scope,
            origin,
            reason,
            backend_ref,
            objects: [None; MAX_CHECKPOINT_OBJECTS],
            object_count: 0,
            transaction_id: None,
        }
    }

    pub fn with_object(mut self, object: CheckpointObject) -> Result<Self, CheckpointError> {
        if let Some(existing) = self
            .objects()
            .find(|existing| existing.object_id == object.object_id)
        {
            return if existing.revision_id == object.revision_id {
                Ok(self)
            } else {
                Err(CheckpointError::InvalidScopeObjects)
            };
        }
        if self.object_count as usize == MAX_CHECKPOINT_OBJECTS {
            return Err(CheckpointError::TooManyObjects);
        }
        self.objects[self.object_count as usize] = Some(object);
        self.object_count += 1;
        Ok(self)
    }

    pub const fn created_at(self) -> Timestamp {
        self.created_at
    }

    pub const fn actor(self) -> Actor {
        self.actor
    }

    pub const fn context(self) -> ActivityContext {
        self.context
    }

    pub const fn provenance(self) -> Provenance {
        self.provenance
    }

    pub const fn scope(self) -> CheckpointScope {
        self.scope
    }

    pub const fn origin(self) -> CheckpointOrigin {
        self.origin
    }

    pub const fn reason(self) -> CheckpointReason {
        self.reason
    }

    pub const fn backend_ref(self) -> SnapshotBackendRef {
        self.backend_ref
    }

    pub const fn transaction_id(self) -> Option<TransactionId> {
        self.transaction_id
    }

    pub const fn object_count(self) -> usize {
        self.object_count as usize
    }

    pub fn objects(&self) -> impl Iterator<Item = CheckpointObject> + '_ {
        self.objects[..self.object_count as usize]
            .iter()
            .filter_map(|object| *object)
    }

    pub fn creation_activity(self, id: CheckpointId) -> Result<ActivityDraft, CheckpointError> {
        let draft = self.validate()?;
        CheckpointId::new(id.0).map_err(|_| CheckpointError::InvalidId)?;
        let mut event = ActivityDraft::new(
            draft.created_at,
            draft.actor,
            draft.context,
            ActionKind::CheckpointCreated,
        )
        .with_result(EventResult::Succeeded)
        .with_provenance(draft.provenance)
        .with_checkpoint_after(id);
        if let Some(transaction_id) = draft.transaction_id {
            event = event.with_transaction(transaction_id);
        }
        event = event
            .with_metadata(
                crate::activity::MetadataKey::ItemCount,
                crate::activity::MetadataValue::Count(draft.object_count as u32),
                crate::activity::PrivacyClass::PublicMetadata,
            )
            .map_err(CheckpointError::Activity)?;
        Ok(event)
    }

    /// Validate and materialize a durable checkpoint record with its stored ID.
    pub fn into_record(self, id: CheckpointId) -> Result<CheckpointRecord, CheckpointError> {
        CheckpointId::new(id.0).map_err(|_| CheckpointError::InvalidId)?;
        let draft = self.validate()?;
        Ok(CheckpointRecord {
            id,
            created_at: draft.created_at,
            actor: draft.actor,
            context: draft.context,
            provenance: draft.provenance,
            scope: draft.scope,
            origin: draft.origin,
            reason: draft.reason,
            backend_ref: draft.backend_ref,
            objects: draft.objects,
            object_count: draft.object_count,
            transaction_id: draft.transaction_id,
            validity: CheckpointValidity::Available,
            pinned: false,
        })
    }

    pub const fn with_provenance(mut self, provenance: Provenance) -> Self {
        self.provenance = provenance;
        self
    }

    pub const fn with_transaction(mut self, transaction_id: TransactionId) -> Self {
        self.transaction_id = Some(transaction_id);
        self
    }

    fn validate(self) -> Result<Self, CheckpointError> {
        if self.backend_ref.0 == 0 {
            return Err(CheckpointError::InvalidBackendReference);
        }
        for object in self.objects() {
            RevisionId::new(object.revision_id.0).map_err(|_| CheckpointError::InvalidId)?;
        }
        if self.object_count == 0 {
            return Err(CheckpointError::EmptyCheckpoint);
        }
        if self.scope == CheckpointScope::Document && self.object_count != 1 {
            return Err(CheckpointError::InvalidScopeObjects);
        }
        if self.scope == CheckpointScope::Workspace && self.context.workspace_id.is_none() {
            return Err(CheckpointError::MissingWorkspace);
        }
        if self.scope == CheckpointScope::Transaction && self.transaction_id.is_none() {
            return Err(CheckpointError::MissingTransaction);
        }
        if self.actor.kind() == crate::activity::ActorKind::Agent
            && !matches!(self.provenance, Provenance::Delegated { .. })
        {
            return Err(CheckpointError::MissingDelegationProvenance);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckpointRecord {
    id: CheckpointId,
    created_at: Timestamp,
    actor: Actor,
    context: ActivityContext,
    provenance: Provenance,
    scope: CheckpointScope,
    origin: CheckpointOrigin,
    reason: CheckpointReason,
    backend_ref: SnapshotBackendRef,
    objects: [Option<CheckpointObject>; MAX_CHECKPOINT_OBJECTS],
    object_count: u8,
    transaction_id: Option<TransactionId>,
    validity: CheckpointValidity,
    pinned: bool,
}

impl CheckpointRecord {
    /// Rebuild a read record with the pin state owned by a durable provider.
    /// This changes only the returned value; persisted user pin changes must
    /// still use the store mutation method and its authorization policy.
    pub const fn with_pinned_state(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    pub const fn id(&self) -> CheckpointId {
        self.id
    }

    pub const fn created_at(&self) -> Timestamp {
        self.created_at
    }

    pub const fn actor(&self) -> Actor {
        self.actor
    }

    pub const fn context(&self) -> ActivityContext {
        self.context
    }

    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }

    pub const fn scope(&self) -> CheckpointScope {
        self.scope
    }

    pub const fn origin(&self) -> CheckpointOrigin {
        self.origin
    }

    pub const fn reason(&self) -> CheckpointReason {
        self.reason
    }

    pub const fn backend_ref(&self) -> SnapshotBackendRef {
        self.backend_ref
    }

    pub const fn transaction_id(&self) -> Option<TransactionId> {
        self.transaction_id
    }

    pub const fn validity(&self) -> CheckpointValidity {
        self.validity
    }

    pub const fn is_pinned(&self) -> bool {
        self.pinned
    }

    pub fn objects(&self) -> impl Iterator<Item = CheckpointObject> + '_ {
        self.objects[..self.object_count as usize]
            .iter()
            .filter_map(|object| *object)
    }

    pub fn object(&self, object_id: ObjectId) -> Option<CheckpointObject> {
        self.objects().find(|object| object.object_id == object_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointError {
    Capacity,
    Activity(ActivityError),
    InvalidId,
    InvalidBackendReference,
    EmptyCheckpoint,
    InvalidScopeObjects,
    MissingWorkspace,
    MissingTransaction,
    MissingDelegationProvenance,
    TooManyObjects,
    NotFound,
    PermissionDenied,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointPinChange {
    Changed(EventId),
    Unchanged,
}

/// Provenance and actor details for a user-visible checkpoint pin change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckpointPinRequest {
    checkpoint_id: CheckpointId,
    pinned: bool,
    occurred_at: Timestamp,
    actor: Actor,
    provenance: Provenance,
}

impl CheckpointPinRequest {
    pub const fn new(
        checkpoint_id: CheckpointId,
        pinned: bool,
        occurred_at: Timestamp,
        actor: Actor,
        provenance: Provenance,
    ) -> Self {
        Self {
            checkpoint_id,
            pinned,
            occurred_at,
            actor,
            provenance,
        }
    }
}

pub trait CheckpointMutationPolicy {
    fn can_change_pin(&self, actor: Actor, checkpoint: &CheckpointRecord, pinned: bool) -> bool;
}

pub struct CheckpointStore {
    records: [Option<CheckpointRecord>; MAX_CHECKPOINTS],
    length: usize,
    next_id: u64,
}

impl CheckpointStore {
    pub const fn new() -> Self {
        Self {
            records: [None; MAX_CHECKPOINTS],
            length: 0,
            next_id: 1,
        }
    }

    pub const fn len(&self) -> usize {
        self.length
    }

    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn can_create(&self) -> bool {
        self.next_id != u64::MAX
            && (self.length < MAX_CHECKPOINTS || self.oldest_unpinned_index().is_some())
    }

    pub(crate) fn get(&self, id: CheckpointId) -> Option<&CheckpointRecord> {
        self.records[..MAX_CHECKPOINTS]
            .iter()
            .filter_map(|record| record.as_ref())
            .find(|record| record.id == id)
    }

    pub fn get_visible(
        &self,
        id: CheckpointId,
        viewer: Actor,
        policy: &dyn CheckpointAccessPolicy,
    ) -> Option<&CheckpointRecord> {
        self.get(id)
            .filter(|record| policy.can_read(viewer, record))
    }

    /// Record checkpoint metadata and its Activity entry. Full stores evict the
    /// oldest unpinned checkpoint only; pinned records are never auto-pruned.
    pub fn create(
        &mut self,
        draft: CheckpointDraft,
        activity: &mut dyn ActivitySink,
    ) -> Result<(CheckpointId, EventId), CheckpointError> {
        let draft = draft.validate()?;
        if !self.can_create() || !activity.can_append() {
            return Err(CheckpointError::Capacity);
        }
        let id = CheckpointId::new(self.next_id).map_err(|_| CheckpointError::InvalidId)?;
        let destination = self
            .records
            .iter()
            .position(Option::is_none)
            .or_else(|| self.oldest_unpinned_index())
            .ok_or(CheckpointError::Capacity)?;
        let record = draft.into_record(id)?;
        let event = draft.creation_activity(id)?;
        let event = event
            .validate_for_append()
            .map_err(CheckpointError::Activity)?;
        let event_id = activity.append(event).map_err(CheckpointError::Activity)?;
        if self.records[destination].is_none() {
            self.length += 1;
        }
        self.records[destination] = Some(record);
        self.next_id += 1;
        Ok((id, event_id))
    }

    /// Pin state is user-visible Activity and is changed only after policy and
    /// ledger capacity checks succeed. Repeating the current state is a no-op.
    pub fn set_pinned(
        &mut self,
        request: CheckpointPinRequest,
        policy: &dyn CheckpointMutationPolicy,
        activity: &mut dyn ActivitySink,
    ) -> Result<CheckpointPinChange, CheckpointError> {
        let CheckpointPinRequest {
            checkpoint_id: id,
            pinned,
            occurred_at,
            actor,
            provenance,
        } = request;
        let index = self.records[..MAX_CHECKPOINTS]
            .iter()
            .position(|record| record.is_some_and(|record| record.id == id))
            .ok_or(CheckpointError::NotFound)?;
        let record = self.records[index].ok_or(CheckpointError::NotFound)?;
        if !policy.can_change_pin(actor, &record, pinned) {
            return Err(CheckpointError::PermissionDenied);
        }
        if record.pinned == pinned {
            return Ok(CheckpointPinChange::Unchanged);
        }
        if !activity.can_append() {
            return Err(CheckpointError::Capacity);
        }
        let action = if pinned {
            ActionKind::CheckpointPinned
        } else {
            ActionKind::CheckpointUnpinned
        };
        let mut event = ActivityDraft::new(occurred_at, actor, record.context, action)
            .with_result(EventResult::Succeeded)
            .with_provenance(provenance)
            .with_checkpoint_after(id)
            .with_metadata(
                crate::activity::MetadataKey::ItemCount,
                crate::activity::MetadataValue::Count(record.object_count as u32),
                crate::activity::PrivacyClass::PublicMetadata,
            )
            .map_err(CheckpointError::Activity)?;
        if let Some(transaction_id) = record.transaction_id {
            event = event.with_transaction(transaction_id);
        }
        let event = event
            .validate_for_append()
            .map_err(CheckpointError::Activity)?;
        self.records[index]
            .as_mut()
            .ok_or(CheckpointError::NotFound)?
            .pinned = pinned;
        let event_id = match activity.append(event) {
            Ok(event_id) => event_id,
            Err(error) => {
                if let Some(record) = self.records[index].as_mut() {
                    record.pinned = !pinned;
                }
                return Err(CheckpointError::Activity(error));
            }
        };
        Ok(CheckpointPinChange::Changed(event_id))
    }

    #[cfg(test)]
    pub(crate) fn query(&self, filter: CheckpointQuery) -> CheckpointQueryIter<'_> {
        CheckpointQueryIter {
            store: self,
            filter,
            viewer: None,
            policy: None,
            cursor: None,
        }
    }

    pub fn query_visible<'a>(
        &'a self,
        filter: CheckpointQuery,
        viewer: Actor,
        policy: &'a dyn CheckpointAccessPolicy,
    ) -> CheckpointQueryIter<'a> {
        CheckpointQueryIter {
            store: self,
            filter,
            viewer: Some(viewer),
            policy: Some(policy),
            cursor: None,
        }
    }

    fn oldest_unpinned_index(&self) -> Option<usize> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| record.as_ref().map(|record| (index, record)))
            .filter(|(_, record)| !record.pinned)
            .min_by_key(|(_, record)| (record.created_at, record.id.0))
            .map(|(index, _)| index)
    }
}

impl Default for CheckpointStore {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckpointVersionRequest {
    opened_by: Actor,
    checkpoint_id: CheckpointId,
    object_id: ObjectId,
    revision_id: RevisionId,
    backend_ref: SnapshotBackendRef,
    context: ActivityContext,
}

impl CheckpointVersionRequest {
    pub const fn opened_by(self) -> Actor {
        self.opened_by
    }

    pub const fn checkpoint_id(self) -> CheckpointId {
        self.checkpoint_id
    }

    pub const fn object_id(self) -> ObjectId {
        self.object_id
    }

    pub const fn revision_id(self) -> RevisionId {
        self.revision_id
    }

    pub const fn backend_ref(self) -> SnapshotBackendRef {
        self.backend_ref
    }

    pub const fn context(self) -> ActivityContext {
        self.context
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointVersionOpenError {
    CheckpointUnavailable,
    ObjectNotInCheckpoint,
    Denied(FailureCode),
}

pub trait CheckpointVersionOpenPolicy {
    fn authorize_open(
        &self,
        actor: Actor,
        checkpoint: &CheckpointRecord,
        object: ObjectId,
    ) -> Result<(), FailureCode>;
}

/// The resource provider opens a version by opaque ObjectId/revision reference
/// and performs its own capability validation. No host path is accepted here.
pub trait CheckpointVersionOpener {
    fn open_version(&mut self, request: CheckpointVersionRequest) -> Result<(), FailureCode>;
}

pub fn open_checkpoint_version<S: CheckpointReadStore>(
    store: &S,
    checkpoint_id: CheckpointId,
    object_id: ObjectId,
    viewer: Actor,
    visibility: &dyn CheckpointAccessPolicy,
    policy: &dyn CheckpointVersionOpenPolicy,
    opener: &mut dyn CheckpointVersionOpener,
) -> Result<(), CheckpointVersionOpenError> {
    let checkpoint = store
        .get_checkpoint_visible(checkpoint_id, viewer, visibility)
        .filter(|record| record.validity == CheckpointValidity::Available)
        .ok_or(CheckpointVersionOpenError::CheckpointUnavailable)?;
    let object = checkpoint
        .object(object_id)
        .ok_or(CheckpointVersionOpenError::ObjectNotInCheckpoint)?;
    policy
        .authorize_open(viewer, checkpoint, object_id)
        .map_err(CheckpointVersionOpenError::Denied)?;
    opener
        .open_version(CheckpointVersionRequest {
            opened_by: viewer,
            checkpoint_id,
            object_id,
            revision_id: object.revision_id,
            backend_ref: checkpoint.backend_ref,
            context: checkpoint.context,
        })
        .map_err(CheckpointVersionOpenError::Denied)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevisionDraft {
    object_id: ObjectId,
    parent: Option<RevisionId>,
    created_at: Timestamp,
    actor: Actor,
    provenance: Provenance,
    context: ActivityContext,
    backend_ref: SnapshotBackendRef,
    transaction_id: Option<TransactionId>,
}

impl RevisionDraft {
    pub const fn new(
        object_id: ObjectId,
        parent: Option<RevisionId>,
        created_at: Timestamp,
        actor: Actor,
        context: ActivityContext,
        backend_ref: SnapshotBackendRef,
    ) -> Self {
        Self {
            object_id,
            parent,
            created_at,
            actor,
            provenance: Provenance::Direct {
                originating_intent: None,
            },
            context,
            backend_ref,
            transaction_id: None,
        }
    }

    pub const fn with_provenance(mut self, provenance: Provenance) -> Self {
        self.provenance = provenance;
        self
    }

    pub const fn with_transaction(mut self, transaction: TransactionId) -> Self {
        self.transaction_id = Some(transaction);
        self
    }

    /// Validate and materialize a durable revision record with its stored ID.
    pub fn into_record(self, id: RevisionId) -> Result<RevisionRecord, RevisionError> {
        RevisionId::new(id.0).map_err(|_| RevisionError::InvalidId)?;
        let draft = self.validate()?;
        Ok(RevisionRecord {
            id,
            object_id: draft.object_id,
            parent: draft.parent,
            created_at: draft.created_at,
            actor: draft.actor,
            provenance: draft.provenance,
            context: draft.context,
            backend_ref: draft.backend_ref,
            transaction_id: draft.transaction_id,
        })
    }

    fn validate(self) -> Result<Self, RevisionError> {
        if let Some(parent) = self.parent {
            RevisionId::new(parent.0).map_err(|_| RevisionError::InvalidId)?;
        }
        if self.backend_ref.0 == 0 {
            return Err(RevisionError::InvalidBackendReference);
        }
        if self.actor.kind() == crate::activity::ActorKind::Agent
            && !matches!(self.provenance, Provenance::Delegated { .. })
        {
            return Err(RevisionError::MissingDelegationProvenance);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevisionRecord {
    id: RevisionId,
    object_id: ObjectId,
    parent: Option<RevisionId>,
    created_at: Timestamp,
    actor: Actor,
    provenance: Provenance,
    context: ActivityContext,
    backend_ref: SnapshotBackendRef,
    transaction_id: Option<TransactionId>,
}

impl RevisionRecord {
    pub const fn id(&self) -> RevisionId {
        self.id
    }

    pub const fn object_id(&self) -> ObjectId {
        self.object_id
    }

    pub const fn parent(&self) -> Option<RevisionId> {
        self.parent
    }

    pub const fn created_at(&self) -> Timestamp {
        self.created_at
    }

    pub const fn actor(&self) -> Actor {
        self.actor
    }

    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }

    pub const fn context(&self) -> ActivityContext {
        self.context
    }

    pub const fn backend_ref(&self) -> SnapshotBackendRef {
        self.backend_ref
    }

    pub const fn transaction_id(&self) -> Option<TransactionId> {
        self.transaction_id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RevisionError {
    Capacity,
    InvalidId,
    InvalidBackendReference,
    MissingDelegationProvenance,
    MissingParent,
    ParentObjectMismatch,
}

pub const MAX_REVISIONS: usize = 128;

/// Bounded semantic revision index. Version bytes remain in a snapshot/version
/// backend and are referenced by `SnapshotBackendRef`.
pub struct RevisionStore {
    records: [Option<RevisionRecord>; MAX_REVISIONS],
    length: usize,
    next_id: u64,
}

impl RevisionStore {
    pub const fn new() -> Self {
        Self {
            records: [None; MAX_REVISIONS],
            length: 0,
            next_id: 1,
        }
    }

    pub const fn len(&self) -> usize {
        self.length
    }

    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn append(&mut self, draft: RevisionDraft) -> Result<RevisionId, RevisionError> {
        if self.length == MAX_REVISIONS || self.next_id == u64::MAX {
            return Err(RevisionError::Capacity);
        }
        let draft = draft.validate()?;
        if let Some(parent_id) = draft.parent {
            let Some(parent) = self.get(parent_id) else {
                return Err(RevisionError::MissingParent);
            };
            if parent.object_id != draft.object_id {
                return Err(RevisionError::ParentObjectMismatch);
            }
        }
        let id = RevisionId::new(self.next_id).map_err(|_| RevisionError::InvalidId)?;
        let record = draft.into_record(id)?;
        self.records[self.length] = Some(record);
        self.length += 1;
        self.next_id += 1;
        Ok(id)
    }

    pub(crate) fn get(&self, id: RevisionId) -> Option<&RevisionRecord> {
        self.records[..self.length]
            .iter()
            .filter_map(|record| record.as_ref())
            .find(|record| record.id == id)
    }

    pub fn get_visible(
        &self,
        id: RevisionId,
        viewer: Actor,
        policy: &dyn RevisionAccessPolicy,
    ) -> Option<&RevisionRecord> {
        self.get(id)
            .filter(|record| policy.can_read(viewer, record))
    }

    #[cfg(test)]
    pub(crate) fn query(&self, filter: RevisionQuery) -> RevisionQueryIter<'_> {
        RevisionQueryIter {
            store: self,
            filter,
            viewer: None,
            policy: None,
            cursor: None,
        }
    }

    pub fn query_visible<'a>(
        &'a self,
        filter: RevisionQuery,
        viewer: Actor,
        policy: &'a dyn RevisionAccessPolicy,
    ) -> RevisionQueryIter<'a> {
        RevisionQueryIter {
            store: self,
            filter,
            viewer: Some(viewer),
            policy: Some(policy),
            cursor: None,
        }
    }
}

impl Default for RevisionStore {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RevisionQuery {
    object: Option<ObjectId>,
    actor: Option<Actor>,
    workspace: Option<WorkspaceId>,
    transaction: Option<TransactionId>,
    time_range: Option<crate::activity::ActivityTimeRange>,
}

impl RevisionQuery {
    pub const fn object(mut self, object: ObjectId) -> Self {
        self.object = Some(object);
        self
    }

    pub const fn actor(mut self, actor: Actor) -> Self {
        self.actor = Some(actor);
        self
    }

    pub const fn workspace(mut self, workspace: WorkspaceId) -> Self {
        self.workspace = Some(workspace);
        self
    }

    pub const fn transaction(mut self, transaction: TransactionId) -> Self {
        self.transaction = Some(transaction);
        self
    }

    pub const fn time_range(mut self, range: crate::activity::ActivityTimeRange) -> Self {
        self.time_range = Some(range);
        self
    }

    pub fn matches(self, record: &RevisionRecord) -> bool {
        self.object.is_none_or(|object| record.object_id == object)
            && self.actor.is_none_or(|actor| record.actor == actor)
            && self
                .workspace
                .is_none_or(|workspace| record.context.workspace_id == Some(workspace))
            && self
                .transaction
                .is_none_or(|transaction| record.transaction_id == Some(transaction))
            && !self.time_range.is_some_and(|range| {
                record.created_at < range.start_inclusive()
                    || record.created_at >= range.end_exclusive()
            })
    }
}

pub struct RevisionQueryIter<'a> {
    store: &'a RevisionStore,
    filter: RevisionQuery,
    viewer: Option<Actor>,
    policy: Option<&'a dyn RevisionAccessPolicy>,
    cursor: Option<(Timestamp, RevisionId)>,
}

pub trait RevisionAccessPolicy {
    fn can_read(&self, viewer: Actor, revision: &RevisionRecord) -> bool;
}

impl<'a> Iterator for RevisionQueryIter<'a> {
    type Item = &'a RevisionRecord;

    fn next(&mut self) -> Option<Self::Item> {
        let mut next: Option<&RevisionRecord> = None;
        for record in self.store.records[..self.store.length]
            .iter()
            .filter_map(|record| record.as_ref())
        {
            let key = (record.created_at, record.id);
            if self.cursor.is_some_and(|cursor| key <= cursor)
                || !self.filter.matches(record)
                || self
                    .policy
                    .zip(self.viewer)
                    .is_some_and(|(policy, viewer)| !policy.can_read(viewer, record))
            {
                continue;
            }
            if next.is_none_or(|current| key < (current.created_at, current.id)) {
                next = Some(record);
            }
        }
        if let Some(record) = next {
            self.cursor = Some((record.created_at, record.id));
        }
        next
    }
}

pub trait RevisionReadStore {
    type QueryIter<'a>: Iterator<Item = &'a RevisionRecord>
    where
        Self: 'a;

    /// The viewer and policy must be supplied by a trusted service boundary;
    /// they are not an OS capability check on their own.
    fn get_revision_visible(
        &self,
        id: RevisionId,
        viewer: Actor,
        policy: &dyn RevisionAccessPolicy,
    ) -> Option<&RevisionRecord>;

    fn query_visible<'a>(
        &'a self,
        filter: RevisionQuery,
        viewer: Actor,
        policy: &'a dyn RevisionAccessPolicy,
    ) -> Self::QueryIter<'a>;
}

/// Mutation contract for durable semantic revision indexes. Snapshot bytes
/// remain owned by the referenced version backend.
pub trait RevisionWriteStore: RevisionReadStore {
    fn can_append_revision(&self) -> bool;

    fn append_revision(&mut self, draft: RevisionDraft) -> Result<RevisionId, RevisionError>;
}

impl RevisionReadStore for RevisionStore {
    type QueryIter<'a>
        = RevisionQueryIter<'a>
    where
        Self: 'a;

    fn get_revision_visible(
        &self,
        id: RevisionId,
        viewer: Actor,
        policy: &dyn RevisionAccessPolicy,
    ) -> Option<&RevisionRecord> {
        RevisionStore::get_visible(self, id, viewer, policy)
    }

    fn query_visible<'a>(
        &'a self,
        filter: RevisionQuery,
        viewer: Actor,
        policy: &'a dyn RevisionAccessPolicy,
    ) -> Self::QueryIter<'a> {
        RevisionStore::query_visible(self, filter, viewer, policy)
    }
}

impl RevisionWriteStore for RevisionStore {
    fn can_append_revision(&self) -> bool {
        self.length < MAX_REVISIONS && self.next_id != u64::MAX
    }

    fn append_revision(&mut self, draft: RevisionDraft) -> Result<RevisionId, RevisionError> {
        RevisionStore::append(self, draft)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffSummary {
    Unchanged,
    Changed {
        current_bytes: u32,
        target_bytes: u32,
    },
    MissingCurrent {
        target_bytes: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffError {
    Unsupported,
    MissingRevision,
    PermissionDenied,
    BackendFailure,
}

pub trait DiffProvider {
    fn compare(
        &self,
        backend_ref: SnapshotBackendRef,
        object: ObjectId,
        current_revision: Option<RevisionId>,
        target_revision: RevisionId,
    ) -> Result<DiffSummary, DiffError>;
}

pub trait DiffAccessPolicy {
    fn can_compare(&self, viewer: Actor, object: ObjectId) -> bool;
}

pub fn compare_with_policy(
    provider: &dyn DiffProvider,
    policy: &dyn DiffAccessPolicy,
    viewer: Actor,
    backend_ref: SnapshotBackendRef,
    object: ObjectId,
    current_revision: Option<RevisionId>,
    target_revision: RevisionId,
) -> Result<DiffSummary, DiffError> {
    if !policy.can_compare(viewer, object) {
        return Err(DiffError::PermissionDenied);
    }
    provider.compare(backend_ref, object, current_revision, target_revision)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CheckpointQuery {
    time_range: Option<crate::activity::ActivityTimeRange>,
    workspace: Option<WorkspaceId>,
    object: Option<ObjectId>,
    transaction: Option<TransactionId>,
    pinned_only: bool,
}

impl CheckpointQuery {
    pub const fn time_range(mut self, range: crate::activity::ActivityTimeRange) -> Self {
        self.time_range = Some(range);
        self
    }

    pub const fn workspace(mut self, workspace: WorkspaceId) -> Self {
        self.workspace = Some(workspace);
        self
    }

    pub const fn object(mut self, object: ObjectId) -> Self {
        self.object = Some(object);
        self
    }

    pub const fn transaction(mut self, transaction: TransactionId) -> Self {
        self.transaction = Some(transaction);
        self
    }

    pub const fn pinned_only(mut self) -> Self {
        self.pinned_only = true;
        self
    }

    pub fn matches(self, record: &CheckpointRecord) -> bool {
        if self.time_range.is_some_and(|range| {
            record.created_at < range.start_inclusive()
                || record.created_at >= range.end_exclusive()
        }) {
            return false;
        }
        self.workspace
            .is_none_or(|workspace| record.context.workspace_id == Some(workspace))
            && self
                .object
                .is_none_or(|object| record.object(object).is_some())
            && self
                .transaction
                .is_none_or(|transaction| record.transaction_id == Some(transaction))
            && (!self.pinned_only || record.pinned)
            && record.validity == CheckpointValidity::Available
    }
}

pub struct CheckpointQueryIter<'a> {
    store: &'a CheckpointStore,
    filter: CheckpointQuery,
    viewer: Option<Actor>,
    policy: Option<&'a dyn CheckpointAccessPolicy>,
    cursor: Option<(Timestamp, CheckpointId)>,
}

pub trait CheckpointAccessPolicy {
    fn can_read(&self, viewer: Actor, checkpoint: &CheckpointRecord) -> bool;
}

impl<'a> Iterator for CheckpointQueryIter<'a> {
    type Item = &'a CheckpointRecord;

    fn next(&mut self) -> Option<Self::Item> {
        let mut next: Option<&CheckpointRecord> = None;
        for record in self
            .store
            .records
            .iter()
            .filter_map(|record| record.as_ref())
        {
            let key = (record.created_at, record.id);
            if self.cursor.is_some_and(|cursor| key <= cursor)
                || !self.filter.matches(record)
                || self
                    .policy
                    .zip(self.viewer)
                    .is_some_and(|(policy, viewer)| !policy.can_read(viewer, record))
            {
                continue;
            }
            if next.is_none_or(|current| key < (current.created_at, current.id)) {
                next = Some(record);
            }
        }
        if let Some(record) = next {
            self.cursor = Some((record.created_at, record.id));
        }
        next
    }
}

/// Read contract for target or durable checkpoint stores. Checkpoint records
/// still contain only version references; snapshot bytes remain in a backend.
/// Providers must validate that the referenced snapshot is currently available
/// before returning a record, so callers cannot turn an unavailable checkpoint
/// into an eligible restore by changing a copied record. Viewer identity and
/// access policy come from a trusted service boundary.
pub trait CheckpointReadStore {
    type QueryIter<'a>: Iterator<Item = &'a CheckpointRecord>
    where
        Self: 'a;

    fn get_checkpoint_visible(
        &self,
        id: CheckpointId,
        viewer: Actor,
        policy: &dyn CheckpointAccessPolicy,
    ) -> Option<&CheckpointRecord>;

    fn query_visible<'a>(
        &'a self,
        filter: CheckpointQuery,
        viewer: Actor,
        policy: &'a dyn CheckpointAccessPolicy,
    ) -> Self::QueryIter<'a>;
}

/// Mutation contract kept separate from the record reader so providers can
/// persist creates and authorized pin state without changing the UI. Backend
/// validity is maintained inside the trusted provider, not by app callers.
pub trait CheckpointWriteStore: CheckpointReadStore {
    fn can_create_checkpoint(&self) -> bool;

    fn create_checkpoint(
        &mut self,
        draft: CheckpointDraft,
        activity: &mut dyn ActivitySink,
    ) -> Result<(CheckpointId, EventId), CheckpointError>;

    fn set_checkpoint_pin(
        &mut self,
        request: CheckpointPinRequest,
        policy: &dyn CheckpointMutationPolicy,
        activity: &mut dyn ActivitySink,
    ) -> Result<CheckpointPinChange, CheckpointError>;
}

impl CheckpointReadStore for CheckpointStore {
    type QueryIter<'a>
        = CheckpointQueryIter<'a>
    where
        Self: 'a;

    fn get_checkpoint_visible(
        &self,
        id: CheckpointId,
        viewer: Actor,
        policy: &dyn CheckpointAccessPolicy,
    ) -> Option<&CheckpointRecord> {
        CheckpointStore::get_visible(self, id, viewer, policy)
    }

    fn query_visible<'a>(
        &'a self,
        filter: CheckpointQuery,
        viewer: Actor,
        policy: &'a dyn CheckpointAccessPolicy,
    ) -> Self::QueryIter<'a> {
        CheckpointStore::query_visible(self, filter, viewer, policy)
    }
}

impl CheckpointWriteStore for CheckpointStore {
    fn can_create_checkpoint(&self) -> bool {
        CheckpointStore::can_create(self)
    }

    fn create_checkpoint(
        &mut self,
        draft: CheckpointDraft,
        activity: &mut dyn ActivitySink,
    ) -> Result<(CheckpointId, EventId), CheckpointError> {
        CheckpointStore::create(self, draft, activity)
    }

    fn set_checkpoint_pin(
        &mut self,
        request: CheckpointPinRequest,
        policy: &dyn CheckpointMutationPolicy,
        activity: &mut dyn ActivitySink,
    ) -> Result<CheckpointPinChange, CheckpointError> {
        CheckpointStore::set_pinned(self, request, policy, activity)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CurrentObjectRevision {
    object_id: ObjectId,
    revision_id: RevisionId,
}

impl CurrentObjectRevision {
    pub const fn new(object_id: ObjectId, revision_id: RevisionId) -> Self {
        Self {
            object_id,
            revision_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreMode {
    InPlace,
    AsCopy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestorePlanId(pub u64);

/// Input envelope for creating a restore preview; validation occurs before recording.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestorePlanRequest<'a> {
    pub id: RestorePlanId,
    pub checkpoint: &'a CheckpointRecord,
    pub actor: Actor,
    pub provenance: Provenance,
    pub context: ActivityContext,
    pub created_at: Timestamp,
    pub mode: RestoreMode,
    pub selected_objects: &'a [ObjectId],
    pub current: &'a [CurrentObjectRevision],
    pub correlation: CorrelationId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestoreItem {
    object_id: ObjectId,
    current_revision: Option<RevisionId>,
    target_revision: RevisionId,
}

impl RestoreItem {
    pub const fn object_id(self) -> ObjectId {
        self.object_id
    }

    pub const fn current_revision(self) -> Option<RevisionId> {
        self.current_revision
    }

    pub const fn target_revision(self) -> RevisionId {
        self.target_revision
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct RestorePlan {
    id: RestorePlanId,
    checkpoint_id: CheckpointId,
    backend_ref: SnapshotBackendRef,
    checkpoint_scope: CheckpointScope,
    checkpoint_transaction_id: Option<TransactionId>,
    mode: RestoreMode,
    items: [Option<RestoreItem>; MAX_RESTORE_ITEMS],
    item_count: u8,
    actor: Actor,
    provenance: Provenance,
    context: ActivityContext,
    created_at: Timestamp,
    correlation: CorrelationId,
    plan_event_id: EventId,
}

impl RestorePlan {
    pub const fn id(&self) -> RestorePlanId {
        self.id
    }

    pub const fn checkpoint_id(&self) -> CheckpointId {
        self.checkpoint_id
    }

    pub const fn backend_ref(&self) -> SnapshotBackendRef {
        self.backend_ref
    }

    pub const fn checkpoint_scope(&self) -> CheckpointScope {
        self.checkpoint_scope
    }

    pub const fn mode(&self) -> RestoreMode {
        self.mode
    }

    pub const fn actor(&self) -> Actor {
        self.actor
    }

    pub const fn context(&self) -> ActivityContext {
        self.context
    }

    pub const fn created_at(&self) -> Timestamp {
        self.created_at
    }

    pub const fn correlation(&self) -> CorrelationId {
        self.correlation
    }

    pub const fn plan_event_id(&self) -> EventId {
        self.plan_event_id
    }

    pub const fn item_count(&self) -> usize {
        self.item_count as usize
    }

    pub fn items(&self) -> impl Iterator<Item = RestoreItem> + '_ {
        self.items[..self.item_count as usize]
            .iter()
            .filter_map(|item| *item)
    }

    /// A UI must explicitly acknowledge that external effects are not reversed
    /// before it can produce the confirmation token consumed by the executor.
    pub fn confirm(
        self,
        confirmed_by: Actor,
        acknowledged_external_effects: bool,
    ) -> Result<ConfirmedRestorePlan, RestoreError> {
        if confirmed_by.kind() != crate::activity::ActorKind::User {
            return Err(RestoreError::HumanConfirmationRequired);
        }
        if !acknowledged_external_effects {
            return Err(RestoreError::ExternalEffectsNotAcknowledged);
        }
        Ok(ConfirmedRestorePlan {
            plan: self,
            confirmed_by,
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct ConfirmedRestorePlan {
    plan: RestorePlan,
    confirmed_by: Actor,
}

impl ConfirmedRestorePlan {
    pub const fn plan(&self) -> &RestorePlan {
        &self.plan
    }

    pub const fn confirmed_by(&self) -> Actor {
        self.confirmed_by
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreError {
    Activity(ActivityError),
    CheckpointUnavailable,
    EmptySelection,
    TooManyItems,
    ObjectNotInCheckpoint,
    DuplicatePlanObject,
    Capacity,
    HumanConfirmationRequired,
    ExternalEffectsNotAcknowledged,
}

/// Build and record a restore preview. No object state changes in this step.
pub fn prepare_restore_plan(
    request: RestorePlanRequest<'_>,
    activity: &mut dyn ActivitySink,
) -> Result<RestorePlan, RestoreError> {
    let RestorePlanRequest {
        id,
        checkpoint,
        actor,
        provenance,
        context,
        created_at,
        mode,
        selected_objects,
        current,
        correlation,
    } = request;
    if checkpoint.validity != CheckpointValidity::Available || checkpoint.backend_ref.0 == 0 {
        return Err(RestoreError::CheckpointUnavailable);
    }
    if selected_objects.is_empty() {
        return Err(RestoreError::EmptySelection);
    }
    if selected_objects.len() > MAX_RESTORE_ITEMS {
        return Err(RestoreError::TooManyItems);
    }
    if mode == RestoreMode::AsCopy && selected_objects.len() > crate::activity::MAX_ACTIVITY_OBJECTS
    {
        return Err(RestoreError::TooManyItems);
    }
    if !activity.can_append() {
        return Err(RestoreError::Capacity);
    }
    let mut items = [None; MAX_RESTORE_ITEMS];
    for (index, object_id) in selected_objects.iter().copied().enumerate() {
        if selected_objects[..index].contains(&object_id) {
            return Err(RestoreError::DuplicatePlanObject);
        }
        let checkpoint_object = checkpoint
            .object(object_id)
            .ok_or(RestoreError::ObjectNotInCheckpoint)?;
        let current_revision = current
            .iter()
            .find(|current| current.object_id == object_id)
            .map(|current| current.revision_id);
        items[index] = Some(RestoreItem {
            object_id,
            current_revision,
            target_revision: checkpoint_object.revision_id,
        });
    }
    let mut event = ActivityDraft::new(created_at, actor, context, ActionKind::RestorePlanned)
        .with_result(EventResult::Succeeded)
        .with_provenance(provenance)
        .with_checkpoint_before(checkpoint.id)
        .with_correlation(correlation)
        .with_metadata(
            crate::activity::MetadataKey::ItemCount,
            crate::activity::MetadataValue::Count(selected_objects.len() as u32),
            crate::activity::PrivacyClass::PublicMetadata,
        )
        .map_err(RestoreError::Activity)?;
    event = event
        .with_metadata(
            crate::activity::MetadataKey::RestoreMode,
            crate::activity::MetadataValue::Code(match mode {
                RestoreMode::InPlace => 1,
                RestoreMode::AsCopy => 2,
            }),
            crate::activity::PrivacyClass::PublicMetadata,
        )
        .map_err(RestoreError::Activity)?;
    let event = event
        .validate_for_append()
        .map_err(RestoreError::Activity)?;
    let plan_event_id = activity.append(event).map_err(RestoreError::Activity)?;
    Ok(RestorePlan {
        id,
        checkpoint_id: checkpoint.id,
        backend_ref: checkpoint.backend_ref,
        checkpoint_scope: checkpoint.scope,
        checkpoint_transaction_id: checkpoint.transaction_id,
        mode,
        items,
        item_count: selected_objects.len() as u8,
        actor,
        provenance,
        context,
        created_at,
        correlation,
        plan_event_id,
    })
}

pub trait RestorePolicy {
    fn authorize(&self, actor: Actor, plan: &RestorePlan) -> Result<(), FailureCode>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestoreBackendResult {
    succeeded: u8,
    failed: u8,
    failure: Option<FailureCode>,
    created_objects: [Option<ObjectId>; MAX_RESTORE_ITEMS],
    created_object_count: u8,
}

impl RestoreBackendResult {
    /// Report an in-place restore. Restore-as-copy backends must use
    /// `completed_copies` so each newly allocated ObjectId is returned.
    pub const fn completed(items: u8) -> Self {
        Self {
            succeeded: items,
            failed: 0,
            failure: None,
            created_objects: [None; MAX_RESTORE_ITEMS],
            created_object_count: 0,
        }
    }

    pub const fn failed(items: u8, failure: FailureCode) -> Self {
        Self {
            succeeded: 0,
            failed: items,
            failure: Some(failure),
            created_objects: [None; MAX_RESTORE_ITEMS],
            created_object_count: 0,
        }
    }

    pub const fn partial(succeeded: u8, failed: u8, failure: FailureCode) -> Self {
        Self {
            succeeded,
            failed,
            failure: Some(failure),
            created_objects: [None; MAX_RESTORE_ITEMS],
            created_object_count: 0,
        }
    }

    /// Construct a successful restore-as-copy result. Each generated object
    /// reference is returned to the caller and recorded in Activity.
    pub fn completed_copies(objects: &[ObjectId]) -> Result<Self, FailureCode> {
        if objects.len() > MAX_RESTORE_ITEMS {
            return Err(FailureCode::Capacity);
        }
        let mut created_objects = [None; MAX_RESTORE_ITEMS];
        for (slot, object) in created_objects.iter_mut().zip(objects.iter().copied()) {
            *slot = Some(object);
        }
        Ok(Self {
            succeeded: objects.len() as u8,
            failed: 0,
            failure: None,
            created_objects,
            created_object_count: objects.len() as u8,
        })
    }

    /// Construct a partial restore-as-copy result. `objects` must contain one
    /// generated reference for each successfully created copy.
    pub fn partial_copies(
        objects: &[ObjectId],
        failed: u8,
        failure: FailureCode,
    ) -> Result<Self, FailureCode> {
        if objects.len() > MAX_RESTORE_ITEMS
            || objects.len().saturating_add(failed as usize) > MAX_RESTORE_ITEMS
        {
            return Err(FailureCode::Capacity);
        }
        let mut created_objects = [None; MAX_RESTORE_ITEMS];
        for (slot, object) in created_objects.iter_mut().zip(objects.iter().copied()) {
            *slot = Some(object);
        }
        Ok(Self {
            succeeded: objects.len() as u8,
            failed,
            failure: Some(failure),
            created_objects,
            created_object_count: objects.len() as u8,
        })
    }

    pub const fn succeeded(self) -> u8 {
        self.succeeded
    }

    pub const fn failed_items(self) -> u8 {
        self.failed
    }

    pub const fn failure(self) -> Option<FailureCode> {
        self.failure
    }

    pub fn created_objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.created_objects[..self.created_object_count as usize]
            .iter()
            .filter_map(|object| *object)
    }

    pub const fn event_result(self, expected_items: u8) -> EventResult {
        if self.succeeded.saturating_add(self.failed) != expected_items {
            EventResult::Failed(FailureCode::BackendFailure)
        } else if self.failed == 0 {
            EventResult::Succeeded
        } else if self.succeeded == 0 {
            EventResult::Failed(match self.failure {
                Some(code) => code,
                None => FailureCode::BackendFailure,
            })
        } else {
            EventResult::Partial {
                succeeded: self.succeeded,
                failed: self.failed,
            }
        }
    }
}

pub trait RestoreBackend {
    fn kind(&self) -> RestoreBackendKind;

    /// Preserve the current states named by the in-place plan before mutation.
    /// The returned snapshot is recorded as a recovery checkpoint before
    /// `execute` is called. Backends must validate the expected revisions here.
    fn capture_before_restore(
        &mut self,
        plan: &RestorePlan,
    ) -> Result<SnapshotBackendRef, FailureCode>;

    /// Implementations must validate expected revisions and the referenced
    /// checkpoint before mutating. A backend may report partial completion.
    fn execute(&mut self, plan: &RestorePlan) -> RestoreBackendResult;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreBackendKind {
    NagiTarget,
    HostInMemorySandbox,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreBackendAvailability {
    NagiTarget,
    HostInMemorySandbox,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestoreOutcome {
    event_id: EventId,
    result: EventResult,
    backend: RestoreBackendKind,
    backend_executed: bool,
    created_objects: [Option<ObjectId>; MAX_RESTORE_ITEMS],
    created_object_count: u8,
    recovery_checkpoint: Option<CheckpointId>,
}

impl RestoreOutcome {
    pub const fn event_id(self) -> EventId {
        self.event_id
    }

    pub const fn result(self) -> EventResult {
        self.result
    }

    pub const fn backend(self) -> RestoreBackendKind {
        self.backend
    }

    pub const fn backend_executed(self) -> bool {
        self.backend_executed
    }

    pub fn created_objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.created_objects[..self.created_object_count as usize]
            .iter()
            .filter_map(|object| *object)
    }

    pub const fn recovery_checkpoint(&self) -> Option<CheckpointId> {
        self.recovery_checkpoint
    }
}

fn checkpoint_failure_code(error: CheckpointError) -> FailureCode {
    match error {
        CheckpointError::Capacity | CheckpointError::Activity(ActivityError::Capacity) => {
            FailureCode::Capacity
        }
        CheckpointError::PermissionDenied => FailureCode::PermissionDenied,
        CheckpointError::NotFound => FailureCode::MissingCheckpoint,
        CheckpointError::Activity(_) => FailureCode::BackendFailure,
        _ => FailureCode::Validation,
    }
}

fn create_recovery_checkpoint<C: CheckpointWriteStore>(
    plan: &RestorePlan,
    occurred_at: Timestamp,
    backend_ref: SnapshotBackendRef,
    checkpoints: &mut C,
    activity: &mut dyn ActivitySink,
) -> Result<CheckpointId, FailureCode> {
    let mut draft = CheckpointDraft::new(
        occurred_at,
        plan.actor,
        plan.context,
        plan.checkpoint_scope,
        CheckpointOrigin::System,
        CheckpointReason::AutomaticHistory,
        backend_ref,
    )
    .with_provenance(plan.provenance);
    if let Some(transaction) = plan.checkpoint_transaction_id {
        draft = draft.with_transaction(transaction);
    }
    for item in plan.items() {
        let revision = item.current_revision.ok_or(FailureCode::MissingObject)?;
        draft = draft
            .with_object(CheckpointObject::new(item.object_id, revision))
            .map_err(checkpoint_failure_code)?;
    }
    checkpoints
        .create_checkpoint(draft, activity)
        .map(|(checkpoint, _)| checkpoint)
        .map_err(checkpoint_failure_code)
}

/// Execute only a separately reviewed/confirmed plan through a capability
/// policy and an explicit backend. In-place execution first captures and
/// records a recovery checkpoint, then appends the result to Activity.
pub fn execute_restore<C: CheckpointWriteStore>(
    confirmation: ConfirmedRestorePlan,
    occurred_at: Timestamp,
    policy: &dyn RestorePolicy,
    checkpoints: &mut C,
    backend: &mut dyn RestoreBackend,
    activity: &mut dyn ActivitySink,
) -> Result<RestoreOutcome, RestoreError> {
    let plan = confirmation.plan;
    let backend_kind = backend.kind();
    if !activity.can_append() {
        return Err(RestoreError::Capacity);
    }
    let mut recovery_checkpoint = None;
    let (backend_result, backend_executed) = match policy
        .authorize(confirmation.confirmed_by, &plan)
    {
        Err(failure) => (
            RestoreBackendResult::failed(plan.item_count, failure),
            false,
        ),
        Ok(()) if plan.mode == RestoreMode::AsCopy => (backend.execute(&plan), true),
        Ok(()) if !activity.can_append_events(2) || !checkpoints.can_create_checkpoint() => (
            RestoreBackendResult::failed(plan.item_count, FailureCode::Capacity),
            false,
        ),
        Ok(()) => match backend.capture_before_restore(&plan) {
            Err(failure) => (
                RestoreBackendResult::failed(plan.item_count, failure),
                false,
            ),
            Ok(backend_ref) => match create_recovery_checkpoint(
                &plan,
                occurred_at,
                backend_ref,
                checkpoints,
                activity,
            ) {
                Err(failure) => (
                    RestoreBackendResult::failed(plan.item_count, failure),
                    false,
                ),
                Ok(checkpoint) => {
                    recovery_checkpoint = Some(checkpoint);
                    if !activity.can_append() {
                        (
                            RestoreBackendResult::failed(plan.item_count, FailureCode::Capacity),
                            false,
                        )
                    } else {
                        (backend.execute(&plan), true)
                    }
                }
            },
        },
    };
    let refs_valid = match plan.mode {
        RestoreMode::InPlace => backend_result.created_object_count == 0,
        RestoreMode::AsCopy => {
            backend_result.created_object_count == backend_result.succeeded
                && backend_result.created_object_count
                    <= crate::activity::MAX_ACTIVITY_OBJECTS as u8
                && backend_result
                    .created_objects()
                    .enumerate()
                    .all(|(index, object)| {
                        backend_result
                            .created_objects()
                            .take(index)
                            .all(|previous| previous != object)
                    })
                && plan.items().all(|item| {
                    backend_result
                        .created_objects()
                        .all(|object| object != item.object_id)
                })
        }
    };
    let backend_result = if refs_valid
        && backend_result
            .succeeded
            .saturating_add(backend_result.failed)
            == plan.item_count
    {
        backend_result
    } else {
        // Do not record or return copy IDs from an inconsistent backend report.
        RestoreBackendResult::failed(plan.item_count, FailureCode::BackendFailure)
    };
    let result = backend_result.event_result(plan.item_count);
    let action = if result == EventResult::Succeeded {
        ActionKind::RestoreApplied
    } else {
        ActionKind::RestoreFailed
    };
    let failure = backend_result
        .failure
        .unwrap_or(FailureCode::BackendFailure);
    let mut event = ActivityDraft::new(occurred_at, plan.actor, plan.context, action)
        .with_provenance(plan.provenance)
        .with_correlation(plan.correlation)
        .with_parent(CausalParent(plan.plan_event_id))
        .with_result(result)
        .with_metadata(
            crate::activity::MetadataKey::ConfirmedByActor,
            crate::activity::MetadataValue::ActorReference(confirmation.confirmed_by.id()),
            crate::activity::PrivacyClass::PublicMetadata,
        )
        .map_err(RestoreError::Activity)?;
    if let Some(recovery) = recovery_checkpoint {
        event = event.with_checkpoint_before(recovery);
        if result == EventResult::Succeeded {
            event = event.with_checkpoint_after(plan.checkpoint_id);
        }
    } else if plan.mode == RestoreMode::AsCopy && result == EventResult::Succeeded {
        event = event.with_checkpoint_after(plan.checkpoint_id);
    }
    match plan.mode {
        RestoreMode::InPlace => {
            let target_limit = if result == EventResult::Succeeded {
                MAX_RESTORE_ITEMS
            } else {
                crate::activity::MAX_ACTIVITY_OBJECTS
            };
            for item in plan.items().take(target_limit) {
                event = event
                    .with_target(item.object_id)
                    .map_err(RestoreError::Activity)?;
            }
        }
        RestoreMode::AsCopy => {
            for item in plan.items().take(crate::activity::MAX_ACTIVITY_OBJECTS) {
                event = event
                    .with_source(item.object_id)
                    .map_err(RestoreError::Activity)?;
            }
            for object in backend_result.created_objects() {
                event = event.with_target(object).map_err(RestoreError::Activity)?;
            }
        }
    }
    if result != EventResult::Succeeded {
        event = event
            .with_metadata(
                crate::activity::MetadataKey::FailureCode,
                crate::activity::MetadataValue::Code(failure_code_number(failure)),
                crate::activity::PrivacyClass::PublicMetadata,
            )
            .map_err(RestoreError::Activity)?;
        event = event
            .with_metadata(
                crate::activity::MetadataKey::RestoreMode,
                crate::activity::MetadataValue::Code(match plan.mode {
                    RestoreMode::InPlace => 1,
                    RestoreMode::AsCopy => 2,
                }),
                crate::activity::PrivacyClass::PublicMetadata,
            )
            .map_err(RestoreError::Activity)?;
    }
    let event = event
        .validate_for_append()
        .map_err(RestoreError::Activity)?;
    let event_id = activity.append(event).map_err(RestoreError::Activity)?;
    Ok(RestoreOutcome {
        event_id,
        result,
        backend: backend_kind,
        backend_executed,
        created_objects: backend_result.created_objects,
        created_object_count: backend_result.created_object_count,
        recovery_checkpoint,
    })
}

const fn failure_code_number(failure: FailureCode) -> u32 {
    match failure {
        FailureCode::PermissionDenied => 1,
        FailureCode::StaleState => 2,
        FailureCode::MissingObject => 3,
        FailureCode::MissingCheckpoint => 4,
        FailureCode::Unsupported => 5,
        FailureCode::BackendFailure => 6,
        FailureCode::Capacity => 7,
        FailureCode::Validation => 8,
        FailureCode::Other(code) => code as u32,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    Capacity,
    MissingObject,
    RevisionMismatch,
    SnapshotTooLarge,
    MissingSnapshot,
}

pub trait SnapshotBackend {
    fn capture(
        &mut self,
        scope: CheckpointScope,
        objects: &[CheckpointObject],
    ) -> Result<SnapshotBackendRef, SnapshotError>;
}

pub fn render_restore_plan(
    plan: &RestorePlan,
    locale: crate::activity::UserLocale,
    backend: RestoreBackendAvailability,
    output: &mut [u8],
) -> Result<usize, crate::activity::RenderError> {
    let header: &[u8] = match (locale, plan.mode) {
        (crate::activity::UserLocale::EnUs, RestoreMode::InPlace) => b"Restore preview",
        (crate::activity::UserLocale::EnUs, RestoreMode::AsCopy) => b"Restore as copy preview",
        (crate::activity::UserLocale::JaJp, RestoreMode::InPlace) => "復元プレビュー".as_bytes(),
        (crate::activity::UserLocale::JaJp, RestoreMode::AsCopy) => {
            "コピーとして復元するプレビュー".as_bytes()
        }
    };
    let backend_label: &[u8] = match (locale, backend) {
        (crate::activity::UserLocale::EnUs, RestoreBackendAvailability::NagiTarget) => {
            b"Backend: Nagi target adapter available; capability validation still applies."
        }
        (crate::activity::UserLocale::EnUs, RestoreBackendAvailability::HostInMemorySandbox) => {
            b"Backend: host in-memory sandbox; this is not Nagi target restore."
        }
        (crate::activity::UserLocale::EnUs, RestoreBackendAvailability::Unavailable) => {
            b"Preview only: Nagi target restore backend unavailable."
        }
        (crate::activity::UserLocale::JaJp, RestoreBackendAvailability::NagiTarget) => {
            "バックエンド: Nagi実機adapterが利用可能です。権限検証が必要です。".as_bytes()
        }
        (crate::activity::UserLocale::JaJp, RestoreBackendAvailability::HostInMemorySandbox) => {
            "バックエンド: host in-memory sandbox。Nagi実機の復元ではありません。".as_bytes()
        }
        (crate::activity::UserLocale::JaJp, RestoreBackendAvailability::Unavailable) => {
            "プレビューのみ: Nagi実機の復元バックエンドは未対応です。".as_bytes()
        }
    };
    let affected_label: &[u8] = match locale {
        crate::activity::UserLocale::EnUs => b"Affected objects: ",
        crate::activity::UserLocale::JaJp => "対象オブジェクト数: ".as_bytes(),
    };
    let mut offset = 0;
    offset = append_text(output, offset, header)?;
    offset = append_text(output, offset, b"\n")?;
    offset = match locale {
        crate::activity::UserLocale::EnUs => append_text(output, offset, b"Checkpoint: #")?,
        crate::activity::UserLocale::JaJp => {
            append_text(output, offset, "チェックポイント: #".as_bytes())?
        }
    };
    offset = append_decimal(output, offset, plan.checkpoint_id.0)?;
    offset = append_text(output, offset, b"\n")?;
    let (scope_label_en, scope_label_ja): (&[u8], &[u8]) = match plan.checkpoint_scope {
        CheckpointScope::Document => (b"Document", "ドキュメント".as_bytes()),
        CheckpointScope::Workspace => (b"Workspace", "ワークスペース".as_bytes()),
        CheckpointScope::Transaction => (b"Transaction", "トランザクション".as_bytes()),
        CheckpointScope::System => (b"System", "システム".as_bytes()),
    };
    offset = match locale {
        crate::activity::UserLocale::EnUs => append_text(output, offset, b"Scope: ")?,
        crate::activity::UserLocale::JaJp => append_text(output, offset, "範囲: ".as_bytes())?,
    };
    offset = append_text(
        output,
        offset,
        match locale {
            crate::activity::UserLocale::EnUs => scope_label_en,
            crate::activity::UserLocale::JaJp => scope_label_ja,
        },
    )?;
    offset = append_text(output, offset, b"\n")?;
    offset = match locale {
        crate::activity::UserLocale::EnUs => append_text(output, offset, b"Requested by: ")?,
        crate::activity::UserLocale::JaJp => {
            append_text(output, offset, "復元を依頼した実行者: ".as_bytes())?
        }
    };
    offset += crate::activity::render_actor(plan.actor, locale, &mut output[offset..])?;
    offset = append_text(output, offset, b" #")?;
    offset = append_decimal(output, offset, plan.actor.id().0)?;
    offset = append_text(output, offset, b"\n")?;
    if let Some(transaction) = plan.checkpoint_transaction_id {
        offset = match locale {
            crate::activity::UserLocale::EnUs => append_text(output, offset, b"Transaction: #")?,
            crate::activity::UserLocale::JaJp => {
                append_text(output, offset, "トランザクション: #".as_bytes())?
            }
        };
        offset = append_decimal(output, offset, transaction.0)?;
        offset = append_text(output, offset, b"\n")?;
    }
    offset = append_text(output, offset, backend_label)?;
    offset = append_text(output, offset, b"\n")?;
    offset = append_text(output, offset, affected_label)?;
    offset = append_decimal(output, offset, plan.item_count as u64)?;
    offset = append_text(output, offset, b"\n")?;
    for item in plan.items() {
        offset = if plan.mode == RestoreMode::InPlace {
            match locale {
                crate::activity::UserLocale::EnUs => append_text(output, offset, b"Object #")?,
                crate::activity::UserLocale::JaJp => {
                    append_text(output, offset, "オブジェクト #".as_bytes())?
                }
            }
        } else {
            match locale {
                crate::activity::UserLocale::EnUs => {
                    append_text(output, offset, b"Copy of object #")?
                }
                crate::activity::UserLocale::JaJp => {
                    append_text(output, offset, "オブジェクト #".as_bytes())?
                }
            }
        };
        offset = append_decimal(output, offset, item.object_id.0)?;
        if plan.mode == RestoreMode::InPlace {
            offset = match locale {
                crate::activity::UserLocale::EnUs => {
                    append_text(output, offset, b": current revision ")?
                }
                crate::activity::UserLocale::JaJp => {
                    append_text(output, offset, ": 現在のrevision ".as_bytes())?
                }
            };
            offset = match item.current_revision {
                Some(revision) => append_decimal(output, offset, revision.0)?,
                None => match locale {
                    crate::activity::UserLocale::EnUs => append_text(output, offset, b"missing")?,
                    crate::activity::UserLocale::JaJp => {
                        append_text(output, offset, "存在しません".as_bytes())?
                    }
                },
            };
            offset = match locale {
                crate::activity::UserLocale::EnUs => {
                    append_text(output, offset, b" -> checkpoint revision ")?
                }
                crate::activity::UserLocale::JaJp => {
                    append_text(output, offset, " -> checkpoint revision ".as_bytes())?
                }
            };
            offset = append_decimal(output, offset, item.target_revision.0)?;
        } else {
            offset = match locale {
                crate::activity::UserLocale::EnUs => {
                    append_text(output, offset, b" from checkpoint revision ")?
                }
                crate::activity::UserLocale::JaJp => {
                    append_text(output, offset, " のコピー（checkpoint revision ".as_bytes())?
                }
            };
            offset = append_decimal(output, offset, item.target_revision.0)?;
            if locale == crate::activity::UserLocale::JaJp {
                offset = append_text(output, offset, "）".as_bytes())?;
            }
        }
        offset = append_text(output, offset, b"\n")?;
    }
    if plan.mode == RestoreMode::InPlace {
        offset = match locale {
            crate::activity::UserLocale::EnUs => append_text(
                output,
                offset,
                b"A recovery checkpoint is saved before applying this restore.\n",
            )?,
            crate::activity::UserLocale::JaJp => append_text(
                output,
                offset,
                "適用前に現在の状態を復旧用checkpointとして保存します。\n".as_bytes(),
            )?,
        };
    }
    offset = match locale {
        crate::activity::UserLocale::EnUs => append_text(
            output,
            offset,
            b"Confirmation required before execution.\nExternal effects are not reversed.",
        )?,
        crate::activity::UserLocale::JaJp => append_text(
            output,
            offset,
            "実行前に確認が必要です。\n外部への副作用は取り消されません。".as_bytes(),
        )?,
    };
    Ok(offset)
}

fn append_text(
    output: &mut [u8],
    offset: usize,
    text: &[u8],
) -> Result<usize, crate::activity::RenderError> {
    if output.len().saturating_sub(offset) < text.len() {
        return Err(crate::activity::RenderError::BufferTooSmall);
    }
    output[offset..offset + text.len()].copy_from_slice(text);
    Ok(offset + text.len())
}

fn append_decimal(
    output: &mut [u8],
    offset: usize,
    mut value: u64,
) -> Result<usize, crate::activity::RenderError> {
    let mut reverse = [0u8; 20];
    let mut length = 0;
    loop {
        reverse[length] = b'0' + (value % 10) as u8;
        length += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if output.len().saturating_sub(offset) < length {
        return Err(crate::activity::RenderError::BufferTooSmall);
    }
    for index in 0..length {
        output[offset + index] = reverse[length - index - 1];
    }
    Ok(offset + length)
}

pub fn render_checkpoint_marker(
    checkpoint: &CheckpointRecord,
    locale: crate::activity::UserLocale,
    output: &mut [u8],
) -> Result<usize, crate::activity::RenderError> {
    let text: &[u8] = match locale {
        crate::activity::UserLocale::EnUs => {
            if checkpoint.pinned {
                b"Pinned checkpoint"
            } else {
                b"Checkpoint"
            }
        }
        crate::activity::UserLocale::JaJp => {
            if checkpoint.pinned {
                "固定したチェックポイント".as_bytes()
            } else {
                "チェックポイント".as_bytes()
            }
        }
    };
    if output.len() < text.len() {
        return Err(crate::activity::RenderError::BufferTooSmall);
    }
    output[..text.len()].copy_from_slice(text);
    Ok(text.len())
}

#[cfg(any(test, feature = "sandbox"))]
pub mod sandbox {
    use super::*;
    use crate::MAX_SNAPSHOT_BYTES;

    pub const MAX_SANDBOX_OBJECTS: usize = 16;
    pub const MAX_SANDBOX_SNAPSHOTS: usize = 16;

    fn partial_result(
        mode: RestoreMode,
        succeeded: u8,
        failed: u8,
        failure: FailureCode,
        copies: &[Option<ObjectId>; MAX_RESTORE_ITEMS],
    ) -> RestoreBackendResult {
        if mode == RestoreMode::AsCopy {
            let copy_ids: [ObjectId; MAX_RESTORE_ITEMS] =
                core::array::from_fn(|index| copies[index].unwrap_or(ObjectId(0)));
            RestoreBackendResult::partial_copies(&copy_ids[..succeeded as usize], failed, failure)
                .unwrap_or_else(|capacity| {
                    RestoreBackendResult::failed(succeeded + failed, capacity)
                })
        } else {
            RestoreBackendResult::partial(succeeded, failed, failure)
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct SandboxObject {
        object_id: ObjectId,
        revision_id: RevisionId,
        bytes: [u8; MAX_SNAPSHOT_BYTES],
        length: usize,
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct SandboxSnapshot {
        reference: SnapshotBackendRef,
        scope: CheckpointScope,
        objects: [Option<SandboxObject>; MAX_CHECKPOINT_OBJECTS],
        length: u8,
    }

    /// Explicit host/test backend. It is not a Nagi target snapshot backend.
    pub struct InMemoryRestoreSandbox {
        objects: [Option<SandboxObject>; MAX_SANDBOX_OBJECTS],
        snapshots: [Option<SandboxSnapshot>; MAX_SANDBOX_SNAPSHOTS],
        next_snapshot: u64,
        next_copy_object: u64,
        fail_after: Option<u8>,
    }

    impl InMemoryRestoreSandbox {
        pub const fn new() -> Self {
            Self {
                objects: [None; MAX_SANDBOX_OBJECTS],
                snapshots: [None; MAX_SANDBOX_SNAPSHOTS],
                next_snapshot: 1,
                next_copy_object: 1 << 63,
                fail_after: None,
            }
        }

        pub fn register_object(
            &mut self,
            object_id: ObjectId,
            revision_id: RevisionId,
            bytes: &[u8],
        ) -> Result<(), SnapshotError> {
            let object = make_sandbox_object(object_id, revision_id, bytes)?;
            if let Some(slot) = self
                .objects
                .iter_mut()
                .find(|slot| slot.is_some_and(|item| item.object_id == object_id))
            {
                *slot = Some(object);
                return Ok(());
            }
            let slot = self
                .objects
                .iter_mut()
                .find(|slot| slot.is_none())
                .ok_or(SnapshotError::Capacity)?;
            *slot = Some(object);
            Ok(())
        }

        pub fn update_object(
            &mut self,
            object_id: ObjectId,
            revision_id: RevisionId,
            bytes: &[u8],
        ) -> Result<(), SnapshotError> {
            self.register_object(object_id, revision_id, bytes)
        }

        pub fn current_revision(&self, object_id: ObjectId) -> Option<RevisionId> {
            self.objects
                .iter()
                .filter_map(|object| *object)
                .find(|object| object.object_id == object_id)
                .map(|object| object.revision_id)
        }

        pub fn object_bytes(&self, object_id: ObjectId) -> Option<&[u8]> {
            self.objects
                .iter()
                .filter_map(|object| object.as_ref())
                .find(|object| object.object_id == object_id)
                .map(|object| &object.bytes[..object.length])
        }

        pub fn object_count(&self) -> usize {
            self.objects
                .iter()
                .filter(|object| object.is_some())
                .count()
        }

        pub fn fail_after(&mut self, succeeded_items: Option<u8>) {
            self.fail_after = succeeded_items;
        }

        #[cfg(test)]
        pub(super) fn set_next_copy_object_for_test(&mut self, next: u64) {
            self.next_copy_object = next;
        }

        fn allocate_copy_object_id(&mut self) -> Result<ObjectId, SnapshotError> {
            // At most MAX_SANDBOX_OBJECTS identifiers can be occupied. Bound
            // probing and reject counter overflow rather than saturating into
            // an infinite loop at ObjectId(u64::MAX).
            for _ in 0..=MAX_SANDBOX_OBJECTS {
                let candidate = self.next_copy_object;
                self.next_copy_object = self
                    .next_copy_object
                    .checked_add(1)
                    .ok_or(SnapshotError::Capacity)?;
                let object = ObjectId(candidate);
                if self.current_revision(object).is_none() {
                    return Ok(object);
                }
            }
            Err(SnapshotError::Capacity)
        }

        fn snapshot(&self, reference: SnapshotBackendRef) -> Option<&SandboxSnapshot> {
            self.snapshots
                .iter()
                .filter_map(|snapshot| snapshot.as_ref())
                .find(|snapshot| snapshot.reference == reference)
        }
    }

    impl Default for InMemoryRestoreSandbox {
        fn default() -> Self {
            Self::new()
        }
    }

    impl SnapshotBackend for InMemoryRestoreSandbox {
        fn capture(
            &mut self,
            scope: CheckpointScope,
            objects: &[CheckpointObject],
        ) -> Result<SnapshotBackendRef, SnapshotError> {
            if objects.is_empty() || objects.len() > MAX_CHECKPOINT_OBJECTS {
                return Err(SnapshotError::Capacity);
            }
            let destination = self
                .snapshots
                .iter()
                .position(Option::is_none)
                .ok_or(SnapshotError::Capacity)?;
            let mut snapshot_objects = [None; MAX_CHECKPOINT_OBJECTS];
            for (index, reference) in objects.iter().copied().enumerate() {
                let object = self
                    .objects
                    .iter()
                    .filter_map(|object| *object)
                    .find(|object| object.object_id == reference.object_id)
                    .ok_or(SnapshotError::MissingObject)?;
                if object.revision_id != reference.revision_id {
                    return Err(SnapshotError::RevisionMismatch);
                }
                snapshot_objects[index] = Some(object);
            }
            let reference = SnapshotBackendRef(self.next_snapshot);
            self.next_snapshot = self.next_snapshot.saturating_add(1);
            self.snapshots[destination] = Some(SandboxSnapshot {
                reference,
                scope,
                objects: snapshot_objects,
                length: objects.len() as u8,
            });
            Ok(reference)
        }
    }

    impl RestoreBackend for InMemoryRestoreSandbox {
        fn kind(&self) -> RestoreBackendKind {
            RestoreBackendKind::HostInMemorySandbox
        }

        fn capture_before_restore(
            &mut self,
            plan: &RestorePlan,
        ) -> Result<SnapshotBackendRef, FailureCode> {
            let mut references = [None; MAX_RESTORE_ITEMS];
            for (index, item) in plan.items().enumerate() {
                let revision = item.current_revision.ok_or(FailureCode::MissingObject)?;
                references[index] = Some(CheckpointObject::new(item.object_id, revision));
            }
            let objects: [CheckpointObject; MAX_RESTORE_ITEMS] = core::array::from_fn(|index| {
                references[index].unwrap_or(CheckpointObject::new(ObjectId(0), RevisionId(0)))
            });
            SnapshotBackend::capture(
                self,
                plan.checkpoint_scope,
                &objects[..plan.item_count as usize],
            )
            .map_err(|error| match error {
                SnapshotError::Capacity => FailureCode::Capacity,
                SnapshotError::MissingObject => FailureCode::MissingObject,
                SnapshotError::RevisionMismatch => FailureCode::StaleState,
                SnapshotError::SnapshotTooLarge | SnapshotError::MissingSnapshot => {
                    FailureCode::BackendFailure
                }
            })
        }

        fn execute(&mut self, plan: &RestorePlan) -> RestoreBackendResult {
            let Some(snapshot) = self.snapshot(plan.backend_ref).copied() else {
                return RestoreBackendResult::failed(
                    plan.item_count,
                    FailureCode::MissingCheckpoint,
                );
            };
            if snapshot.scope == CheckpointScope::System {
                return RestoreBackendResult::failed(plan.item_count, FailureCode::Unsupported);
            }
            let available_snapshots = &snapshot.objects[..snapshot.length as usize];
            let mut new_objects_needed = 0usize;
            for item in plan.items() {
                let Some(target) = available_snapshots
                    .iter()
                    .filter_map(|object| *object)
                    .find(|object| object.object_id == item.object_id)
                else {
                    return RestoreBackendResult::failed(
                        plan.item_count,
                        FailureCode::MissingObject,
                    );
                };
                if target.revision_id != item.target_revision {
                    return RestoreBackendResult::failed(plan.item_count, FailureCode::Validation);
                }
                let current = self
                    .objects
                    .iter()
                    .filter_map(|object| *object)
                    .find(|object| object.object_id == item.object_id);
                match plan.mode {
                    RestoreMode::InPlace => {
                        if current.map(|object| object.revision_id) != item.current_revision {
                            return RestoreBackendResult::failed(
                                plan.item_count,
                                FailureCode::StaleState,
                            );
                        }
                        if current.is_none() {
                            new_objects_needed += 1;
                        }
                    }
                    RestoreMode::AsCopy => new_objects_needed += 1,
                }
            }
            if self
                .objects
                .iter()
                .filter(|object| object.is_none())
                .count()
                < new_objects_needed
            {
                return RestoreBackendResult::failed(plan.item_count, FailureCode::Capacity);
            }
            let mut succeeded = 0u8;
            let mut created_copies = [None; MAX_RESTORE_ITEMS];
            for item in plan.items() {
                if self.fail_after.is_some_and(|limit| succeeded >= limit) {
                    return partial_result(
                        plan.mode,
                        succeeded,
                        plan.item_count.saturating_sub(succeeded),
                        FailureCode::BackendFailure,
                        &created_copies,
                    );
                }
                let target = available_snapshots
                    .iter()
                    .filter_map(|object| *object)
                    .find(|object| object.object_id == item.object_id);
                let Some(target) = target else {
                    return partial_result(
                        plan.mode,
                        succeeded,
                        plan.item_count.saturating_sub(succeeded),
                        FailureCode::MissingObject,
                        &created_copies,
                    );
                };
                match plan.mode {
                    RestoreMode::InPlace => {
                        let current = self
                            .objects
                            .iter()
                            .filter_map(|object| *object)
                            .find(|object| object.object_id == item.object_id);
                        if current.map(|object| object.revision_id) != item.current_revision {
                            return partial_result(
                                plan.mode,
                                succeeded,
                                plan.item_count.saturating_sub(succeeded),
                                FailureCode::StaleState,
                                &created_copies,
                            );
                        }
                        if self
                            .register_object(
                                item.object_id,
                                target.revision_id,
                                &target.bytes[..target.length],
                            )
                            .is_err()
                        {
                            return partial_result(
                                plan.mode,
                                succeeded,
                                plan.item_count.saturating_sub(succeeded),
                                FailureCode::Capacity,
                                &created_copies,
                            );
                        }
                    }
                    RestoreMode::AsCopy => {
                        let copy_id = match self.allocate_copy_object_id() {
                            Ok(copy_id) => copy_id,
                            Err(_) => {
                                return partial_result(
                                    plan.mode,
                                    succeeded,
                                    plan.item_count.saturating_sub(succeeded),
                                    FailureCode::Capacity,
                                    &created_copies,
                                )
                            }
                        };
                        if self
                            .register_object(
                                copy_id,
                                target.revision_id,
                                &target.bytes[..target.length],
                            )
                            .is_err()
                        {
                            return partial_result(
                                plan.mode,
                                succeeded,
                                plan.item_count.saturating_sub(succeeded),
                                FailureCode::Capacity,
                                &created_copies,
                            );
                        }
                        created_copies[succeeded as usize] = Some(copy_id);
                    }
                }
                succeeded += 1;
            }
            match plan.mode {
                RestoreMode::InPlace => RestoreBackendResult::completed(succeeded),
                RestoreMode::AsCopy => {
                    let copy_ids: [ObjectId; MAX_RESTORE_ITEMS] =
                        core::array::from_fn(|index| created_copies[index].unwrap_or(ObjectId(0)));
                    RestoreBackendResult::completed_copies(&copy_ids[..succeeded as usize])
                        .unwrap_or_else(|failure| RestoreBackendResult::failed(succeeded, failure))
                }
            }
        }
    }

    impl DiffProvider for InMemoryRestoreSandbox {
        fn compare(
            &self,
            backend_ref: SnapshotBackendRef,
            object: ObjectId,
            current_revision: Option<RevisionId>,
            target_revision: RevisionId,
        ) -> Result<DiffSummary, DiffError> {
            let snapshot = self
                .snapshot(backend_ref)
                .ok_or(DiffError::MissingRevision)?;
            let target = snapshot.objects[..snapshot.length as usize]
                .iter()
                .filter_map(|object| *object)
                .find(|entry| entry.object_id == object)
                .filter(|entry| entry.revision_id == target_revision)
                .ok_or(DiffError::MissingRevision)?;
            let Some(current) = self
                .objects
                .iter()
                .filter_map(|entry| *entry)
                .find(|entry| entry.object_id == object)
            else {
                if current_revision.is_some() {
                    return Err(DiffError::BackendFailure);
                }
                return Ok(DiffSummary::MissingCurrent {
                    target_bytes: target.length as u32,
                });
            };
            if current_revision != Some(current.revision_id) {
                return Err(DiffError::BackendFailure);
            }
            if current.length == target.length
                && current.bytes[..current.length] == target.bytes[..target.length]
            {
                Ok(DiffSummary::Unchanged)
            } else {
                Ok(DiffSummary::Changed {
                    current_bytes: current.length as u32,
                    target_bytes: target.length as u32,
                })
            }
        }
    }

    fn make_sandbox_object(
        object_id: ObjectId,
        revision_id: RevisionId,
        bytes: &[u8],
    ) -> Result<SandboxObject, SnapshotError> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::SnapshotTooLarge);
        }
        let mut stored = [0; MAX_SNAPSHOT_BYTES];
        stored[..bytes.len()].copy_from_slice(bytes);
        Ok(SandboxObject {
            object_id,
            revision_id,
            bytes: stored,
            length: bytes.len(),
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::activity::{
            ActivityLedger, ActivityQuery, ActivityTimeRange, ActorId, ActorKind, Provenance,
            UserLocale,
        };
        use crate::{AppId, AppSessionId, NodeId};

        const CONTEXT: ActivityContext = ActivityContext {
            app_id: AppId(1),
            app_session_id: AppSessionId(2),
            node_id: NodeId(3),
            surface_id: None,
            workspace_id: Some(WorkspaceId(4)),
        };
        const USER: Actor = Actor::new(ActorId(8), ActorKind::User);
        const AGENT: Actor = Actor::new(ActorId(9), ActorKind::Agent);

        #[test]
        fn workspace_filters_agree_for_revisions_and_checkpoints_of_the_same_object() {
            let mut revisions = RevisionStore::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let object = ObjectId(7);
            let first = WorkspaceId(4);
            let second = WorkspaceId(5);
            // Identical timestamps and interleaved workspaces, including an unscoped edit.
            for (id, workspace_id) in [
                (1, Some(first)),
                (2, None),
                (3, Some(second)),
                (4, Some(first)),
            ] {
                let context = ActivityContext {
                    workspace_id,
                    ..CONTEXT
                };
                let backend = SnapshotBackendRef(id);
                let revision = revisions
                    .append(RevisionDraft::new(
                        object,
                        None,
                        time(1),
                        USER,
                        context,
                        backend,
                    ))
                    .unwrap();
                let draft = CheckpointDraft::new(
                    time(1),
                    USER,
                    context,
                    CheckpointScope::Document,
                    CheckpointOrigin::User,
                    CheckpointReason::UserRequested,
                    backend,
                )
                .with_object(CheckpointObject::new(object, revision))
                .unwrap();
                checkpoints.create(draft, &mut activity).unwrap();
            }

            let versions = RevisionQuery::default().object(object);
            let points = CheckpointQuery::default().object(object);
            assert_eq!(revisions.query(versions).count(), 4);
            assert_eq!(checkpoints.query(points).count(), 4);
            for (workspace, expected) in [
                (first, &[1, 4][..]),
                (second, &[3][..]),
                (WorkspaceId(6), &[][..]),
            ] {
                let ids = expected.iter().copied().map(SnapshotBackendRef);
                assert!(revisions
                    .query(versions.workspace(workspace))
                    .map(RevisionRecord::backend_ref)
                    .eq(ids.clone()));
                assert!(checkpoints
                    .query(points.workspace(workspace))
                    .map(CheckpointRecord::backend_ref)
                    .eq(ids));
            }
        }

        fn time(seconds: i64) -> Timestamp {
            Timestamp::new(seconds, 0).unwrap()
        }

        #[test]
        fn binary_snapshot_preserves_the_last_byte_and_rejects_oversized_writes() {
            let object = ObjectId(5);
            let mut sandbox = InMemoryRestoreSandbox::new();
            let oversized = [0x55; MAX_SNAPSHOT_BYTES + 1];
            assert_eq!(
                sandbox.register_object(object, RevisionId(1), &oversized),
                Err(SnapshotError::SnapshotTooLarge)
            );
            assert_eq!(sandbox.object_count(), 0);

            // Include embedded zeroes and non-UTF-8 bytes. Only the final byte changes.
            let saved: [u8; MAX_SNAPSHOT_BYTES] = core::array::from_fn(|i| i as u8);
            sandbox
                .register_object(object, RevisionId(1), &saved)
                .unwrap();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(&mut sandbox, &mut store, &mut activity, &[object], false, 1);
            let mut live = saved;
            live[MAX_SNAPSHOT_BYTES - 1] ^= 1;
            sandbox.update_object(object, RevisionId(2), &live).unwrap();
            assert_eq!(
                sandbox.update_object(object, RevisionId(3), &oversized),
                Err(SnapshotError::SnapshotTooLarge)
            );
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(2)));
            assert_eq!(sandbox.object_bytes(object), Some(live.as_slice()));

            let checkpoint = store.get(id).unwrap();
            assert_eq!(
                sandbox.compare(
                    checkpoint.backend_ref(),
                    object,
                    Some(RevisionId(2)),
                    RevisionId(1)
                ),
                Ok(DiffSummary::Changed {
                    current_bytes: MAX_SNAPSHOT_BYTES as u32,
                    target_bytes: MAX_SNAPSHOT_BYTES as u32,
                })
            );
            let plan = build_plan(
                checkpoint,
                &mut activity,
                RestoreMode::InPlace,
                &[object],
                &[CurrentObjectRevision::new(object, RevisionId(2))],
            );
            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut store,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(outcome.result(), EventResult::Succeeded);
            assert_eq!(sandbox.object_bytes(object), Some(saved.as_slice()));
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(1)));
        }

        struct AllowRestore;

        impl RestorePolicy for AllowRestore {
            fn authorize(&self, _actor: Actor, _plan: &RestorePlan) -> Result<(), FailureCode> {
                Ok(())
            }
        }

        struct DenyRestore;

        impl RestorePolicy for DenyRestore {
            fn authorize(&self, _actor: Actor, _plan: &RestorePlan) -> Result<(), FailureCode> {
                Err(FailureCode::PermissionDenied)
            }
        }

        #[test]
        fn last_snapshot_slot_allows_one_restore_but_blocks_an_unguarded_rollback() {
            let object = ObjectId(7);
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            sandbox
                .register_object(object, RevisionId(1), b"saved")
                .unwrap();
            let saved =
                add_checkpoint(&mut sandbox, &mut store, &mut activity, &[object], false, 1);
            // Leave room for one more capture without filling the store or Activity.
            for _ in 1..MAX_SANDBOX_SNAPSHOTS - 1 {
                sandbox
                    .capture(
                        CheckpointScope::Workspace,
                        &[CheckpointObject::new(object, RevisionId(1))],
                    )
                    .unwrap();
            }
            sandbox
                .update_object(object, RevisionId(2), b"live")
                .unwrap();
            let mut restore = |id, revision, seconds| {
                let plan = build_plan(
                    store.get(id).unwrap(),
                    &mut activity,
                    RestoreMode::InPlace,
                    &[object],
                    &[CurrentObjectRevision::new(object, revision)],
                );
                assert!(store.can_create());
                assert!(activity.remaining_capacity() >= 2);
                let before = activity.len();
                let outcome = execute_restore(
                    plan.confirm(USER, true).unwrap(),
                    time(seconds),
                    &AllowRestore,
                    &mut store,
                    &mut sandbox,
                    &mut activity,
                )
                .unwrap();
                (outcome, activity.len() - before)
            };
            let (first, recorded) = restore(saved, RevisionId(2), 13);
            assert_eq!(first.result(), EventResult::Succeeded);
            assert_eq!(recorded, 2);
            let recovery = first.recovery_checkpoint().unwrap();

            let (blocked, recorded) = restore(recovery, RevisionId(1), 14);
            assert!(!blocked.backend_executed());
            assert_eq!(blocked.result(), EventResult::Failed(FailureCode::Capacity));
            assert_eq!(blocked.recovery_checkpoint(), None);
            assert_eq!(recorded, 1);
            assert_eq!(store.len(), 2);
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(1)));
            assert_eq!(sandbox.object_bytes(object), Some(b"saved".as_slice()));
            let event = activity.get(blocked.event_id()).unwrap();
            assert_eq!(event.action(), ActionKind::RestoreFailed);
            assert_eq!(event.result(), blocked.result());
            assert_eq!(event.checkpoint_before(), None);
            assert_eq!(event.checkpoint_after(), None);
        }

        struct AllowCheckpointPin;

        impl CheckpointMutationPolicy for AllowCheckpointPin {
            fn can_change_pin(
                &self,
                _actor: Actor,
                _checkpoint: &CheckpointRecord,
                _pinned: bool,
            ) -> bool {
                true
            }
        }

        #[test]
        fn delegated_revisions_are_filtered_by_actor_not_requester_or_viewer() {
            use crate::activity::{AuthorityRef, IntentId};

            struct ReadableBy(Actor);
            impl RevisionAccessPolicy for ReadableBy {
                fn can_read(&self, viewer: Actor, _: &RevisionRecord) -> bool {
                    viewer == self.0
                }
            }

            let mut store = RevisionStore::new();
            let draft = |actor, n, transaction| {
                RevisionDraft::new(
                    ObjectId(3),
                    None,
                    time(1),
                    actor,
                    CONTEXT,
                    SnapshotBackendRef(n),
                )
                .with_transaction(transaction)
            };
            let transaction = TransactionId(4);
            let direct = store.append(draft(USER, 1, transaction)).unwrap();
            let pending = draft(AGENT, 2, transaction);
            assert_eq!(
                store.append(pending),
                Err(RevisionError::MissingDelegationProvenance)
            );
            assert_eq!(store.len(), 1);

            let delegation = Provenance::Delegated {
                requested_by: USER,
                originating_intent: IntentId(5),
                delegated_authority: AuthorityRef(6),
            };
            let delegated = store.append(pending.with_provenance(delegation)).unwrap();
            assert_eq!(delegated, RevisionId(2));
            // Same agent, object and timestamp, but outside the requested transaction.
            store
                .append(draft(AGENT, 3, TransactionId(7)).with_provenance(delegation))
                .unwrap();

            let viewer = Actor::new(ActorId(10), ActorKind::User);
            let policy = ReadableBy(viewer);
            let query = RevisionQuery::default().transaction(transaction);
            let mut agents = store.query_visible(query.actor(AGENT), viewer, &policy);
            let record = agents.next().unwrap();
            assert_eq!(record.id(), delegated);
            assert_eq!(record.actor(), AGENT);
            assert_eq!(record.provenance(), delegation);
            assert!(agents.next().is_none());
            assert!(store
                .query_visible(query.actor(USER), viewer, &policy)
                .map(RevisionRecord::id)
                .eq([direct]));
            assert!(store
                .query_visible(query.actor(AGENT), USER, &policy)
                .next()
                .is_none());
        }

        fn pin_request(
            checkpoint_id: CheckpointId,
            pinned: bool,
            seconds: i64,
        ) -> CheckpointPinRequest {
            CheckpointPinRequest::new(
                checkpoint_id,
                pinned,
                time(seconds),
                USER,
                Provenance::Direct {
                    originating_intent: None,
                },
            )
        }

        #[test]
        fn fully_pinned_store_blocks_recovery_but_still_allows_restore_as_copy() {
            let object = ObjectId(9);
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(object, RevisionId(1), b"saved")
                .unwrap();
            let saved = CheckpointObject::new(object, RevisionId(1));
            // Share one real snapshot so only the checkpoint store reaches capacity.
            let snapshot = sandbox
                .capture(CheckpointScope::Workspace, &[saved])
                .unwrap();
            let draft = CheckpointDraft::new(
                time(1),
                USER,
                CONTEXT,
                CheckpointScope::Workspace,
                CheckpointOrigin::User,
                CheckpointReason::UserRequested,
                snapshot,
            )
            .with_object(saved)
            .unwrap();
            let mut store = CheckpointStore::new();
            let mut setup = ActivityLedger::new();
            let ids: [_; MAX_CHECKPOINTS] = core::array::from_fn(|_| {
                let id = store.create(draft, &mut setup).unwrap().0;
                store
                    .set_pinned(pin_request(id, true, 2), &AllowCheckpointPin, &mut setup)
                    .unwrap();
                id
            });
            sandbox
                .update_object(object, RevisionId(2), b"live")
                .unwrap();

            // Creation and pin events fill the setup ledger. Give both plans ample space.
            let mut activity = ActivityLedger::new();
            let mut restore = |mode| {
                let plan = build_plan(
                    store.get(ids[0]).unwrap(),
                    &mut activity,
                    mode,
                    &[object],
                    &[CurrentObjectRevision::new(object, RevisionId(2))],
                );
                execute_restore(
                    plan.confirm(USER, true).unwrap(),
                    time(13),
                    &AllowRestore,
                    &mut store,
                    &mut sandbox,
                    &mut activity,
                )
                .unwrap()
            };
            let blocked = restore(RestoreMode::InPlace);
            assert_eq!(blocked.result(), EventResult::Failed(FailureCode::Capacity));
            assert!(!blocked.backend_executed());
            assert_eq!(blocked.recovery_checkpoint(), None);

            let copied = restore(RestoreMode::AsCopy);
            assert_eq!(copied.result(), EventResult::Succeeded);
            assert_eq!(copied.recovery_checkpoint(), None);
            let copy = copied.created_objects().next().unwrap();
            assert_eq!(sandbox.object_count(), 2);
            assert_eq!(sandbox.object_bytes(copy), Some(b"saved".as_slice()));
            assert_eq!(sandbox.object_bytes(object), Some(b"live".as_slice()));
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(2)));
            assert!(ids.iter().all(|id| store.get(*id).unwrap().is_pinned()));
        }

        fn add_checkpoint(
            sandbox: &mut InMemoryRestoreSandbox,
            store: &mut CheckpointStore,
            activity: &mut ActivityLedger,
            object_ids: &[ObjectId],
            pinned: bool,
            seconds: i64,
        ) -> CheckpointId {
            let mut objects = [None; MAX_CHECKPOINT_OBJECTS];
            for (index, object_id) in object_ids.iter().copied().enumerate() {
                objects[index] = Some(CheckpointObject::new(object_id, RevisionId(1)));
            }
            let refs: [CheckpointObject; MAX_CHECKPOINT_OBJECTS] = core::array::from_fn(|index| {
                objects[index].unwrap_or(CheckpointObject::new(ObjectId(0), RevisionId(0)))
            });
            let snapshot = sandbox
                .capture(CheckpointScope::Workspace, &refs[..object_ids.len()])
                .unwrap();
            let mut draft = CheckpointDraft::new(
                time(seconds),
                USER,
                CONTEXT,
                CheckpointScope::Workspace,
                CheckpointOrigin::User,
                CheckpointReason::UserRequested,
                snapshot,
            );
            for object_id in object_ids.iter().copied() {
                draft = draft
                    .with_object(CheckpointObject::new(object_id, RevisionId(1)))
                    .unwrap();
            }
            let id = store.create(draft, activity).unwrap().0;
            if pinned {
                store
                    .set_pinned(
                        pin_request(id, true, seconds),
                        &AllowCheckpointPin,
                        activity,
                    )
                    .unwrap();
            }
            id
        }

        #[test]
        fn partial_restore_keeps_the_recovery_checkpoint_in_the_original_transaction() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let ids = [ObjectId(4), ObjectId(5)];
            let scope = CheckpointScope::Transaction;
            let transaction = TransactionId(17);
            for id in ids {
                sandbox
                    .register_object(id, RevisionId(1), b"saved")
                    .unwrap();
            }
            let objects = ids.map(|id| CheckpointObject::new(id, RevisionId(1)));
            let reference = sandbox.capture(scope, &objects).unwrap();
            let draft = CheckpointDraft::new(
                time(1),
                USER,
                CONTEXT,
                scope,
                CheckpointOrigin::User,
                CheckpointReason::TransactionBoundary,
                reference,
            )
            .with_object(objects[0])
            .unwrap()
            .with_object(objects[1])
            .unwrap();
            let (original, _) = store
                .create(draft.with_transaction(transaction), &mut activity)
                .unwrap();
            // A different transaction covers the same objects at the same time.
            store
                .create(draft.with_transaction(TransactionId(18)), &mut activity)
                .unwrap();
            for id in ids {
                sandbox.update_object(id, RevisionId(2), b"live").unwrap();
            }
            let plan = build_plan(
                store.get(original).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &ids[1..],
                &ids.map(|id| CurrentObjectRevision::new(id, RevisionId(2))),
            );
            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut store,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(outcome.result(), EventResult::Succeeded);
            let recovery = outcome.recovery_checkpoint().unwrap();
            let before = store.get(recovery).unwrap();
            assert_eq!(before.scope(), scope);
            assert_eq!(before.transaction_id(), Some(transaction));
            assert!(before
                .objects()
                .eq([CheckpointObject::new(ids[1], RevisionId(2))]));
            assert_eq!(sandbox.object_bytes(ids[0]), Some(b"live".as_slice()));
            assert_eq!(sandbox.object_bytes(ids[1]), Some(b"saved".as_slice()));

            let query = CheckpointQuery::default().transaction(transaction);
            assert!(store
                .query(query)
                .map(CheckpointRecord::id)
                .eq([original, recovery]));
            assert!(store
                .query(query.object(ids[0]))
                .map(CheckpointRecord::id)
                .eq([original]));
            let created = ActivityQuery::default()
                .transaction(transaction)
                .action(ActionKind::CheckpointCreated);
            assert!(activity
                .query(created)
                .map(|event| event.checkpoint_after())
                .eq([Some(original), Some(recovery)]));
        }

        fn build_plan(
            checkpoint: &CheckpointRecord,
            activity: &mut ActivityLedger,
            mode: RestoreMode,
            ids: &[ObjectId],
            current: &[CurrentObjectRevision],
        ) -> RestorePlan {
            try_build_plan(checkpoint, activity, mode, ids, current).unwrap()
        }

        fn try_build_plan(
            checkpoint: &CheckpointRecord,
            activity: &mut ActivityLedger,
            mode: RestoreMode,
            ids: &[ObjectId],
            current: &[CurrentObjectRevision],
        ) -> Result<RestorePlan, RestoreError> {
            prepare_restore_plan(
                RestorePlanRequest {
                    id: RestorePlanId(5),
                    checkpoint,
                    actor: USER,
                    provenance: Provenance::Direct {
                        originating_intent: None,
                    },
                    context: CONTEXT,
                    created_at: time(12),
                    mode,
                    selected_objects: ids,
                    current,
                    correlation: CorrelationId(77),
                },
                activity,
            )
        }

        #[test]
        fn restore_selection_limits_reject_invalid_plans_without_recording_a_preview() {
            let ids: [ObjectId; MAX_RESTORE_ITEMS + 1] =
                core::array::from_fn(|i| ObjectId(i as u64 + 1));
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let captured = &ids[..MAX_RESTORE_ITEMS];
            for &id in captured {
                sandbox
                    .register_object(id, RevisionId(1), b"saved")
                    .unwrap();
            }
            let id = add_checkpoint(&mut sandbox, &mut store, &mut activity, captured, false, 1);
            let checkpoint = store.get(id).unwrap();
            let missing = ids[MAX_RESTORE_ITEMS];
            for (mode, limit) in [
                (RestoreMode::InPlace, MAX_RESTORE_ITEMS),
                (RestoreMode::AsCopy, crate::activity::MAX_ACTIVITY_OBJECTS),
            ] {
                let before = activity.len();
                for (selection, error) in [
                    (&ids[..0], RestoreError::EmptySelection),
                    (
                        &[ids[0], ids[1], ids[0]][..],
                        RestoreError::DuplicatePlanObject,
                    ),
                    (&[ids[0], missing][..], RestoreError::ObjectNotInCheckpoint),
                    (&ids[..=limit], RestoreError::TooManyItems),
                ] {
                    assert_eq!(
                        try_build_plan(checkpoint, &mut activity, mode, selection, &[]),
                        Err(error),
                        "{mode:?} {selection:?}"
                    );
                    assert_eq!(activity.len(), before);
                }

                let plan = build_plan(checkpoint, &mut activity, mode, &ids[..limit], &[]);
                assert_eq!(activity.len(), before + 1);
                assert_eq!(plan.item_count(), limit);
                assert!(plan
                    .items()
                    .map(RestoreItem::object_id)
                    .eq(ids[..limit].iter().copied()));
                let event = activity.get(plan.plan_event_id()).unwrap();
                assert_eq!(event.action(), ActionKind::RestorePlanned);
                assert_eq!(event.checkpoint_before(), Some(id));
            }
        }

        #[test]
        fn invalid_checkpoint_drafts_never_publish_a_record_or_creation_event() {
            use CheckpointScope::{Document, Transaction, Workspace};

            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let first = CheckpointId::new(1).unwrap();
            let draft = |scope, actor, context, reference| {
                CheckpointDraft::new(
                    time(1),
                    actor,
                    context,
                    scope,
                    CheckpointOrigin::User,
                    CheckpointReason::UserRequested,
                    SnapshotBackendRef(reference),
                )
            };
            let object = CheckpointObject::new(ObjectId(7), RevisionId(2));
            let empty = draft(Document, USER, CONTEXT, 1);
            let valid = empty.with_object(object).unwrap();
            let no_workspace = ActivityContext {
                workspace_id: None,
                ..CONTEXT
            };
            for (bad, error) in [
                (empty, CheckpointError::EmptyCheckpoint),
                (
                    valid
                        .with_object(CheckpointObject::new(ObjectId(8), RevisionId(1)))
                        .unwrap(),
                    CheckpointError::InvalidScopeObjects,
                ),
                (
                    draft(Document, USER, CONTEXT, 0)
                        .with_object(object)
                        .unwrap(),
                    CheckpointError::InvalidBackendReference,
                ),
                (
                    draft(Workspace, USER, no_workspace, 1)
                        .with_object(object)
                        .unwrap(),
                    CheckpointError::MissingWorkspace,
                ),
                (
                    draft(Transaction, USER, CONTEXT, 1)
                        .with_object(object)
                        .unwrap(),
                    CheckpointError::MissingTransaction,
                ),
                (
                    draft(Document, AGENT, CONTEXT, 1)
                        .with_object(object)
                        .unwrap(),
                    CheckpointError::MissingDelegationProvenance,
                ),
            ] {
                assert_eq!(bad.into_record(first), Err(error));
                assert_eq!(bad.creation_activity(first), Err(error));
                assert_eq!(store.create(bad, &mut activity), Err(error));
                assert!(store.is_empty());
                assert!(activity.is_empty());
            }
            // Rejected drafts must not consume either store's first ID.
            let (id, event) = store.create(valid, &mut activity).unwrap();
            assert_eq!(id, first);
            assert_eq!(event, EventId::new(1).unwrap());
            assert_eq!(store.get(id), Some(&valid.into_record(id).unwrap()));
            let expected = valid
                .creation_activity(id)
                .unwrap()
                .into_event(event)
                .unwrap();
            assert_eq!(activity.get(event), Some(&expected));
        }

        #[test]
        fn checkpoint_drafts_reject_invalid_object_revision_ids_before_recording() {
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let checkpoint_id = CheckpointId::new(1).unwrap();
            let base = CheckpointDraft::new(
                time(1),
                USER,
                CONTEXT,
                CheckpointScope::Document,
                CheckpointOrigin::User,
                CheckpointReason::UserRequested,
                SnapshotBackendRef(1),
            );

            for revision_id in [RevisionId(0), RevisionId(u64::MAX)] {
                let invalid = base
                    .with_object(CheckpointObject::new(ObjectId(7), revision_id))
                    .unwrap();
                assert_eq!(
                    invalid.into_record(checkpoint_id),
                    Err(CheckpointError::InvalidId)
                );
                assert_eq!(
                    invalid.creation_activity(checkpoint_id),
                    Err(CheckpointError::InvalidId)
                );
                assert_eq!(
                    store.create(invalid, &mut activity),
                    Err(CheckpointError::InvalidId)
                );
                assert!(store.is_empty());
                assert!(activity.is_empty());
            }
        }

        #[test]
        fn checkpoint_drafts_only_deduplicate_identical_object_revisions() {
            let base = CheckpointDraft::new(
                time(1),
                USER,
                CONTEXT,
                CheckpointScope::Document,
                CheckpointOrigin::User,
                CheckpointReason::UserRequested,
                SnapshotBackendRef(1),
            )
            .with_object(CheckpointObject::new(ObjectId(7), RevisionId(2)))
            .unwrap();

            let duplicate = base
                .with_object(CheckpointObject::new(ObjectId(7), RevisionId(2)))
                .unwrap();
            assert!(duplicate
                .objects()
                .eq([CheckpointObject::new(ObjectId(7), RevisionId(2))]));
            assert_eq!(
                base.with_object(CheckpointObject::new(ObjectId(7), RevisionId(3))),
                Err(CheckpointError::InvalidScopeObjects)
            );
        }

        #[test]
        fn checkpoint_record_references_backend_state_and_queries_by_workspace_time_and_object() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(1), RevisionId(1), b"snapshot")
                .unwrap();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let checkpoint_id = add_checkpoint(
                &mut sandbox,
                &mut store,
                &mut activity,
                &[ObjectId(1)],
                false,
                10,
            );
            let record = store.get(checkpoint_id).unwrap();
            assert_eq!(record.backend_ref().0, 1);
            assert_eq!(record.objects().count(), 1);
            assert_eq!(record.validity(), CheckpointValidity::Available);
            let range = ActivityTimeRange::new(time(9), time(11)).unwrap();
            assert_eq!(
                store
                    .query(
                        CheckpointQuery::default()
                            .time_range(range)
                            .workspace(WorkspaceId(4))
                            .object(ObjectId(1)),
                    )
                    .count(),
                1
            );
            assert_eq!(activity.query(ActivityQuery::default()).count(), 1);
        }

        #[test]
        fn localized_wayback_output_requires_enough_bytes_for_the_entire_message() {
            use crate::activity::RenderError;

            fn check_buffer(
                render: impl Fn(&mut [u8]) -> Result<usize, RenderError>,
                check: impl Fn(&str),
            ) {
                let mut full = [0; 1024];
                let len = render(&mut full).unwrap();
                check(core::str::from_utf8(&full[..len]).unwrap());
                let mut output = [0; 1024];
                for capacity in 0..len {
                    assert_eq!(
                        render(&mut output[..capacity]),
                        Err(RenderError::BufferTooSmall),
                        "capacity {capacity} of {len}"
                    );
                }
                output.fill(0);
                assert_eq!(render(&mut output[..len]), Ok(len));
                assert_eq!(&output[..len], &full[..len]);
            }

            let object = ObjectId(u64::MAX);
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(object, RevisionId(1), b"saved")
                .unwrap();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[object],
                false,
                1,
            );
            let record = checkpoints.get(id).unwrap();
            for (locale, labels, missing, warning) in [
                (
                    UserLocale::EnUs,
                    ["Checkpoint", "Pinned checkpoint"],
                    "missing",
                    "External effects are not reversed.",
                ),
                (
                    UserLocale::JaJp,
                    ["チェックポイント", "固定したチェックポイント"],
                    "存在しません",
                    "外部への副作用は取り消されません。",
                ),
            ] {
                for pinned in [false, true] {
                    let marker = record.with_pinned_state(pinned);
                    check_buffer(
                        |out| render_checkpoint_marker(&marker, locale, out),
                        |text| assert_eq!(text, labels[usize::from(pinned)]),
                    );
                }
                for mode in [RestoreMode::InPlace, RestoreMode::AsCopy] {
                    // No current revision is known for this 20-digit object ID.
                    let plan = build_plan(record, &mut activity, mode, &[object], &[]);
                    for backend in [
                        RestoreBackendAvailability::NagiTarget,
                        RestoreBackendAvailability::HostInMemorySandbox,
                        RestoreBackendAvailability::Unavailable,
                    ] {
                        check_buffer(
                            |out| render_restore_plan(&plan, locale, backend, out),
                            |text| {
                                assert!(text.contains("#18446744073709551615"));
                                assert_eq!(text.contains(missing), mode == RestoreMode::InPlace);
                                assert!(text.ends_with(warning));
                            },
                        );
                    }
                }
            }
        }

        #[test]
        fn checkpoint_draft_materializes_existing_persisted_ids_for_adapters() {
            let draft = CheckpointDraft::new(
                time(6),
                USER,
                CONTEXT,
                CheckpointScope::Workspace,
                CheckpointOrigin::User,
                CheckpointReason::UserRequested,
                SnapshotBackendRef(5),
            )
            .with_object(CheckpointObject::new(ObjectId(7), RevisionId(8)))
            .unwrap()
            .with_transaction(TransactionId(9));
            let checkpoint_id = CheckpointId::new(44).unwrap();
            let record = draft.into_record(checkpoint_id).unwrap();
            assert_eq!(record.id(), checkpoint_id);
            assert_eq!(record.backend_ref(), SnapshotBackendRef(5));
            assert_eq!(record.transaction_id(), Some(TransactionId(9)));
            assert!(!record.is_pinned());
            assert!(record.with_pinned_state(true).is_pinned());
            assert_eq!(
                record.object(ObjectId(7)).unwrap().revision_id(),
                RevisionId(8)
            );
            let event = draft
                .creation_activity(checkpoint_id)
                .unwrap()
                .into_event(crate::activity::EventId::new(12).unwrap())
                .unwrap();
            assert_eq!(event.checkpoint_after(), Some(checkpoint_id));
            assert_eq!(event.transaction_id(), Some(TransactionId(9)));
            assert_eq!(
                draft.into_record(CheckpointId(0)),
                Err(CheckpointError::InvalidId)
            );
        }

        #[test]
        fn rejected_recovery_event_stops_restore_after_capture_but_before_writes() {
            struct RejectFirstAppend<'a> {
                ledger: &'a mut ActivityLedger,
                attempts: usize,
            }

            impl ActivitySink for RejectFirstAppend<'_> {
                fn can_append(&self) -> bool {
                    self.ledger.can_append()
                }

                fn can_append_events(&self, count: usize) -> bool {
                    self.ledger.can_append_events(count)
                }

                fn append(
                    &mut self,
                    draft: crate::activity::ValidatedActivityDraft,
                ) -> Result<EventId, ActivityError> {
                    self.attempts += 1;
                    if self.attempts == 1 {
                        return Err(ActivityError::Capacity);
                    }
                    self.ledger.append_validated(draft)
                }
            }

            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut store = CheckpointStore::new();
            let mut ledger = ActivityLedger::new();
            let object = ObjectId(7);
            sandbox
                .register_object(object, RevisionId(1), b"saved")
                .unwrap();
            let id = add_checkpoint(&mut sandbox, &mut store, &mut ledger, &[object], false, 1);
            sandbox
                .update_object(object, RevisionId(2), b"live")
                .unwrap();
            let original = *store.get(id).unwrap();
            let plan = build_plan(
                &original,
                &mut ledger,
                RestoreMode::InPlace,
                &[object],
                &[CurrentObjectRevision::new(object, RevisionId(2))],
            );
            let parent = plan.plan_event_id();
            let before = ledger.len();
            let next_snapshot = sandbox.next_snapshot;
            // Preflight admits both events. Only the recovery event loses its slot.
            let mut sink = RejectFirstAppend {
                ledger: &mut ledger,
                attempts: 0,
            };
            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut store,
                &mut sandbox,
                &mut sink,
            )
            .unwrap();
            assert_eq!(sink.attempts, 2);
            assert!(!outcome.backend_executed());
            for (locale, prefix) in [
                (UserLocale::EnUs, "Restore was not applied: "),
                (UserLocale::JaJp, "復元は適用されませんでした: "),
            ] {
                let mut rendered = [0; 192];
                let len =
                    crate::view::render_restore_outcome(outcome, locale, &mut rendered).unwrap();
                assert!(rendered[..len].starts_with(prefix.as_bytes()));
            }
            assert_eq!(sandbox.next_snapshot, next_snapshot + 1);
            assert_eq!(outcome.result(), EventResult::Failed(FailureCode::Capacity));
            assert_eq!(outcome.recovery_checkpoint(), None);
            assert_eq!(store.len(), 1);
            assert_eq!(store.get(id), Some(&original));
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(2)));
            assert_eq!(sandbox.object_bytes(object), Some(b"live".as_slice()));
            assert_eq!(ledger.len(), before + 1);
            let event = ledger.get(outcome.event_id()).unwrap();
            assert_eq!(event.action(), ActionKind::RestoreFailed);
            assert_eq!(event.result(), outcome.result());
            assert_eq!(event.causal_parent(), Some(CausalParent(parent)));
            assert_eq!(event.checkpoint_before(), None);
            assert_eq!(event.checkpoint_after(), None);
        }

        #[test]
        fn opening_a_checkpoint_version_requires_visibility_and_object_authority() {
            struct UserOnly;
            impl CheckpointAccessPolicy for UserOnly {
                fn can_read(&self, viewer: Actor, _checkpoint: &CheckpointRecord) -> bool {
                    viewer == USER
                }
            }
            struct OpenPolicy(Result<(), FailureCode>);
            impl CheckpointVersionOpenPolicy for OpenPolicy {
                fn authorize_open(
                    &self,
                    actor: Actor,
                    checkpoint: &CheckpointRecord,
                    object: ObjectId,
                ) -> Result<(), FailureCode> {
                    // Object authorization must only see visible members.
                    assert_eq!(actor, USER);
                    assert_eq!(object, ObjectId(12));
                    assert!(checkpoint.object(object).is_some());
                    self.0
                }
            }
            #[derive(Default)]
            struct RecordingOpener(Option<CheckpointVersionRequest>);
            impl CheckpointVersionOpener for RecordingOpener {
                fn open_version(
                    &mut self,
                    request: CheckpointVersionRequest,
                ) -> Result<(), FailureCode> {
                    self.0 = Some(request);
                    Ok(())
                }
            }

            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(12), RevisionId(1), b"version")
                .unwrap();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let checkpoint = add_checkpoint(
                &mut sandbox,
                &mut store,
                &mut activity,
                &[ObjectId(12)],
                false,
                1,
            );
            let mut opener = RecordingOpener::default();
            let allow = OpenPolicy(Ok(()));
            // A hidden checkpoint reveals neither its existence nor its membership.
            for (id, object) in [
                (checkpoint, ObjectId(12)),
                (checkpoint, ObjectId(13)),
                (CheckpointId(checkpoint.0 + 1), ObjectId(12)),
            ] {
                assert_eq!(
                    open_checkpoint_version(
                        &store,
                        id,
                        object,
                        AGENT,
                        &UserOnly,
                        &allow,
                        &mut opener,
                    ),
                    Err(CheckpointVersionOpenError::CheckpointUnavailable)
                );
                assert_eq!(opener.0, None);
            }
            assert_eq!(
                open_checkpoint_version(
                    &store,
                    checkpoint,
                    ObjectId(12),
                    USER,
                    &UserOnly,
                    &OpenPolicy(Err(FailureCode::PermissionDenied)),
                    &mut opener,
                ),
                Err(CheckpointVersionOpenError::Denied(
                    FailureCode::PermissionDenied
                ))
            );
            assert_eq!(opener.0, None);
            open_checkpoint_version(
                &store,
                checkpoint,
                ObjectId(12),
                USER,
                &UserOnly,
                &allow,
                &mut opener,
            )
            .unwrap();
            let request = opener.0.take().unwrap();
            assert_eq!(request.opened_by(), USER);
            assert_eq!(request.context(), CONTEXT);
            assert_eq!(request.checkpoint_id(), checkpoint);
            assert_eq!(request.object_id(), ObjectId(12));
            assert_eq!(request.revision_id(), RevisionId(1));
            assert_eq!(request.backend_ref().0, 1);
            assert_eq!(
                open_checkpoint_version(
                    &store,
                    checkpoint,
                    ObjectId(13),
                    USER,
                    &UserOnly,
                    &allow,
                    &mut opener,
                ),
                Err(CheckpointVersionOpenError::ObjectNotInCheckpoint)
            );
            assert_eq!(opener.0, None);
        }

        #[test]
        fn inconsistent_snapshot_tail_prevents_restoring_even_the_matching_first_item() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let ids = [ObjectId(4), ObjectId(5)];
            for id in ids {
                sandbox
                    .register_object(id, RevisionId(1), b"saved")
                    .unwrap();
            }
            let saved = ids.map(|id| CheckpointObject::new(id, RevisionId(1)));
            let scope = CheckpointScope::Workspace;
            let incomplete = sandbox.capture(scope, &saved[..1]).unwrap();
            let earlier = sandbox.capture(scope, &saved).unwrap();
            for id in ids {
                sandbox.update_object(id, RevisionId(3), b"live").unwrap();
            }

            // Both records promise revision 2 for the last item. One snapshot
            // omits it, the other has the right object at the wrong revision.
            for (reference, failure) in [
                (incomplete, FailureCode::MissingObject),
                (earlier, FailureCode::Validation),
            ] {
                let draft = CheckpointDraft::new(
                    time(1),
                    USER,
                    CONTEXT,
                    scope,
                    CheckpointOrigin::User,
                    CheckpointReason::UserRequested,
                    reference,
                )
                .with_object(saved[0])
                .unwrap()
                .with_object(CheckpointObject::new(ids[1], RevisionId(2)))
                .unwrap();
                let (id, _) = store.create(draft, &mut activity).unwrap();
                for mode in [RestoreMode::AsCopy, RestoreMode::InPlace] {
                    let plan = build_plan(
                        store.get(id).unwrap(),
                        &mut activity,
                        mode,
                        &ids,
                        &ids.map(|id| CurrentObjectRevision::new(id, RevisionId(3))),
                    );
                    let outcome = execute_restore(
                        plan.confirm(USER, true).unwrap(),
                        time(13),
                        &AllowRestore,
                        &mut store,
                        &mut sandbox,
                        &mut activity,
                    )
                    .unwrap();
                    assert_eq!(outcome.result(), EventResult::Failed(failure), "{mode:?}");
                    assert_eq!(outcome.created_objects().next(), None);
                    assert_eq!(sandbox.object_count(), ids.len());
                    for object in ids {
                        assert_eq!(sandbox.current_revision(object), Some(RevisionId(3)));
                        assert_eq!(sandbox.object_bytes(object), Some(b"live".as_slice()));
                    }
                    let event = activity.get(outcome.event_id()).unwrap();
                    assert_eq!(event.action(), ActionKind::RestoreFailed);
                    assert_eq!(event.result(), outcome.result());
                    assert_eq!(event.checkpoint_after(), None);
                    assert_eq!(event.checkpoint_before(), outcome.recovery_checkpoint());
                    assert_eq!(
                        outcome.recovery_checkpoint().is_some(),
                        mode == RestoreMode::InPlace
                    );
                }
            }
        }

        #[test]
        fn revision_index_preserves_parent_identity_and_queries_semantic_versions() {
            let mut revisions = RevisionStore::new();
            let first = revisions
                .append(RevisionDraft::new(
                    ObjectId(3),
                    None,
                    time(1),
                    USER,
                    CONTEXT,
                    SnapshotBackendRef(1),
                ))
                .unwrap();
            let second = revisions
                .append(
                    RevisionDraft::new(
                        ObjectId(3),
                        Some(first),
                        time(2),
                        USER,
                        CONTEXT,
                        SnapshotBackendRef(2),
                    )
                    .with_transaction(TransactionId(4)),
                )
                .unwrap();
            assert_eq!(revisions.get(second).unwrap().parent(), Some(first));
            let range = ActivityTimeRange::new(time(2), time(3)).unwrap();
            assert_eq!(
                revisions
                    .query(
                        RevisionQuery::default()
                            .object(ObjectId(3))
                            .workspace(WorkspaceId(4))
                            .transaction(TransactionId(4))
                            .time_range(range),
                    )
                    .count(),
                1
            );
            assert_eq!(
                revisions.append(RevisionDraft::new(
                    ObjectId(8),
                    Some(first),
                    time(3),
                    USER,
                    CONTEXT,
                    SnapshotBackendRef(3),
                )),
                Err(RevisionError::ParentObjectMismatch)
            );
        }

        #[test]
        fn visible_queries_recheck_access_without_rewinding_the_time_cursor() {
            struct Hidden(core::cell::Cell<SnapshotBackendRef>);
            impl RevisionAccessPolicy for Hidden {
                fn can_read(&self, viewer: Actor, record: &RevisionRecord) -> bool {
                    assert_eq!(viewer, AGENT);
                    record.backend_ref() != self.0.get()
                }
            }
            impl CheckpointAccessPolicy for Hidden {
                fn can_read(&self, viewer: Actor, record: &CheckpointRecord) -> bool {
                    assert_eq!(viewer, AGENT);
                    record.backend_ref() != self.0.get()
                }
            }

            let mut revisions = RevisionStore::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let object = ObjectId(8);
            // Both indexes have the same timeline, deliberately out of insertion order.
            for (id, seconds) in [(1, 12), (2, 10), (3, 10), (4, 11), (5, 9), (6, 13)] {
                let backend = SnapshotBackendRef(id);
                let revision = revisions
                    .append(RevisionDraft::new(
                        object,
                        None,
                        time(seconds),
                        USER,
                        CONTEXT,
                        backend,
                    ))
                    .unwrap();
                let draft = CheckpointDraft::new(
                    time(seconds),
                    USER,
                    CONTEXT,
                    CheckpointScope::Document,
                    CheckpointOrigin::User,
                    CheckpointReason::UserRequested,
                    backend,
                )
                .with_object(CheckpointObject::new(object, revision))
                .unwrap();
                checkpoints.create(draft, &mut activity).unwrap();
            }

            let range = ActivityTimeRange::new(time(10), time(13)).unwrap();
            let hidden = Hidden(core::cell::Cell::new(SnapshotBackendRef(3)));
            let mut versions = revisions
                .query_visible(RevisionQuery::default().time_range(range), AGENT, &hidden)
                .map(RevisionRecord::backend_ref);
            let mut points = checkpoints
                .query_visible(CheckpointQuery::default().time_range(range), AGENT, &hidden)
                .map(CheckpointRecord::backend_ref);

            assert_eq!(versions.next(), Some(SnapshotBackendRef(2)));
            assert_eq!(points.next(), Some(SnapshotBackendRef(2)));
            // Grant the other record at time 10 and revoke the one at time 11.
            hidden.0.set(SnapshotBackendRef(4));
            for expected in [SnapshotBackendRef(3), SnapshotBackendRef(1)] {
                assert_eq!(versions.next(), Some(expected));
                assert_eq!(points.next(), Some(expected));
            }
            // Restoring access to an earlier record must not move either cursor back.
            hidden.0.set(SnapshotBackendRef(3));
            assert_eq!(versions.next(), None);
            assert_eq!(points.next(), None);
        }

        #[test]
        fn revision_draft_materializes_existing_ids_and_write_contract_is_usable() {
            let draft = RevisionDraft::new(
                ObjectId(3),
                Some(RevisionId(2)),
                time(4),
                USER,
                CONTEXT,
                SnapshotBackendRef(6),
            )
            .with_transaction(TransactionId(7));
            let revision_id = RevisionId::new(31).unwrap();
            let record = draft.into_record(revision_id).unwrap();
            assert_eq!(record.id(), revision_id);
            assert_eq!(record.object_id(), ObjectId(3));
            assert_eq!(record.parent(), Some(RevisionId(2)));
            assert_eq!(record.backend_ref(), SnapshotBackendRef(6));
            assert_eq!(record.transaction_id(), Some(TransactionId(7)));
            assert!(matches!(
                draft.into_record(RevisionId(0)),
                Err(RevisionError::InvalidId)
            ));

            let mut store = RevisionStore::new();
            assert!(RevisionWriteStore::can_append_revision(&store));
            let stored = RevisionWriteStore::append_revision(
                &mut store,
                RevisionDraft::new(
                    ObjectId(10),
                    None,
                    time(5),
                    USER,
                    CONTEXT,
                    SnapshotBackendRef(8),
                ),
            )
            .unwrap();
            let child = |parent, index| {
                RevisionDraft::new(
                    ObjectId(10),
                    Some(parent),
                    time(index as i64),
                    USER,
                    CONTEXT,
                    SnapshotBackendRef(index),
                )
            };
            let mut parent = stored;
            for index in 2..MAX_REVISIONS as u64 {
                parent = store.append_revision(child(parent, index)).unwrap();
            }

            // Invalid parent identifiers are rejected before lookup. A valid
            // but missing parent, including a reference to the pending ID
            // itself, must not consume the last slot or advance the ID sequence.
            let next = parent.0 + 1;
            for invalid in [RevisionId(0), RevisionId(u64::MAX)] {
                assert_eq!(
                    store.append_revision(child(invalid, next)),
                    Err(RevisionError::InvalidId)
                );
                assert_eq!(store.len(), MAX_REVISIONS - 1);
                assert!(store.can_append_revision());
                assert!(store.get(RevisionId(next)).is_none());
            }
            {
                let missing = RevisionId(next);
                assert_eq!(
                    store.append_revision(child(missing, next)),
                    Err(RevisionError::MissingParent)
                );
                assert_eq!(store.len(), MAX_REVISIONS - 1);
                assert!(store.can_append_revision());
                assert!(store.get(RevisionId(next)).is_none());
            }

            let last = store.append_revision(child(parent, next)).unwrap();
            assert_eq!(last, RevisionId(next));
            assert_eq!(store.len(), MAX_REVISIONS);
            assert!(!store.can_append_revision());
            assert_eq!(
                store.append_revision(child(last, next + 1)),
                Err(RevisionError::Capacity)
            );
            // Every link back to the original revision must still be readable.
            let mut cursor = last;
            for index in (stored.0 + 1..=last.0).rev() {
                let record = store.get(cursor).unwrap();
                assert_eq!(record.backend_ref(), SnapshotBackendRef(index));
                cursor = record.parent().unwrap();
                assert_eq!(cursor, RevisionId(index - 1));
            }
            assert_eq!(cursor, stored);
            assert_eq!(store.get(stored).unwrap().parent(), None);
            assert_eq!(store.get(stored).unwrap().object_id(), ObjectId(10));
        }

        #[test]
        fn revision_draft_rejects_invalid_parent_ids_before_materializing() {
            for parent in [RevisionId(0), RevisionId(u64::MAX)] {
                let draft = RevisionDraft::new(
                    ObjectId(3),
                    Some(parent),
                    time(4),
                    USER,
                    CONTEXT,
                    SnapshotBackendRef(6),
                );
                assert_eq!(
                    draft.into_record(RevisionId(31)),
                    Err(RevisionError::InvalidId)
                );
            }
        }

        #[test]
        fn sandbox_diff_checks_both_revisions_before_reporting_content_changes() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            let object = ObjectId(13);
            let saved = RevisionId(1);
            let live = RevisionId(2);
            let bytes = "凪".as_bytes();
            sandbox.register_object(object, saved, bytes).unwrap();
            let snapshot = sandbox
                .capture(
                    CheckpointScope::Document,
                    &[CheckpointObject::new(object, saved)],
                )
                .unwrap();
            sandbox.update_object(object, live, bytes).unwrap();
            assert_eq!(
                sandbox.compare(snapshot, object, Some(live), saved),
                Ok(DiffSummary::Unchanged)
            );
            for stale in [None, Some(saved)] {
                assert_eq!(
                    sandbox.compare(snapshot, object, stale, saved),
                    Err(DiffError::BackendFailure)
                );
            }
            for (reference, id, target) in [
                (SnapshotBackendRef(99), object, saved),
                (snapshot, ObjectId(14), saved),
                (snapshot, object, live),
            ] {
                assert_eq!(
                    sandbox.compare(reference, id, Some(live), target),
                    Err(DiffError::MissingRevision)
                );
            }

            // Simulate deletion after capture while retaining the snapshot.
            sandbox.objects.fill(None);
            assert_eq!(
                sandbox.compare(snapshot, object, Some(live), saved),
                Err(DiffError::BackendFailure)
            );
            assert_eq!(
                sandbox.compare(snapshot, object, None, saved),
                Ok(DiffSummary::MissingCurrent { target_bytes: 3 })
            );
        }

        #[test]
        fn sandbox_diff_provider_is_permission_gated_and_returns_summary_only() {
            struct AllowDiff;
            impl DiffAccessPolicy for AllowDiff {
                fn can_compare(&self, _viewer: Actor, _object: ObjectId) -> bool {
                    true
                }
            }
            struct DenyDiff;
            impl DiffAccessPolicy for DenyDiff {
                fn can_compare(&self, _viewer: Actor, _object: ObjectId) -> bool {
                    false
                }
            }
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(4), RevisionId(1), b"old")
                .unwrap();
            let snapshot = sandbox
                .capture(
                    CheckpointScope::Document,
                    &[CheckpointObject::new(ObjectId(4), RevisionId(1))],
                )
                .unwrap();
            sandbox
                .update_object(ObjectId(4), RevisionId(2), b"new")
                .unwrap();
            assert_eq!(
                compare_with_policy(
                    &sandbox,
                    &AllowDiff,
                    USER,
                    snapshot,
                    ObjectId(4),
                    Some(RevisionId(2)),
                    RevisionId(1),
                ),
                Ok(DiffSummary::Changed {
                    current_bytes: 3,
                    target_bytes: 3,
                })
            );
            assert_eq!(
                compare_with_policy(
                    &sandbox,
                    &DenyDiff,
                    USER,
                    snapshot,
                    ObjectId(4),
                    Some(RevisionId(2)),
                    RevisionId(1),
                ),
                Err(DiffError::PermissionDenied)
            );
        }

        #[test]
        fn copy_restore_reserves_space_for_all_items_before_creating_the_first_copy() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let ids = [ObjectId(1), ObjectId(2)];
            for (id, bytes) in ids.into_iter().zip([b"first".as_slice(), b"second"]) {
                sandbox.register_object(id, RevisionId(1), bytes).unwrap();
            }
            let checkpoint = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &ids,
                false,
                1,
            );
            for id in ids {
                sandbox
                    .update_object(id, RevisionId(2), b"current")
                    .unwrap();
            }
            for id in 3..MAX_SANDBOX_OBJECTS as u64 {
                sandbox
                    .register_object(ObjectId(id), RevisionId(1), b"occupied")
                    .unwrap();
            }
            assert_eq!(sandbox.object_count(), MAX_SANDBOX_OBJECTS - 1);

            // Neither a partial copy nor a consumed ID is expected on a capacity refusal.
            let next = ObjectId(100);
            sandbox.set_next_copy_object_for_test(next.0);
            for selected in [&ids[..], &ids[1..]] {
                let plan = build_plan(
                    checkpoints.get(checkpoint).unwrap(),
                    &mut activity,
                    RestoreMode::AsCopy,
                    selected,
                    &ids.map(|id| CurrentObjectRevision::new(id, RevisionId(2))),
                );
                let outcome = execute_restore(
                    plan.confirm(USER, true).unwrap(),
                    time(13),
                    &AllowRestore,
                    &mut checkpoints,
                    &mut sandbox,
                    &mut activity,
                )
                .unwrap();
                let event = activity.get(outcome.event_id()).unwrap();
                assert_eq!(event.result(), outcome.result());
                assert!(event.sources().eq(selected.iter().copied()));
                assert_eq!(outcome.recovery_checkpoint(), None);
                if selected.len() == 2 {
                    assert_eq!(outcome.result(), EventResult::Failed(FailureCode::Capacity));
                    assert_eq!(sandbox.object_count(), MAX_SANDBOX_OBJECTS - 1);
                    assert_eq!(outcome.created_objects().next(), None);
                    assert_eq!(event.targets().next(), None);
                    assert_eq!(sandbox.current_revision(next), None);
                } else {
                    assert_eq!(outcome.result(), EventResult::Succeeded);
                    assert_eq!(sandbox.object_count(), MAX_SANDBOX_OBJECTS);
                    assert!(outcome.created_objects().eq([next]));
                    assert!(event.targets().eq([next]));
                    assert_eq!(sandbox.object_bytes(next), Some(b"second".as_slice()));
                }
                for id in ids {
                    assert_eq!(sandbox.current_revision(id), Some(RevisionId(2)));
                    assert_eq!(sandbox.object_bytes(id), Some(b"current".as_slice()));
                }
            }
        }

        #[test]
        fn pinned_checkpoints_survive_bounded_retention() {
            use crate::activity::{AuthorityRef, IntentId};

            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let make_draft = |id: u64, seconds: i64| {
                CheckpointDraft::new(
                    time(seconds),
                    USER,
                    CONTEXT,
                    CheckpointScope::Document,
                    CheckpointOrigin::User,
                    CheckpointReason::UserRequested,
                    SnapshotBackendRef(id),
                )
                .with_object(CheckpointObject::new(ObjectId(1), RevisionId(id)))
                .unwrap()
            };
            let pinned = store.create(make_draft(1, 0), &mut activity).unwrap().0;
            store
                .set_pinned(
                    pin_request(pinned, true, 0),
                    &AllowCheckpointPin,
                    &mut activity,
                )
                .unwrap();
            let mut create = |id, seconds| {
                store
                    .create(make_draft(id, seconds), &mut activity)
                    .unwrap()
                    .0
            };
            let oldest = create(2, 1);
            let newer = create(3, 3);
            let tied = create(4, 2);
            for id in 5..=MAX_CHECKPOINTS as u64 {
                create(id, id as i64);
            }
            // Reuse the earliest unpinned slot with the same timestamp as a later
            // slot. The next eviction must use the smaller ID, not slot order.
            let replacement = create(MAX_CHECKPOINTS as u64 + 1, 2);
            assert!(store.get(oldest).is_none());
            assert!(store.get(tied).is_some());
            assert_eq!(store.len(), MAX_CHECKPOINTS);

            let next = make_draft(replacement.0 + 1, 100);
            let invalid = next.with_provenance(Provenance::Delegated {
                requested_by: USER,
                originating_intent: IntentId(1),
                delegated_authority: AuthorityRef(0),
            });
            let before = activity.len();
            assert!(activity.can_append());
            assert_eq!(
                store.create(invalid, &mut activity),
                Err(CheckpointError::Activity(
                    ActivityError::InvalidAuthorityReference
                ))
            );
            assert_eq!(activity.len(), before);
            assert_eq!(store.len(), MAX_CHECKPOINTS);
            for id in 3..=replacement.0 {
                assert_eq!(
                    store.get(CheckpointId(id)).unwrap().backend_ref(),
                    SnapshotBackendRef(id)
                );
            }

            let (id, event) = store.create(next, &mut activity).unwrap();
            assert_eq!(id, CheckpointId(replacement.0 + 1));
            assert_eq!(activity.len(), before + 1);
            assert_eq!(activity.get(event).unwrap().checkpoint_after(), Some(id));
            assert_eq!(store.get(id), Some(&next.into_record(id).unwrap()));
            assert!(store.get(tied).is_none());
            assert!(store.get(newer).is_some());
            assert!(store.get(replacement).is_some());
            assert_eq!(store.len(), MAX_CHECKPOINTS);
            assert!(store.get(pinned).unwrap().is_pinned());
            assert_eq!(
                store
                    .query(CheckpointQuery::default().pinned_only())
                    .count(),
                1
            );
        }

        #[test]
        fn pin_and_unpin_roll_back_if_the_ledger_rejects_the_event() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let object = ObjectId(6);
            sandbox
                .register_object(object, RevisionId(1), b"state")
                .unwrap();
            let id = add_checkpoint(&mut sandbox, &mut store, &mut activity, &[object], false, 1);

            for (pinned, action) in [
                (true, ActionKind::CheckpointPinned),
                (false, ActionKind::CheckpointUnpinned),
            ] {
                let before = *store.get(id).unwrap();
                assert_ne!(before.is_pinned(), pinned);
                let count = activity.len();
                assert!(activity.can_append());
                // The pin policy allows the request, but the Activity ledger
                // rejects a direct agent event lacking delegation provenance.
                let invalid = CheckpointPinRequest {
                    actor: AGENT,
                    ..pin_request(id, pinned, 2)
                };
                assert_eq!(
                    store.set_pinned(invalid, &AllowCheckpointPin, &mut activity),
                    Err(CheckpointError::Activity(
                        ActivityError::MissingDelegationProvenance
                    ))
                );
                assert_eq!(store.get(id), Some(&before));
                assert_eq!(activity.len(), count);

                let retry = store
                    .set_pinned(
                        pin_request(id, pinned, 3),
                        &AllowCheckpointPin,
                        &mut activity,
                    )
                    .unwrap();
                let CheckpointPinChange::Changed(event) = retry else {
                    panic!("a rejected change must remain retryable");
                };
                assert_eq!(activity.len(), count + 1);
                assert_eq!(activity.get(event).unwrap().action(), action);
                assert_eq!(store.get(id).unwrap().is_pinned(), pinned);
            }
        }

        #[test]
        fn pin_and_unpin_are_authorized_and_recorded_as_activity() {
            struct DenyPin;
            impl CheckpointMutationPolicy for DenyPin {
                fn can_change_pin(
                    &self,
                    _actor: Actor,
                    _checkpoint: &CheckpointRecord,
                    _pinned: bool,
                ) -> bool {
                    false
                }
            }

            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(6), RevisionId(1), b"state")
                .unwrap();
            let mut store = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut store,
                &mut activity,
                &[ObjectId(6)],
                false,
                1,
            );
            let pinned = store
                .set_pinned(pin_request(id, true, 2), &AllowCheckpointPin, &mut activity)
                .unwrap();
            let CheckpointPinChange::Changed(pin_event) = pinned else {
                panic!("pin must change an unpinned checkpoint");
            };
            assert!(store.get(id).unwrap().is_pinned());
            assert_eq!(
                activity.get(pin_event).unwrap().action(),
                ActionKind::CheckpointPinned
            );
            assert_eq!(
                store.set_pinned(pin_request(id, true, 3), &AllowCheckpointPin, &mut activity,),
                Ok(CheckpointPinChange::Unchanged)
            );
            let unpinned = store
                .set_pinned(
                    pin_request(id, false, 4),
                    &AllowCheckpointPin,
                    &mut activity,
                )
                .unwrap();
            let CheckpointPinChange::Changed(unpin_event) = unpinned else {
                panic!("unpin must change the pinned checkpoint");
            };
            assert!(!store.get(id).unwrap().is_pinned());
            assert_eq!(
                activity.get(unpin_event).unwrap().action(),
                ActionKind::CheckpointUnpinned
            );
            assert_eq!(
                store.set_pinned(pin_request(id, true, 5), &DenyPin, &mut activity,),
                Err(CheckpointError::PermissionDenied)
            );
            assert!(!store.get(id).unwrap().is_pinned());
            assert_eq!(
                activity
                    .query(ActivityQuery::default().checkpoint(id))
                    .filter(|event| matches!(
                        event.action(),
                        ActionKind::CheckpointPinned | ActionKind::CheckpointUnpinned
                    ))
                    .count(),
                2
            );
            while activity.can_append() {
                activity
                    .append(ActivityDraft::new(
                        time(6),
                        USER,
                        CONTEXT,
                        ActionKind::ObjectAccessed,
                    ))
                    .unwrap();
            }
            assert_eq!(
                store.set_pinned(pin_request(id, true, 7), &AllowCheckpointPin, &mut activity,),
                Err(CheckpointError::Capacity)
            );
            assert!(!store.get(id).unwrap().is_pinned());
        }

        #[test]
        fn restore_requires_activity_space_before_touching_the_backend() {
            for (mode, slots) in [
                (RestoreMode::InPlace, 0),
                (RestoreMode::InPlace, 1),
                (RestoreMode::InPlace, 2),
                (RestoreMode::AsCopy, 1),
            ] {
                let object = ObjectId(12);
                let mut sandbox = InMemoryRestoreSandbox::new();
                let mut store = CheckpointStore::new();
                let mut activity = ActivityLedger::new();
                sandbox
                    .register_object(object, RevisionId(1), b"saved")
                    .unwrap();
                let id =
                    add_checkpoint(&mut sandbox, &mut store, &mut activity, &[object], false, 1);
                sandbox
                    .update_object(object, RevisionId(2), b"live")
                    .unwrap();
                let plan = build_plan(
                    store.get(id).unwrap(),
                    &mut activity,
                    mode,
                    &[object],
                    &[CurrentObjectRevision::new(object, RevisionId(2))],
                );
                let parent = plan.plan_event_id();
                let next_snapshot = sandbox.next_snapshot;
                while activity.remaining_capacity() > slots {
                    activity
                        .append(ActivityDraft::new(
                            time(13),
                            USER,
                            CONTEXT,
                            ActionKind::ObjectAccessed,
                        ))
                        .unwrap();
                }
                let result = execute_restore(
                    plan.confirm(USER, true).unwrap(),
                    time(14),
                    &AllowRestore,
                    &mut store,
                    &mut sandbox,
                    &mut activity,
                );
                assert_eq!(activity.remaining_capacity(), 0);
                if slots < 2 && mode == RestoreMode::InPlace {
                    assert_eq!(store.len(), 1);
                    assert_eq!(sandbox.next_snapshot, next_snapshot);
                    assert_eq!(sandbox.object_count(), 1);
                    assert_eq!(sandbox.object_bytes(object), Some(b"live".as_slice()));
                    assert_eq!(sandbox.current_revision(object), Some(RevisionId(2)));
                    if slots == 0 {
                        assert_eq!(result, Err(RestoreError::Capacity));
                        continue;
                    }
                    // One slot can record the refusal but cannot also save a recovery point.
                    let outcome = result.unwrap();
                    assert!(!outcome.backend_executed());
                    assert_eq!(outcome.recovery_checkpoint(), None);
                    assert_eq!(outcome.result(), EventResult::Failed(FailureCode::Capacity));
                    let event = activity.get(outcome.event_id()).unwrap();
                    assert_eq!(event.action(), ActionKind::RestoreFailed);
                    assert_eq!(event.result(), outcome.result());
                    assert_eq!(event.causal_parent(), Some(CausalParent(parent)));
                    continue;
                }

                let outcome = result.unwrap();
                assert!(outcome.backend_executed());
                assert_eq!(outcome.result(), EventResult::Succeeded);
                let event = activity.get(outcome.event_id()).unwrap();
                assert_eq!(event.action(), ActionKind::RestoreApplied);
                assert_eq!(event.checkpoint_after(), Some(id));
                assert_eq!(event.causal_parent(), Some(CausalParent(parent)));
                let restored = match mode {
                    RestoreMode::InPlace => {
                        let recovery = outcome.recovery_checkpoint().unwrap();
                        assert_eq!(event.checkpoint_before(), Some(recovery));
                        let prior = store.get(recovery).unwrap().object(object).unwrap();
                        assert_eq!(prior.revision_id(), RevisionId(2));
                        object
                    }
                    RestoreMode::AsCopy => {
                        assert_eq!(outcome.recovery_checkpoint(), None);
                        assert_eq!(store.len(), 1);
                        assert_eq!(sandbox.object_bytes(object), Some(b"live".as_slice()));
                        outcome.created_objects().next().unwrap()
                    }
                };
                assert_eq!(sandbox.object_bytes(restored), Some(b"saved".as_slice()));
            }
        }

        #[test]
        fn restore_plan_is_preview_only_supports_partial_workspace_and_copy_mode() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            for id in [ObjectId(1), ObjectId(2)] {
                sandbox.register_object(id, RevisionId(1), b"old").unwrap();
            }
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let checkpoint_id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[ObjectId(1), ObjectId(2)],
                false,
                1,
            );
            sandbox
                .update_object(ObjectId(1), RevisionId(2), b"new")
                .unwrap();
            sandbox
                .update_object(ObjectId(2), RevisionId(2), b"new")
                .unwrap();
            let current = [
                CurrentObjectRevision::new(ObjectId(1), RevisionId(2)),
                CurrentObjectRevision::new(ObjectId(2), RevisionId(2)),
            ];
            let plan = build_plan(
                checkpoints.get(checkpoint_id).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &[ObjectId(1)],
                &current,
            );
            assert_eq!(plan.item_count(), 1);
            assert_eq!(sandbox.object_bytes(ObjectId(1)), Some(b"new".as_slice()));
            let mut preview = [0; 512];
            let length = render_restore_plan(
                &plan,
                UserLocale::EnUs,
                RestoreBackendAvailability::Unavailable,
                &mut preview,
            )
            .unwrap();
            assert!(core::str::from_utf8(&preview[..length])
                .unwrap()
                .contains("Preview only"));
            assert_eq!(
                plan.confirm(USER, false),
                Err(RestoreError::ExternalEffectsNotAcknowledged)
            );
            let copy_plan = build_plan(
                checkpoints.get(checkpoint_id).unwrap(),
                &mut activity,
                RestoreMode::AsCopy,
                &[ObjectId(1)],
                &current,
            );
            assert_eq!(copy_plan.mode(), RestoreMode::AsCopy);
            assert_eq!(
                copy_plan.confirm(AGENT, true),
                Err(RestoreError::HumanConfirmationRequired)
            );
        }

        #[test]
        fn restore_preview_identifies_checkpoint_scope_requester_and_transaction() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(7), RevisionId(1), b"saved")
                .unwrap();
            let snapshot = sandbox
                .capture(
                    CheckpointScope::Transaction,
                    &[CheckpointObject::new(ObjectId(7), RevisionId(1))],
                )
                .unwrap();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let draft = CheckpointDraft::new(
                time(11),
                USER,
                CONTEXT,
                CheckpointScope::Transaction,
                CheckpointOrigin::User,
                CheckpointReason::TransactionBoundary,
                snapshot,
            )
            .with_object(CheckpointObject::new(ObjectId(7), RevisionId(1)))
            .unwrap()
            .with_transaction(TransactionId(55));
            let checkpoint_id = checkpoints.create(draft, &mut activity).unwrap().0;
            let plan = prepare_restore_plan(
                RestorePlanRequest {
                    id: RestorePlanId(5),
                    checkpoint: checkpoints.get(checkpoint_id).unwrap(),
                    actor: USER,
                    provenance: Provenance::Direct {
                        originating_intent: None,
                    },
                    context: CONTEXT,
                    created_at: time(12),
                    mode: RestoreMode::AsCopy,
                    selected_objects: &[ObjectId(7)],
                    current: &[CurrentObjectRevision::new(ObjectId(7), RevisionId(2))],
                    correlation: CorrelationId(77),
                },
                &mut activity,
            )
            .unwrap();

            let mut en = [0; 1024];
            let length = render_restore_plan(
                &plan,
                UserLocale::EnUs,
                RestoreBackendAvailability::NagiTarget,
                &mut en,
            )
            .unwrap();
            let en = core::str::from_utf8(&en[..length]).unwrap();
            assert!(en.contains("Checkpoint: #1\n"));
            assert!(en.contains("Scope: Transaction\n"));
            assert!(en.contains("Requested by: User #8\n"));
            assert!(en.contains("Transaction: #55\n"));

            let mut ja = [0; 1024];
            let length = render_restore_plan(
                &plan,
                UserLocale::JaJp,
                RestoreBackendAvailability::NagiTarget,
                &mut ja,
            )
            .unwrap();
            let ja = core::str::from_utf8(&ja[..length]).unwrap();
            assert!(ja.contains("チェックポイント: #1\n"));
            assert!(ja.contains("範囲: トランザクション\n"));
            assert!(ja.contains("復元を依頼した実行者: ユーザー #8\n"));
            assert!(ja.contains("トランザクション: #55\n"));
            assert!(ja.contains("オブジェクト #7 のコピー（checkpoint revision 1）\n"));
        }

        #[test]
        fn restore_preview_matches_execution_for_every_nonempty_selection() {
            let ids = [ObjectId(7), ObjectId(42), ObjectId(3), ObjectId(19)];
            for mode in [RestoreMode::InPlace, RestoreMode::AsCopy] {
                for mask in 1..(1 << ids.len()) {
                    // Select in reverse capture order to expose positional lookups.
                    let selected: std::vec::Vec<_> = (0..ids.len())
                        .rev()
                        .filter(|i| mask & (1 << i) != 0)
                        .map(|i| ids[i])
                        .collect();
                    check_restore_preview(ids, mode, &selected);
                }
            }
        }

        fn check_restore_preview(ids: [ObjectId; 4], mode: RestoreMode, selected: &[ObjectId]) {
            let saved: [&[u8]; 4] = [b"", b"saved", b"\0\xff", "凪".as_bytes()];
            let live: [&[u8]; 4] = [b"one", b"two", b"three", b"four"];
            let objects = ids.map(|id| CheckpointObject::new(id, RevisionId(100 + id.0)));
            let current = ids.map(|id| CurrentObjectRevision::new(id, RevisionId(200 + id.0)));
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            for (i, id) in ids.iter().copied().enumerate() {
                sandbox
                    .register_object(id, objects[i].revision_id(), saved[i])
                    .unwrap();
            }
            let snapshot = sandbox
                .capture(CheckpointScope::Workspace, &objects)
                .unwrap();
            let mut draft = CheckpointDraft::new(
                time(1),
                USER,
                CONTEXT,
                CheckpointScope::Workspace,
                CheckpointOrigin::User,
                CheckpointReason::UserRequested,
                snapshot,
            );
            for (i, id) in ids.iter().copied().enumerate() {
                draft = draft.with_object(objects[i]).unwrap();
                sandbox
                    .update_object(id, current[i].revision_id, live[i])
                    .unwrap();
            }
            let checkpoint = checkpoints.create(draft, &mut activity).unwrap().0;
            let plan = build_plan(
                checkpoints.get(checkpoint).unwrap(),
                &mut activity,
                mode,
                selected,
                &current,
            );
            let mut buffer = [0; 1024];
            let len = render_restore_plan(
                &plan,
                UserLocale::EnUs,
                RestoreBackendAvailability::HostInMemorySandbox,
                &mut buffer,
            )
            .unwrap();
            let preview = core::str::from_utf8(&buffer[..len]).unwrap();
            let count = std::format!("Affected objects: {}", selected.len());
            assert!(preview.lines().any(|line| line == count));
            for (i, id) in ids.iter().copied().enumerate() {
                assert_eq!(sandbox.current_revision(id), Some(current[i].revision_id));
                assert_eq!(sandbox.object_bytes(id), Some(live[i]));
            }
            let items: std::vec::Vec<_> = plan.items().collect();
            assert_eq!(items.len(), selected.len());
            let mut rows = preview.lines().filter(|line| {
                line.starts_with("Object #") || line.starts_with("Copy of object #")
            });
            for (item, &id) in items.iter().zip(selected) {
                let i = ids.iter().position(|&object| object == id).unwrap();
                assert_eq!(item.object_id(), id);
                assert_eq!(item.current_revision(), Some(current[i].revision_id));
                assert_eq!(item.target_revision(), objects[i].revision_id());
                let row = match mode {
                    RestoreMode::InPlace => std::format!(
                        "Object #{}: current revision {} -> checkpoint revision {}",
                        id.0,
                        current[i].revision_id.0,
                        objects[i].revision_id().0
                    ),
                    RestoreMode::AsCopy => std::format!(
                        "Copy of object #{} from checkpoint revision {}",
                        id.0,
                        objects[i].revision_id().0
                    ),
                };
                assert_eq!(rows.next(), Some(row.as_str()));
            }
            assert_eq!(rows.next(), None);

            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(
                outcome.result(),
                EventResult::Succeeded,
                "{mode:?} {selected:?}"
            );
            assert_eq!(
                outcome.recovery_checkpoint().is_some(),
                mode == RestoreMode::InPlace
            );
            let mut copies = outcome.created_objects();
            for item in items {
                let i = ids.iter().position(|&id| id == item.object_id()).unwrap();
                let destination = match mode {
                    RestoreMode::InPlace => item.object_id(),
                    RestoreMode::AsCopy => copies.next().unwrap(),
                };
                assert_eq!(
                    sandbox.current_revision(destination),
                    Some(item.target_revision())
                );
                assert_eq!(sandbox.object_bytes(destination), Some(saved[i]));
            }
            assert_eq!(copies.next(), None);
            assert_eq!(
                sandbox.object_count(),
                ids.len() + outcome.created_objects().count()
            );
            for (i, id) in ids.iter().copied().enumerate() {
                if mode == RestoreMode::AsCopy || !selected.contains(&id) {
                    assert_eq!(sandbox.current_revision(id), Some(current[i].revision_id));
                    assert_eq!(sandbox.object_bytes(id), Some(live[i]));
                }
            }
        }

        #[test]
        fn mock_restore_success_updates_state_and_records_restore_activity() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(9), RevisionId(1), b"before")
                .unwrap();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[ObjectId(9)],
                false,
                1,
            );
            sandbox
                .update_object(ObjectId(9), RevisionId(2), b"after")
                .unwrap();
            let current = [CurrentObjectRevision::new(ObjectId(9), RevisionId(2))];
            let plan = build_plan(
                checkpoints.get(id).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &[ObjectId(9)],
                &current,
            );
            let plan_event_id = plan.plan_event_id();
            let confirmation = plan.confirm(USER, true).unwrap();
            let outcome = execute_restore(
                confirmation,
                time(13),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(outcome.result(), EventResult::Succeeded);
            assert_eq!(sandbox.current_revision(ObjectId(9)), Some(RevisionId(1)));
            assert_eq!(
                sandbox.object_bytes(ObjectId(9)),
                Some(b"before".as_slice())
            );
            let recovery_id = outcome.recovery_checkpoint().unwrap();
            let recovery = checkpoints.get(recovery_id).unwrap();
            assert_eq!(recovery.reason(), CheckpointReason::AutomaticHistory);
            assert_eq!(
                recovery.object(ObjectId(9)).unwrap().revision_id(),
                RevisionId(2)
            );
            let event = activity.get(outcome.event_id()).unwrap();
            assert_eq!(event.action(), ActionKind::RestoreApplied);
            assert_eq!(event.checkpoint_before(), Some(recovery_id));
            assert_eq!(event.checkpoint_after(), Some(id));
            assert_eq!(event.causal_parent(), Some(CausalParent(plan_event_id)));
            let mut rendered = [0; 192];
            let rendered_len =
                crate::view::render_restore_outcome(outcome, UserLocale::EnUs, &mut rendered)
                    .unwrap();
            let rendered = core::str::from_utf8(&rendered[..rendered_len]).unwrap();
            assert!(rendered.contains("Host in-memory sandbox"));
            assert!(rendered.contains("not target restore"));
            assert!(rendered.contains("Recovery checkpoint #"));

            let rollback_plan = build_plan(
                recovery,
                &mut activity,
                RestoreMode::InPlace,
                &[ObjectId(9)],
                &[CurrentObjectRevision::new(ObjectId(9), RevisionId(1))],
            );
            let rollback = execute_restore(
                rollback_plan.confirm(USER, true).unwrap(),
                time(14),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(rollback.result(), EventResult::Succeeded);
            assert_eq!(sandbox.current_revision(ObjectId(9)), Some(RevisionId(2)));
            assert_eq!(sandbox.object_bytes(ObjectId(9)), Some(b"after".as_slice()));
        }

        #[test]
        fn in_place_restore_indexes_all_eight_targets_in_one_activity_event() {
            let ids: [ObjectId; MAX_RESTORE_ITEMS] =
                core::array::from_fn(|index| ObjectId(index as u64 + 1));
            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            for id in ids {
                sandbox
                    .register_object(id, RevisionId(1), b"saved")
                    .unwrap();
            }
            let checkpoint = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &ids,
                false,
                1,
            );
            for id in ids {
                sandbox
                    .update_object(id, RevisionId(2), b"current")
                    .unwrap();
            }
            let plan = build_plan(
                checkpoints.get(checkpoint).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &ids,
                &ids.map(|id| CurrentObjectRevision::new(id, RevisionId(2))),
            );
            let preview = plan.plan_event_id();
            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();

            assert_eq!(outcome.result(), EventResult::Succeeded);
            let event = activity.get(outcome.event_id()).unwrap();
            assert_eq!(event.action(), ActionKind::RestoreApplied);
            assert_eq!(event.causal_parent(), Some(CausalParent(preview)));
            assert_eq!(event.checkpoint_after(), Some(checkpoint));
            assert!(
                event.targets().eq(ids),
                "expected all eight restore targets"
            );
            for id in ids {
                assert_eq!(sandbox.object_bytes(id), Some(b"saved".as_slice()));
                let query = crate::activity::ActivityQuery::default()
                    .action(ActionKind::RestoreApplied)
                    .target(id);
                assert!(activity
                    .query(query)
                    .map(|entry| entry.id())
                    .eq([event.id()]));
            }
        }

        #[test]
        fn interrupted_in_place_restore_recovers_the_pre_attempt_workspace() {
            let objects = [ObjectId(10), ObjectId(11)];
            let archived = [b"archived first".as_slice(), b"archived second".as_slice()];
            let pre_attempt = [b"current first".as_slice(), b"current second".as_slice()];
            let mut sandbox = InMemoryRestoreSandbox::new();
            for (id, bytes) in objects.into_iter().zip(archived) {
                sandbox.register_object(id, RevisionId(1), bytes).unwrap();
            }
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let target = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &objects,
                false,
                10,
            );
            for (id, bytes) in objects.into_iter().zip(pre_attempt) {
                sandbox.update_object(id, RevisionId(2), bytes).unwrap();
            }

            let plan = build_plan(
                checkpoints.get(target).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &objects,
                &objects.map(|id| CurrentObjectRevision::new(id, RevisionId(2))),
            );
            sandbox.fail_after(Some(1));
            let interrupted = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(
                interrupted.result(),
                EventResult::Partial {
                    succeeded: 1,
                    failed: 1,
                }
            );
            assert_eq!(sandbox.object_bytes(objects[0]), Some(archived[0]));
            assert_eq!(sandbox.object_bytes(objects[1]), Some(pre_attempt[1]));
            let recovery_id = interrupted.recovery_checkpoint().unwrap();
            let failure = activity.get(interrupted.event_id()).unwrap();
            assert_eq!(failure.action(), ActionKind::RestoreFailed);
            assert_eq!(failure.checkpoint_before(), Some(recovery_id));
            assert_eq!(failure.checkpoint_after(), None);

            let recovery = checkpoints.get(recovery_id).unwrap();
            for id in objects {
                assert_eq!(recovery.object(id).unwrap().revision_id(), RevisionId(2));
            }
            let current = [
                CurrentObjectRevision::new(objects[0], RevisionId(1)),
                CurrentObjectRevision::new(objects[1], RevisionId(2)),
            ];
            let recovery_plan = build_plan(
                recovery,
                &mut activity,
                RestoreMode::InPlace,
                &objects,
                &current,
            );
            let recovery_plan_event = recovery_plan.plan_event_id();
            sandbox.fail_after(None);
            let resumed = execute_restore(
                recovery_plan.confirm(USER, true).unwrap(),
                time(14),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(resumed.result(), EventResult::Succeeded);
            for (id, bytes) in objects.into_iter().zip(pre_attempt) {
                assert_eq!(sandbox.current_revision(id), Some(RevisionId(2)));
                assert_eq!(sandbox.object_bytes(id), Some(bytes));
            }
            let restored = activity.get(resumed.event_id()).unwrap();
            assert_eq!(restored.action(), ActionKind::RestoreApplied);
            assert_eq!(restored.checkpoint_after(), Some(recovery_id));
            assert_eq!(
                restored.causal_parent(),
                Some(CausalParent(recovery_plan_event))
            );
        }

        #[test]
        fn stale_state_and_permission_denial_do_not_claim_restore_success() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(4), RevisionId(1), b"old")
                .unwrap();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[ObjectId(4)],
                false,
                1,
            );
            sandbox
                .update_object(ObjectId(4), RevisionId(2), b"new")
                .unwrap();
            let current = [CurrentObjectRevision::new(ObjectId(4), RevisionId(2))];
            let stale_plan = build_plan(
                checkpoints.get(id).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &[ObjectId(4)],
                &current,
            );
            sandbox
                .update_object(ObjectId(4), RevisionId(3), b"changed again")
                .unwrap();
            let stale = execute_restore(
                stale_plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(stale.result(), EventResult::Failed(FailureCode::StaleState));
            assert_eq!(
                sandbox.object_bytes(ObjectId(4)),
                Some(b"changed again".as_slice())
            );

            let current = [CurrentObjectRevision::new(ObjectId(4), RevisionId(3))];
            let snapshots = sandbox.snapshots.iter().flatten().count();
            let saved = checkpoints.len();
            for mode in [RestoreMode::InPlace, RestoreMode::AsCopy] {
                let denied_plan = build_plan(
                    checkpoints.get(id).unwrap(),
                    &mut activity,
                    mode,
                    &[ObjectId(4)],
                    &current,
                );
                let events = activity.len();
                let denied = execute_restore(
                    denied_plan.confirm(USER, true).unwrap(),
                    time(14),
                    &DenyRestore,
                    &mut checkpoints,
                    &mut sandbox,
                    &mut activity,
                )
                .unwrap();
                assert_eq!(
                    denied.result(),
                    EventResult::Failed(FailureCode::PermissionDenied)
                );
                assert!(!denied.backend_executed());
                assert_eq!(denied.recovery_checkpoint(), None);
                assert_eq!(denied.created_objects().next(), None);
                assert_eq!(sandbox.snapshots.iter().flatten().count(), snapshots);
                assert_eq!(checkpoints.len(), saved);
                assert_eq!(sandbox.object_count(), 1);
                assert_eq!(sandbox.current_revision(ObjectId(4)), Some(RevisionId(3)));
                assert_eq!(
                    sandbox.object_bytes(ObjectId(4)),
                    Some(b"changed again".as_slice())
                );
                assert_eq!(activity.len(), events + 1);
                let event = activity.get(denied.event_id()).unwrap();
                assert_eq!(event.action(), ActionKind::RestoreFailed);
                assert_eq!(event.result(), denied.result());
                assert_eq!(event.checkpoint_before(), None);
            }
        }

        #[test]
        fn late_edit_to_last_item_prevents_the_entire_in_place_restore() {
            struct ConcurrentEdit<'a>(&'a mut InMemoryRestoreSandbox);
            impl RestoreBackend for ConcurrentEdit<'_> {
                fn kind(&self) -> RestoreBackendKind {
                    self.0.kind()
                }

                fn capture_before_restore(
                    &mut self,
                    plan: &RestorePlan,
                ) -> Result<SnapshotBackendRef, FailureCode> {
                    self.0.capture_before_restore(plan)
                }

                fn execute(&mut self, plan: &RestorePlan) -> RestoreBackendResult {
                    // The recovery checkpoint is already recorded, but no item has been written.
                    let last = plan.items().last().unwrap().object_id();
                    self.0
                        .update_object(last, RevisionId(3), b"concurrent edit")
                        .unwrap();
                    self.0.execute(plan)
                }
            }

            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let ids = [ObjectId(4), ObjectId(9)];
            for id in ids {
                sandbox
                    .register_object(id, RevisionId(1), b"saved")
                    .unwrap();
            }
            let checkpoint = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &ids,
                false,
                1,
            );
            for id in ids {
                sandbox
                    .update_object(id, RevisionId(2), b"current")
                    .unwrap();
            }
            let plan = build_plan(
                checkpoints.get(checkpoint).unwrap(),
                &mut activity,
                RestoreMode::InPlace,
                &ids,
                &ids.map(|id| CurrentObjectRevision::new(id, RevisionId(2))),
            );
            let preview = plan.plan_event_id();
            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(13),
                &AllowRestore,
                &mut checkpoints,
                &mut ConcurrentEdit(&mut sandbox),
                &mut activity,
            )
            .unwrap();

            assert_eq!(
                outcome.result(),
                EventResult::Failed(FailureCode::StaleState)
            );
            assert_eq!(sandbox.current_revision(ids[0]), Some(RevisionId(2)));
            assert_eq!(sandbox.object_bytes(ids[0]), Some(b"current".as_slice()));
            assert_eq!(sandbox.current_revision(ids[1]), Some(RevisionId(3)));
            assert_eq!(
                sandbox.object_bytes(ids[1]),
                Some(b"concurrent edit".as_slice())
            );
            let recovery = checkpoints
                .get(outcome.recovery_checkpoint().unwrap())
                .unwrap();
            for id in ids {
                assert_eq!(recovery.object(id).unwrap().revision_id(), RevisionId(2));
            }
            let event = activity.get(outcome.event_id()).unwrap();
            assert_eq!(event.action(), ActionKind::RestoreFailed);
            assert_eq!(event.result(), outcome.result());
            assert_eq!(event.causal_parent(), Some(CausalParent(preview)));
            assert_eq!(event.checkpoint_before(), Some(recovery.id()));
            assert_eq!(event.checkpoint_after(), None);
            assert!(event.targets().eq(ids));
        }

        #[test]
        fn sandbox_supports_restore_as_copy_and_reports_partial_failure() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            for id in [ObjectId(20), ObjectId(21)] {
                sandbox
                    .register_object(id, RevisionId(1), b"snapshot")
                    .unwrap();
            }
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[ObjectId(20), ObjectId(21)],
                false,
                1,
            );
            let current = [
                CurrentObjectRevision::new(ObjectId(20), RevisionId(1)),
                CurrentObjectRevision::new(ObjectId(21), RevisionId(1)),
            ];
            let copy_plan = build_plan(
                checkpoints.get(id).unwrap(),
                &mut activity,
                RestoreMode::AsCopy,
                &[ObjectId(20)],
                &current,
            );
            let before = sandbox.object_count();
            let copied = execute_restore(
                copy_plan.confirm(USER, true).unwrap(),
                time(3),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(sandbox.object_count(), before + 1);
            let copy_id = copied.created_objects().next().unwrap();
            assert_eq!(copied.created_objects().count(), 1);
            assert_ne!(copy_id, ObjectId(20));
            assert_eq!(sandbox.object_bytes(copy_id), Some(b"snapshot".as_slice()));
            let copy_event = activity.get(copied.event_id()).unwrap();
            assert_eq!(copy_event.sources().next(), Some(ObjectId(20)));
            assert_eq!(copy_event.targets().next(), Some(copy_id));
            let mut output = [0; 192];
            let output_length = crate::view::render_restore_outcome(
                copied,
                crate::activity::UserLocale::EnUs,
                &mut output,
            )
            .unwrap();
            assert!(core::str::from_utf8(&output[..output_length])
                .unwrap()
                .contains("Created copies:"));

            let partial_plan = build_plan(
                checkpoints.get(id).unwrap(),
                &mut activity,
                RestoreMode::AsCopy,
                &[ObjectId(20), ObjectId(21)],
                &current,
            );
            sandbox.fail_after(Some(1));
            let partial = execute_restore(
                partial_plan.confirm(USER, true).unwrap(),
                time(4),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(
                partial.result(),
                EventResult::Partial {
                    succeeded: 1,
                    failed: 1
                }
            );
            assert_eq!(partial.created_objects().count(), 1);
            let partial_copy = partial.created_objects().next().unwrap();
            assert_eq!(
                sandbox.object_bytes(partial_copy),
                Some(b"snapshot".as_slice())
            );
            let partial_event = activity.get(partial.event_id()).unwrap();
            assert_eq!(partial_event.targets().next(), Some(partial_copy));
        }

        #[test]
        fn invalid_copy_reports_do_not_publish_unverified_object_ids() {
            struct ReportOnlyBackend(RestoreBackendResult);

            impl RestoreBackend for ReportOnlyBackend {
                fn kind(&self) -> RestoreBackendKind {
                    RestoreBackendKind::HostInMemorySandbox
                }

                fn capture_before_restore(
                    &mut self,
                    _plan: &RestorePlan,
                ) -> Result<SnapshotBackendRef, FailureCode> {
                    unreachable!("restore-as-copy does not capture an in-place checkpoint")
                }

                fn execute(&mut self, _plan: &RestorePlan) -> RestoreBackendResult {
                    self.0
                }
            }

            let sources = [ObjectId(20), ObjectId(21)];
            let mut sandbox = InMemoryRestoreSandbox::new();
            for source in sources {
                sandbox
                    .register_object(source, RevisionId(1), b"snapshot")
                    .unwrap();
            }
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &sources,
                false,
                1,
            );

            for copies in [
                &[ObjectId(90), ObjectId(90)][..],
                &[ObjectId(20), ObjectId(90)][..],
                &[ObjectId(90)][..],
            ] {
                let plan = build_plan(
                    checkpoints.get(id).unwrap(),
                    &mut activity,
                    RestoreMode::AsCopy,
                    &sources,
                    &[],
                );
                let outcome = execute_restore(
                    plan.confirm(USER, true).unwrap(),
                    time(3),
                    &AllowRestore,
                    &mut checkpoints,
                    &mut ReportOnlyBackend(RestoreBackendResult::completed_copies(copies).unwrap()),
                    &mut activity,
                )
                .unwrap();

                assert_eq!(
                    outcome.result(),
                    EventResult::Failed(FailureCode::BackendFailure)
                );
                assert_eq!(outcome.created_objects().count(), 0);
                let event = activity.get(outcome.event_id()).unwrap();
                assert_eq!(event.action(), ActionKind::RestoreFailed);
                assert!(event.sources().eq(sources));
                assert_eq!(event.targets().count(), 0);
            }
        }

        #[test]
        fn copy_id_allocation_fails_boundedly_at_identifier_exhaustion() {
            let mut sandbox = InMemoryRestoreSandbox::new();
            sandbox
                .register_object(ObjectId(30), RevisionId(1), b"snapshot")
                .unwrap();
            sandbox
                .register_object(ObjectId(u64::MAX), RevisionId(1), b"occupied")
                .unwrap();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[ObjectId(30)],
                false,
                1,
            );
            sandbox.set_next_copy_object_for_test(u64::MAX);
            let current = [CurrentObjectRevision::new(ObjectId(30), RevisionId(1))];
            let plan = build_plan(
                checkpoints.get(id).unwrap(),
                &mut activity,
                RestoreMode::AsCopy,
                &[ObjectId(30)],
                &current,
            );
            let before = sandbox.object_count();
            let outcome = execute_restore(
                plan.confirm(USER, true).unwrap(),
                time(2),
                &AllowRestore,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(outcome.result(), EventResult::Failed(FailureCode::Capacity));
            assert_eq!(sandbox.object_count(), before);
            assert_eq!(outcome.created_objects().count(), 0);
        }

        #[test]
        fn delegated_restore_authorizes_the_confirmer_and_preserves_agent_provenance() {
            use crate::activity::{AuthorityRef, IntentId, MetadataKey, MetadataValue};

            let confirmer = Actor::new(ActorId(19), ActorKind::User);

            struct Review(core::cell::Cell<Option<Actor>>);
            impl RestorePolicy for Review {
                fn authorize(&self, actor: Actor, plan: &RestorePlan) -> Result<(), FailureCode> {
                    assert_eq!(plan.actor(), AGENT);
                    assert_eq!(self.0.replace(Some(actor)), None);
                    Ok(())
                }
            }

            let mut sandbox = InMemoryRestoreSandbox::new();
            let mut checkpoints = CheckpointStore::new();
            let mut activity = ActivityLedger::new();
            let object = ObjectId(9);
            sandbox
                .register_object(object, RevisionId(1), b"saved")
                .unwrap();
            let id = add_checkpoint(
                &mut sandbox,
                &mut checkpoints,
                &mut activity,
                &[object],
                false,
                1,
            );
            sandbox
                .update_object(object, RevisionId(2), b"current")
                .unwrap();
            let provenance = Provenance::Delegated {
                requested_by: USER,
                originating_intent: IntentId(4),
                delegated_authority: AuthorityRef(7),
            };
            let plan = prepare_restore_plan(
                RestorePlanRequest {
                    id: RestorePlanId(5),
                    checkpoint: checkpoints.get(id).unwrap(),
                    actor: AGENT,
                    provenance,
                    context: CONTEXT,
                    created_at: time(2),
                    mode: RestoreMode::InPlace,
                    selected_objects: &[object],
                    current: &[CurrentObjectRevision::new(object, RevisionId(2))],
                    correlation: CorrelationId(77),
                },
                &mut activity,
            )
            .unwrap();
            let preview = plan.plan_event_id();
            let policy = Review(core::cell::Cell::new(None));
            let outcome = execute_restore(
                plan.confirm(confirmer, true).unwrap(),
                time(3),
                &policy,
                &mut checkpoints,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(policy.0.get(), Some(confirmer));
            assert_eq!(outcome.result(), EventResult::Succeeded);
            assert_eq!(sandbox.object_bytes(object), Some(b"saved".as_slice()));

            let recovery = checkpoints
                .get(outcome.recovery_checkpoint().unwrap())
                .unwrap();
            assert_eq!(recovery.actor(), AGENT);
            assert_eq!(recovery.provenance(), provenance);
            assert_eq!(
                recovery.object(object).unwrap().revision_id(),
                RevisionId(2)
            );
            let applied = activity.get(outcome.event_id()).unwrap();
            for event in [activity.get(preview).unwrap(), applied] {
                assert_eq!(event.actor(), AGENT);
                assert_eq!(event.provenance(), provenance);
                assert_eq!(event.correlation_id(), Some(CorrelationId(77)));
            }
            assert_eq!(applied.causal_parent(), Some(CausalParent(preview)));
            assert_eq!(applied.checkpoint_before(), Some(recovery.id()));
            assert!(applied
                .metadata()
                .filter(|entry| entry.key() == MetadataKey::ConfirmedByActor)
                .map(|entry| entry.value())
                .eq([MetadataValue::ActorReference(confirmer.id())]));
        }
    }
}
