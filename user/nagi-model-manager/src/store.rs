use alloc::string::String;
use core::fmt;

use crate::manifest::valid_text;
use crate::{IntegrityMetadata, LicenseMetadata, ManifestError, ModelId, ModelManifest};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallState {
    NotInstalled,
    InstallRequested,
    Installing,
    Verifying,
    Installed,
    UpdateAvailable,
    RemovalRequested,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemovalEligibility {
    Removable,
    InUse,
    SystemRequired,
    NotInstalled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelStoreRecord {
    manifest: ModelManifest,
    state: InstallState,
    installed_version: Option<String>,
    update_version: Option<String>,
    license_acknowledged: bool,
    removal_constraint: RemovalEligibility,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    Manifest(ManifestError),
    LicenseAcknowledgementRequired,
    IntegrityRequired,
    InvalidLicenseReference,
    NotInstalled,
    InUse,
    SystemRequired,
    InvalidTransition,
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let description = match self {
            Self::Manifest(error) => return write!(formatter, "invalid model manifest: {error}"),
            Self::LicenseAcknowledgementRequired => {
                "model terms must be acknowledged before install"
            }
            Self::IntegrityRequired => "model artifact requires a verified integrity digest",
            Self::InvalidLicenseReference => "license acknowledgement does not match model terms",
            Self::NotInstalled => "model is not installed",
            Self::InUse => "model is currently in use",
            Self::SystemRequired => "model is required by the system",
            Self::InvalidTransition => "invalid model store state transition",
        };
        formatter.write_str(description)
    }
}

impl ModelStoreRecord {
    pub fn discovered(manifest: ModelManifest) -> Result<Self, StoreError> {
        manifest.validate().map_err(StoreError::Manifest)?;
        let license_acknowledged = !manifest.license.acknowledgement_required;
        Ok(Self {
            manifest,
            state: InstallState::NotInstalled,
            installed_version: None,
            update_version: None,
            license_acknowledged,
            removal_constraint: RemovalEligibility::Removable,
        })
    }

    pub fn model_id(&self) -> &ModelId {
        &self.manifest.model_id
    }

    pub fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }

    pub fn state(&self) -> InstallState {
        self.state
    }

    pub fn installed_version(&self) -> Option<&str> {
        self.installed_version.as_deref()
    }

    pub fn update_version(&self) -> Option<&str> {
        self.update_version.as_deref()
    }

    pub fn integrity(&self) -> Option<&IntegrityMetadata> {
        self.manifest.artifact.integrity.as_ref()
    }

    pub fn license(&self) -> &LicenseMetadata {
        &self.manifest.license
    }

    pub fn license_acknowledged(&self) -> bool {
        self.license_acknowledged
    }

    pub fn acknowledge_terms(&mut self, reference: &str) -> Result<(), StoreError> {
        match self.manifest.license.terms_reference.as_deref() {
            Some(expected) if expected == reference => {
                self.license_acknowledged = true;
                Ok(())
            }
            _ => Err(StoreError::InvalidLicenseReference),
        }
    }

    pub fn request_install(&mut self) -> Result<(), StoreError> {
        self.transition(InstallState::InstallRequested)
    }

    pub fn publish_update(&mut self, version: impl Into<String>) -> Result<(), StoreError> {
        let version = version.into();
        if self.state != InstallState::Installed
            || !valid_text(&version)
            || self.installed_version.as_deref() == Some(version.as_str())
        {
            return Err(StoreError::InvalidTransition);
        }
        self.update_version = Some(version);
        self.state = InstallState::UpdateAvailable;
        Ok(())
    }

    pub fn set_removal_constraint(&mut self, constraint: RemovalEligibility) {
        self.removal_constraint = constraint;
    }

    pub fn removal_eligibility(&self) -> RemovalEligibility {
        if self.installed_version.is_none() {
            RemovalEligibility::NotInstalled
        } else {
            self.removal_constraint
        }
    }

    pub fn request_remove(&mut self) -> Result<(), StoreError> {
        self.transition(InstallState::RemovalRequested)
    }

    pub fn transition(&mut self, next: InstallState) -> Result<(), StoreError> {
        // Both convenience requests and direct transitions pass the same gates.
        // Check before mutating any metadata, preserving rejection atomicity.
        match next {
            InstallState::InstallRequested => {
                if self.manifest.license.acknowledgement_required && !self.license_acknowledged {
                    return Err(StoreError::LicenseAcknowledgementRequired);
                }
                if self.integrity().is_none() {
                    return Err(StoreError::IntegrityRequired);
                }
            }
            InstallState::RemovalRequested => match self.removal_eligibility() {
                RemovalEligibility::NotInstalled => return Err(StoreError::NotInstalled),
                RemovalEligibility::InUse => return Err(StoreError::InUse),
                RemovalEligibility::SystemRequired => return Err(StoreError::SystemRequired),
                RemovalEligibility::Removable => {}
            },
            InstallState::UpdateAvailable => {
                if self.update_version.as_deref().is_none_or(|version| {
                    version.trim().is_empty() || self.installed_version.as_deref() == Some(version)
                }) {
                    return Err(StoreError::InvalidTransition);
                }
            }
            _ => {}
        }
        let allowed = matches!(
            (self.state, next),
            (InstallState::NotInstalled, InstallState::InstallRequested)
                | (InstallState::InstallRequested, InstallState::Installing)
                | (InstallState::InstallRequested, InstallState::Failed)
                | (InstallState::Installing, InstallState::Verifying)
                | (InstallState::Installing, InstallState::Failed)
                | (InstallState::Verifying, InstallState::Installed)
                | (InstallState::Verifying, InstallState::Failed)
                | (InstallState::Installed, InstallState::UpdateAvailable)
                | (InstallState::Installed, InstallState::RemovalRequested)
                | (
                    InstallState::UpdateAvailable,
                    InstallState::InstallRequested
                )
                | (
                    InstallState::UpdateAvailable,
                    InstallState::RemovalRequested
                )
                | (InstallState::RemovalRequested, InstallState::NotInstalled)
                | (InstallState::RemovalRequested, InstallState::Installed)
                | (InstallState::Failed, InstallState::InstallRequested)
                | (InstallState::Failed, InstallState::RemovalRequested)
                | (InstallState::Failed, InstallState::NotInstalled)
        );
        if !allowed
            || (self.state == InstallState::Failed
                && next == InstallState::NotInstalled
                && self.installed_version.is_some())
        {
            return Err(StoreError::InvalidTransition);
        }
        match next {
            InstallState::Installed if self.state != InstallState::RemovalRequested => {
                self.installed_version = Some(
                    self.update_version
                        .take()
                        .unwrap_or_else(|| self.manifest.version.clone()),
                );
            }
            InstallState::NotInstalled => {
                self.installed_version = None;
                self.update_version = None;
            }
            _ => {}
        }
        self.state = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelManifest;
    use alloc::format;

    fn manifest(name: &str) -> ModelManifest {
        let mut manifest = ModelManifest::parse_json(name.as_bytes()).unwrap();
        // Synthetic metadata is confined to Store state-machine tests.
        manifest.artifact.integrity = Some(crate::IntegrityMetadata {
            algorithm: alloc::string::String::from("sha256"),
            digest: "a".repeat(64),
        });
        manifest.artifact.size_bytes = Some(1);
        manifest
    }

    fn acknowledge_required_terms(record: &mut ModelStoreRecord) {
        if record.license().acknowledgement_required {
            let reference = record
                .license()
                .terms_reference
                .clone()
                .expect("acknowledged model terms reference");
            record.acknowledge_terms(&reference).unwrap();
        }
    }

    #[test]
    fn records_license_terms_before_allowing_install() {
        let gemma = manifest(include_str!("../tests/fixtures/gemma-3-1b.json"));
        let mut record = ModelStoreRecord::discovered(gemma).unwrap();
        assert_eq!(record.manifest().model_id.as_str(), "google.gemma-3-1b");
        assert_eq!(
            record.integrity(),
            record.manifest().artifact.integrity.as_ref()
        );
        assert_eq!(record.license(), &record.manifest().license);
        assert_eq!(record.state(), InstallState::NotInstalled);
        assert_eq!(record.installed_version(), None);
        assert_eq!(record.update_version(), None);
        assert_eq!(record.license().identifier, "Gemma Terms of Use");
        assert!(!record.license_acknowledged());
        assert_eq!(
            record.request_install(),
            Err(StoreError::LicenseAcknowledgementRequired)
        );
        assert_eq!(
            record.acknowledge_terms("provider-terms:wrong-model"),
            Err(StoreError::InvalidLicenseReference)
        );
        record
            .acknowledge_terms("https://ai.google.dev/gemma/terms")
            .unwrap();
        record.request_install().unwrap();
        assert_eq!(record.state(), InstallState::InstallRequested);
    }

    fn installed_granite() -> ModelStoreRecord {
        let granite = manifest(include_str!("../tests/fixtures/granite-4.2-3b.json"));
        let mut record = ModelStoreRecord::discovered(granite).unwrap();
        acknowledge_required_terms(&mut record);
        record.request_install().unwrap();
        record.transition(InstallState::Installing).unwrap();
        record.transition(InstallState::Verifying).unwrap();
        record.transition(InstallState::Installed).unwrap();
        assert_eq!(record.installed_version(), Some("4.2"));
        record
    }

    #[test]
    fn enforces_install_verification_update_and_removal_states() {
        let mut record = installed_granite();
        record.publish_update("4.2.1").unwrap();
        assert_eq!(record.state(), InstallState::UpdateAvailable);
        record.request_install().unwrap();
        record.transition(InstallState::Installing).unwrap();
        record.transition(InstallState::Verifying).unwrap();
        record.transition(InstallState::Installed).unwrap();
        assert_eq!(record.installed_version(), Some("4.2.1"));

        let reject_update = |record: &mut ModelStoreRecord, version: &str| {
            let before = record.clone();
            assert_eq!(
                record.publish_update(version),
                Err(StoreError::InvalidTransition)
            );
            assert_eq!(*record, before);
        };
        // The manifest still names 4.2 after the first update.
        reject_update(&mut record, "4.2.1");
        reject_update(&mut record, "   ");
        record.publish_update("4.2.2").unwrap();
        reject_update(&mut record, "4.2.3");
        record.request_install().unwrap();
        record.transition(InstallState::Installing).unwrap();
        record.transition(InstallState::Verifying).unwrap();
        reject_update(&mut record, "4.2.3");
        assert_eq!(record.installed_version(), Some("4.2.1"));
        assert_eq!(record.update_version(), Some("4.2.2"));
        record.transition(InstallState::Installed).unwrap();
        assert_eq!(record.installed_version(), Some("4.2.2"));
        assert_eq!(record.update_version(), None);

        record.set_removal_constraint(RemovalEligibility::InUse);
        assert_eq!(record.request_remove(), Err(StoreError::InUse));
        record.set_removal_constraint(RemovalEligibility::SystemRequired);
        assert_eq!(record.request_remove(), Err(StoreError::SystemRequired));
        record.set_removal_constraint(RemovalEligibility::Removable);
        record.request_remove().unwrap();
        record.transition(InstallState::NotInstalled).unwrap();
        assert_eq!(
            record.removal_eligibility(),
            RemovalEligibility::NotInstalled
        );
    }

    #[test]
    fn direct_update_transition_cannot_skip_update_version() {
        let mut record = installed_granite();
        assert_eq!(
            record.transition(InstallState::UpdateAvailable),
            Err(StoreError::InvalidTransition)
        );
        assert_eq!(record.state(), InstallState::Installed);
        assert_eq!(record.update_version(), None);
        assert_eq!(record.installed_version(), Some("4.2"));
    }

    #[test]
    fn update_versions_match_manifest_text_limits() {
        let accepted_4096_bytes = format!("{}a", "あ".repeat(1365));
        assert_eq!(accepted_4096_bytes.len(), 4096);
        let mut valid_record = installed_granite();
        valid_record.publish_update(accepted_4096_bytes).unwrap();

        let invalid_versions = [
            format!("{}aa", "あ".repeat(1365)),
            String::from("4.2.1\0日本語"),
        ];
        for version in invalid_versions {
            let mut record = installed_granite();
            let before = record.clone();
            assert_eq!(
                record.publish_update(version),
                Err(StoreError::InvalidTransition)
            );
            assert_eq!(record, before);
        }
    }

    #[test]
    fn disallows_skipping_install_verification() {
        let qwen = manifest(include_str!("../tests/fixtures/qwen3-4b.json"));
        let mut record = ModelStoreRecord::discovered(qwen).unwrap();
        assert_eq!(
            record.transition(InstallState::Installed),
            Err(StoreError::InvalidTransition)
        );
        assert_eq!(record.state(), InstallState::NotInstalled);
    }

    #[test]
    fn failed_first_install_can_reset_and_retry_without_losing_acknowledged_terms() {
        use InstallState::*;

        let model = manifest(include_str!("../tests/fixtures/gemma-3-1b.json"));
        let mut initial = ModelStoreRecord::discovered(model).unwrap();
        assert!(!initial.license_acknowledged());
        acknowledge_required_terms(&mut initial);

        // Fail independently at each stage before a first version is installed.
        let mut progress = initial.clone();
        for stage in [InstallRequested, Installing, Verifying] {
            progress.transition(stage).unwrap();
            let mut record = progress.clone();
            record.transition(Failed).unwrap();
            assert_eq!(record.state(), Failed);
            assert_eq!(record.installed_version(), None);
            assert_eq!(record.request_remove(), Err(StoreError::NotInstalled));
            assert_eq!(
                record.transition(Installed),
                Err(StoreError::InvalidTransition)
            );
            assert_eq!(record.state(), Failed);

            record.transition(NotInstalled).unwrap();
            assert_eq!(record, initial, "reset after {stage:?}");
            record.request_install().unwrap();
            record.transition(Installing).unwrap();
            record.transition(Verifying).unwrap();
            record.transition(Installed).unwrap();
            assert_eq!(record.installed_version(), Some("3"));
            assert_eq!(record.update_version(), None);
        }
    }

    #[test]
    fn does_not_install_manifest_without_an_integrity_digest() {
        let mut qwen =
            ModelManifest::parse_json(include_str!("../tests/fixtures/qwen3-4b.json").as_bytes())
                .unwrap();
        qwen.artifact.integrity = None;
        qwen.source = None;
        let mut record = ModelStoreRecord::discovered(qwen).unwrap();
        assert_eq!(record.request_install(), Err(StoreError::IntegrityRequired));
        assert_eq!(record.state(), InstallState::NotInstalled);
    }

    #[test]
    fn failed_update_keeps_the_installed_version_and_retry_target() {
        let mut record = installed_granite();
        record.publish_update("4.2.1").unwrap();
        record.request_install().unwrap();
        record.transition(InstallState::Installing).unwrap();
        record.transition(InstallState::Failed).unwrap();
        assert_eq!(record.installed_version(), Some("4.2"));
        assert_eq!(record.update_version(), Some("4.2.1"));
        assert_eq!(
            record.transition(InstallState::NotInstalled),
            Err(StoreError::InvalidTransition)
        );
        record.request_install().unwrap();
        assert_eq!(record.state(), InstallState::InstallRequested);
    }

    #[test]
    fn cancelling_removal_after_failed_verification_never_promotes_the_update() {
        let mut record = installed_granite();
        record.publish_update("4.2.1").unwrap();
        record.request_install().unwrap();
        record.transition(InstallState::Installing).unwrap();
        record.transition(InstallState::Verifying).unwrap();
        record.transition(InstallState::Failed).unwrap();

        record.request_remove().unwrap();
        assert_eq!(record.state(), InstallState::RemovalRequested);
        record.transition(InstallState::Installed).unwrap();
        assert_eq!(record.state(), InstallState::Installed);
        assert_eq!(record.installed_version(), Some("4.2"));
        assert_eq!(record.update_version(), Some("4.2.1"));

        record.request_remove().unwrap();
        record.transition(InstallState::NotInstalled).unwrap();
        assert_eq!(record.installed_version(), None);
        assert_eq!(record.update_version(), None);
        assert_eq!(record.request_remove(), Err(StoreError::NotInstalled));
    }
}
