//! Provisional M20 scalar context and logical session continuity.
//! An authenticated owner supplies verified scope and execution identities.

#![forbid(unsafe_code)]

use nagi_model::{AppId, AppSessionId, ExecutionInstanceId, ObjectId};
use std::num::NonZeroU64;

pub mod checkpoint;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppScope {
    pub profile: NonZeroU64,
    pub app: AppId,
}

/// Values a trusted owner can checkpoint. This carries no current authority,
/// execution binding, or published document context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalSession {
    pub scope: AppScope,
    pub id: AppSessionId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectRevision {
    pub object: ObjectId,
    pub revision: NonZeroU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PublishedContext {
    pub document: Option<ObjectRevision>,
    pub selection: Option<ObjectRevision>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextFields {
    Application,
    Objects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextTarget {
    Application,
    Document(ObjectRevision),
    Selection(ObjectRevision),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextView {
    pub session: LogicalSession,
    pub context: PublishedContext,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextError {
    Denied,
    StaleExecution,
}

pub struct ContextSession {
    logical: LogicalSession,
    execution: Option<ExecutionInstanceId>,
    context: PublishedContext,
}

impl ContextSession {
    pub fn open(scope: AppScope, id: AppSessionId, execution: ExecutionInstanceId) -> Self {
        Self {
            logical: LogicalSession { scope, id },
            execution: Some(execution),
            context: PublishedContext::default(),
        }
    }

    pub fn checkpoint(&self) -> LogicalSession {
        self.logical
    }

    /// Rebind a trusted record to a fresh, authenticated execution. The owner
    /// chooses the record and ensures that the execution identity is fresh.
    pub fn resume(
        saved: LogicalSession,
        scope: AppScope,
        execution: ExecutionInstanceId,
    ) -> Result<Self, ContextError> {
        if saved.scope != scope {
            return Err(ContextError::Denied);
        }
        Ok(Self::open(scope, saved.id, execution))
    }

    /// Replace the entire published view, including removing absent fields.
    /// The authenticated caller must supply its actual execution identity.
    pub fn publish(
        &mut self,
        execution: ExecutionInstanceId,
        context: PublishedContext,
    ) -> Result<(), ContextError> {
        if self.execution != Some(execution) {
            return Err(ContextError::StaleExecution);
        }
        self.context = context;
        Ok(())
    }

    pub fn detach(&mut self, execution: ExecutionInstanceId) -> Result<(), ContextError> {
        if self.execution != Some(execution) {
            return Err(ContextError::StaleExecution);
        }
        self.execution = None;
        self.context = PublishedContext::default();
        Ok(())
    }

    /// The owner supplies a fresh policy decision for the authenticated
    /// reader, verified source, and exact object/revision. A false result
    /// for a field is indistinguishable from absence in the returned view.
    pub fn acquire(
        &self,
        fields: ContextFields,
        mut allowed: impl FnMut(AppScope, ContextTarget) -> bool,
    ) -> Result<ContextView, ContextError> {
        let scope = self.logical.scope;
        if !allowed(scope, ContextTarget::Application) {
            return Err(ContextError::Denied);
        }
        if self.execution.is_none() {
            return Err(ContextError::StaleExecution);
        }
        let context = match fields {
            ContextFields::Application => PublishedContext::default(),
            ContextFields::Objects => PublishedContext {
                document: self
                    .context
                    .document
                    .filter(|&object| allowed(scope, ContextTarget::Document(object))),
                selection: self
                    .context
                    .selection
                    .filter(|&object| allowed(scope, ContextTarget::Selection(object))),
            },
        };
        Ok(ContextView {
            session: self.logical,
            context,
        })
    }
}
