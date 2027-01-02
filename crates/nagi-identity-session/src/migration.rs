use crate::model::MAX_SNAPSHOT_BYTES;
use crate::{IdentitySnapshot, SnapshotError, IDENTITY_SCHEMA_VERSION};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MigrationFailure {
    UnsupportedVersion,
    InvalidLegacyState,
}

/// Owner-supplied schema conversion seam. A migrator must not claim complete
/// ProfileId history without an authoritative record of every allocation.
/// This crate has no such repair API, so decode_snapshot_with_migration always
/// downgrades migrated snapshots to incomplete history, even if the converter
/// sets the marker true. It provides no production legacy migrator.
pub trait IdentitySnapshotMigrator {
    fn migrate_to_current(
        &self,
        source_version: u32,
        source: &[u8],
    ) -> Result<Vec<u8>, MigrationFailure>;
}

#[derive(Default)]
pub struct NoIdentitySnapshotMigrator;

impl IdentitySnapshotMigrator for NoIdentitySnapshotMigrator {
    fn migrate_to_current(
        &self,
        _source_version: u32,
        _source: &[u8],
    ) -> Result<Vec<u8>, MigrationFailure> {
        Err(MigrationFailure::UnsupportedVersion)
    }
}

pub fn decode_snapshot_with_migration(
    source: &[u8],
    migrator: &impl IdentitySnapshotMigrator,
) -> Result<IdentitySnapshot, SnapshotError> {
    if source.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::Malformed);
    }
    let value: serde_json::Value =
        serde_json::from_slice(source).map_err(|_| SnapshotError::Malformed)?;
    let source_version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
        .ok_or(SnapshotError::Malformed)?;

    if source_version == IDENTITY_SCHEMA_VERSION {
        return IdentitySnapshot::from_json(source);
    }
    if source_version > IDENTITY_SCHEMA_VERSION {
        return Err(SnapshotError::UnsupportedVersion(source_version));
    }

    let migrated = migrator
        .migrate_to_current(source_version, source)
        .map_err(|_| SnapshotError::MigrationFailed)?;
    let mut snapshot =
        IdentitySnapshot::from_json(&migrated).map_err(|_| SnapshotError::MigratedStateInvalid)?;
    // Schema conversion alone does not prove that IDs missing from its source
    // were never allocated. Only a future authoritative repair API may clear
    // this marker after verifying complete history.
    snapshot.profile_id_history_complete = false;
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::{decode_snapshot_with_migration, IdentitySnapshotMigrator, MigrationFailure};
    use crate::model::MAX_SNAPSHOT_BYTES;
    use crate::{IdentitySnapshot, SnapshotError};
    use std::cell::Cell;

    struct CurrentSnapshotMigrator {
        called: Cell<bool>,
    }

    impl IdentitySnapshotMigrator for CurrentSnapshotMigrator {
        fn migrate_to_current(
            &self,
            _source_version: u32,
            _source: &[u8],
        ) -> Result<Vec<u8>, MigrationFailure> {
            self.called.set(true);
            IdentitySnapshot::empty()
                .to_json()
                .map_err(|_| MigrationFailure::InvalidLegacyState)
        }
    }

    fn legacy_source_with_length(length: usize) -> Vec<u8> {
        let mut source = br#"{"schema_version":0}"#.to_vec();
        assert!(source.len() <= length);
        source.resize(length, b' ');
        source
    }

    #[test]
    fn migration_decoder_accepts_the_existing_byte_limit() {
        let source = legacy_source_with_length(MAX_SNAPSHOT_BYTES);
        let migrator = CurrentSnapshotMigrator {
            called: Cell::new(false),
        };

        let snapshot = decode_snapshot_with_migration(&source, &migrator).unwrap();

        assert_eq!(source.len(), MAX_SNAPSHOT_BYTES);
        assert!(migrator.called.get());
        assert!(!snapshot.profile_id_history_complete);
    }

    #[test]
    fn migration_decoder_rejects_above_limit_before_calling_migrator() {
        let source = legacy_source_with_length(MAX_SNAPSHOT_BYTES + 1);
        let migrator = CurrentSnapshotMigrator {
            called: Cell::new(false),
        };

        assert_eq!(
            decode_snapshot_with_migration(&source, &migrator),
            Err(SnapshotError::Malformed)
        );
        assert!(!migrator.called.get());
    }
}
