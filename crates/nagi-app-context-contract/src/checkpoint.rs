//! Bounded logical checkpoints for one owner-issued profile reservation.

use crate::{AppScope, LogicalSession};
use nagi_model::{AppId, AppSessionId, ObjectId};
use nagi_persistence_contract::{ConditionalWriteOutcome, SnapshotStorage};
use std::collections::BTreeMap;
use std::num::NonZeroU64;

const VERSION: &[u8; 8] = b"NAGCTX01";
const RECORD_BYTES: usize = 16;
const MAX_APPS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub enum CheckpointError {
    Invalid,
    ForeignProfile,
    Full,
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RestoreError {
    Invalid(CheckpointError),
    Unavailable,
    Conflict,
    OutcomeUnknown,
}

/// The authenticated owner supplies the reserved storage object and the
/// verified app. The reservation is the numeric scope in the checkpoint.
pub fn restore_or_create(
    key: ObjectId,
    storage: &mut dyn SnapshotStorage<Error = impl Sized>,
    app: AppId,
    allocate_id: impl FnOnce() -> Result<AppSessionId, RestoreError>,
) -> Result<LogicalSession, RestoreError> {
    let profile = NonZeroU64::new(key.0)
        .filter(|_| app.0 != 0)
        .ok_or(RestoreError::Invalid(CheckpointError::Invalid))?;
    let current = storage.read(key).map_err(|_| RestoreError::Unavailable)?;
    let mut checkpoints = match &current {
        Some(snapshot) => {
            ProfileCheckpoints::decode(profile, &snapshot.bytes).map_err(RestoreError::Invalid)?
        }
        None => ProfileCheckpoints::empty(profile),
    };
    if let Some(session) = checkpoints.session(app) {
        return Ok(session);
    }

    let session = LogicalSession {
        scope: AppScope { profile, app },
        id: allocate_id()?,
    };
    checkpoints.insert(session).map_err(RestoreError::Invalid)?;
    let expected = current.map(|snapshot| snapshot.revision);
    match storage.compare_and_replace(key, expected, &checkpoints.encode()) {
        ConditionalWriteOutcome::Applied { revision } if Some(revision) != expected => Ok(session),
        ConditionalWriteOutcome::Conflict { .. } => Err(RestoreError::Conflict),
        ConditionalWriteOutcome::NotApplied { .. } => Err(RestoreError::Unavailable),
        ConditionalWriteOutcome::OutcomeUnknown { .. }
        | ConditionalWriteOutcome::Applied { .. } => Err(RestoreError::OutcomeUnknown),
    }
}

/// Each app has one immutable logical identity for this profile reservation.
pub struct ProfileCheckpoints {
    profile: NonZeroU64,
    sessions: BTreeMap<AppId, AppSessionId>,
}

impl ProfileCheckpoints {
    pub fn empty(profile: NonZeroU64) -> Self {
        Self {
            profile,
            sessions: BTreeMap::new(),
        }
    }

    pub fn session(&self, app: AppId) -> Option<LogicalSession> {
        Some(LogicalSession {
            scope: AppScope {
                profile: self.profile,
                app,
            },
            id: *self.sessions.get(&app)?,
        })
    }

    /// Returns whether a new entry was inserted. An existing ID is preserved.
    pub fn insert(&mut self, session: LogicalSession) -> Result<bool, CheckpointError> {
        let LogicalSession { scope, id } = session;
        if scope.profile != self.profile {
            return Err(CheckpointError::ForeignProfile);
        }
        if scope.app.0 == 0 || id.0 == 0 {
            return Err(CheckpointError::Invalid);
        }
        if let Some(existing) = self.sessions.get(&scope.app) {
            return if *existing == id {
                Ok(false)
            } else {
                Err(CheckpointError::Conflict)
            };
        }
        if self.sessions.len() == MAX_APPS {
            return Err(CheckpointError::Full);
        }
        self.sessions.insert(scope.app, id);
        Ok(true)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(VERSION.len() + 8 + self.sessions.len() * RECORD_BYTES);
        bytes.extend_from_slice(VERSION);
        bytes.extend_from_slice(&self.profile.get().to_le_bytes());
        for (app, session) in &self.sessions {
            bytes.extend_from_slice(&app.0.to_le_bytes());
            bytes.extend_from_slice(&session.0.to_le_bytes());
        }
        bytes
    }

    pub fn decode(profile: NonZeroU64, bytes: &[u8]) -> Result<Self, CheckpointError> {
        let bytes = bytes
            .strip_prefix(VERSION)
            .ok_or(CheckpointError::Invalid)?;
        let (scope, records) = bytes
            .split_first_chunk::<8>()
            .ok_or(CheckpointError::Invalid)?;
        if u64::from_le_bytes(*scope) != profile.get() {
            return Err(CheckpointError::ForeignProfile);
        }
        let records = records.chunks_exact(RECORD_BYTES);
        if !records.remainder().is_empty() || records.len() > MAX_APPS {
            return Err(CheckpointError::Invalid);
        }
        let mut decoded = Self::empty(profile);
        let mut previous = 0;
        for record in records {
            let (app, id) = record.split_at(8);
            let app = u64::from_le_bytes(app.try_into().expect("fixed app field"));
            let id = u64::from_le_bytes(id.try_into().expect("fixed session field"));
            if app <= previous {
                return Err(CheckpointError::Invalid);
            }
            decoded.insert(LogicalSession {
                scope: AppScope {
                    profile,
                    app: AppId(app),
                },
                id: AppSessionId(id),
            })?;
            previous = app;
        }
        Ok(decoded)
    }
}
