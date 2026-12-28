//! Host-only notification service contract and bounded in-memory reference.
//!
//! This crate does not register a Nagi service, persist to a guest filesystem,
//! deliver notifications, or implement UI. Profile and source identities are
//! supplied by owner adapters and remain opaque here.

mod model;
mod owner_snapshot;
mod service;
#[cfg(feature = "snapshot-json")]
pub mod snapshot_json;
#[cfg(test)]
mod storage_redaction_tests;
mod store;

pub use model::*;
pub use owner_snapshot::{
    NotificationSnapshotCodec, OwnerNotificationSnapshot, OwnerProfileNotificationStore,
};
pub use service::*;
pub use store::*;
