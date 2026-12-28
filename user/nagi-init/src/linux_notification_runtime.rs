//! Notification projection owned by the local Desktop for one C1 Session.

use crate::profile_volume_notes_owner::{AuthorizedNotificationSnapshot, NotificationStoreAccess};
use nagi_i18n::LocaleContext;
use nagi_identity_session::{Clock, LinuxIdentityClock, ProfileId};
use nagi_notification_core::{
    snapshot_json, ActionAvailability, ActionDescriptor, AdapterFailure, CapabilityDecision,
    CorruptionCode, LocalizedMessage, NotificationAdapters, NotificationClock, NotificationError,
    NotificationId, NotificationIdGenerator, NotificationOperation, NotificationService,
    NotificationSnapshot, NotificationSnapshotCodec, NotificationUiView,
    NullNotificationDiagnostics, PersistenceError, PolicyDecision, PolicyFailureMode, Priority,
    RedactionBoundary, SafeProfileCorrelation, SafeSourceReference, Sensitivity, Severity,
    SourceKind, StoreQuota, Timestamp, VerifiedSource,
};
use std::cell::RefCell;
use std::io::Read;

const SOURCE_REFERENCE: &str = "nagi.identity";

#[derive(Clone, Copy, Eq, PartialEq)]
enum NotificationSource {
    Pid1IdentityLifecycle,
}

fn decode_snapshot(
    bytes: &[u8],
) -> Result<NotificationSnapshot<NotificationSource>, CorruptionCode> {
    snapshot_json::decode(bytes, |kind, reference| {
        if kind == SourceKind::SystemService && reference.as_str() == SOURCE_REFERENCE {
            Ok(NotificationSource::Pid1IdentityLifecycle)
        } else {
            Err(CorruptionCode::MalformedSnapshot)
        }
    })
}

fn encode_snapshot(
    snapshot: &NotificationSnapshot<NotificationSource>,
) -> Result<Vec<u8>, PersistenceError> {
    snapshot_json::encode(snapshot, |source| match source {
        NotificationSource::Pid1IdentityLifecycle => {
            SafeSourceReference::new(SOURCE_REFERENCE).map_err(|_| PersistenceError::Corrupt)
        }
    })
}

pub(super) struct DesktopNotificationOwner {
    snapshot: RefCell<AuthorizedNotificationSnapshot>,
    clock: LinuxIdentityClock,
    correlation: SafeProfileCorrelation,
}

impl DesktopNotificationOwner {
    pub(super) fn new(snapshot: AuthorizedNotificationSnapshot) -> Result<Self, NotificationError> {
        let mut entropy = [0; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut entropy))
            .map_err(|_| NotificationError::PolicyUnavailable)?;
        if entropy == [0; 16] {
            return Err(NotificationError::PolicyUnavailable);
        }
        Ok(Self {
            snapshot: RefCell::new(snapshot),
            clock: LinuxIdentityClock::default(),
            correlation: SafeProfileCorrelation::new(entropy),
        })
    }

    pub(super) fn monotonic_now(&self) -> Timestamp {
        self.clock
            .try_now()
            .map_or(Timestamp(u64::MAX), |value| Timestamp(value.get()))
    }

    pub(super) fn read_home_notification(
        &self,
        locale: &LocaleContext,
    ) -> Result<Option<NotificationUiView>, NotificationError> {
        self.clock
            .try_now()
            .map_err(|_| NotificationError::PolicyUnavailable)?;
        let mut snapshot = self
            .snapshot
            .try_borrow_mut()
            .map_err(|_| NotificationError::PersistenceUnavailable)?;
        let adapters = DesktopRead {
            profile: snapshot.profile_id().clone(),
            correlation: self.correlation,
        };
        let quota = StoreQuota::default();
        snapshot
            .with_store(
                quota,
                NotificationStoreAccess::Read,
                NotificationSnapshotCodec {
                    decode: decode_snapshot,
                    encode: encode_snapshot,
                },
                |store| {
                    let view = NotificationService::new(
                        adapters,
                        store,
                        ReadTime(&self.clock),
                        ReadOnlyIds,
                        NullNotificationDiagnostics,
                        quota,
                        PolicyFailureMode::Reject,
                    )
                    .map_err(NotificationError::Validation)
                    .and_then(|mut service| service.read_home_notification(&(), locale));
                    Ok(view)
                },
            )
            .map_err(|_| NotificationError::PersistenceUnavailable)?
    }
}

struct ReadTime<'a>(&'a LinuxIdentityClock);

impl NotificationClock for ReadTime<'_> {
    fn now(&self) -> Timestamp {
        self.0
            .try_now()
            .map_or(Timestamp(u64::MAX), |value| Timestamp(value.get()))
    }
}

struct ReadOnlyIds;

impl NotificationIdGenerator for ReadOnlyIds {
    fn next_id(&mut self) -> Result<NotificationId, AdapterFailure> {
        Err(AdapterFailure::Rejected)
    }
}

/// The enclosing snapshot operation has entered the matching live C1 lease.
/// This projection has no publisher, action, or update authority.
struct DesktopRead {
    profile: ProfileId,
    correlation: SafeProfileCorrelation,
}

impl NotificationAdapters for DesktopRead {
    type Caller = ();
    type Profile = ProfileId;
    type Source = NotificationSource;

    fn profile_scope(&mut self, _: &()) -> Result<ProfileId, AdapterFailure> {
        Ok(self.profile.clone())
    }

    fn profile_correlation(&self, _: &ProfileId) -> SafeProfileCorrelation {
        self.correlation
    }

    fn authenticate_source(
        &mut self,
        _: &(),
        _: &NotificationSource,
    ) -> Result<VerifiedSource<NotificationSource>, AdapterFailure> {
        Err(AdapterFailure::Rejected)
    }

    fn revalidate_source(
        &mut self,
        _: &(),
        _: &VerifiedSource<NotificationSource>,
    ) -> Result<(), AdapterFailure> {
        Err(AdapterFailure::Rejected)
    }

    fn authorize(
        &mut self,
        _: &(),
        profile: &ProfileId,
        _: Option<&VerifiedSource<NotificationSource>>,
        operation: NotificationOperation,
    ) -> CapabilityDecision {
        if profile == &self.profile
            && matches!(
                operation,
                NotificationOperation::List | NotificationOperation::Read
            )
        {
            CapabilityDecision::allow()
        } else {
            CapabilityDecision::deny()
        }
    }

    fn quiet_focus_decision(
        &mut self,
        _: &VerifiedSource<NotificationSource>,
        _: Priority,
        _: Severity,
        _: Timestamp,
    ) -> Result<PolicyDecision, AdapterFailure> {
        Err(AdapterFailure::Rejected)
    }

    fn validate_localized(&mut self, message: &LocalizedMessage) -> Result<(), AdapterFailure> {
        if message.arguments().is_empty()
            && matches!(
                message.message_id().as_str(),
                "desktop.notification.identity.title" | "desktop.notification.identity.ready"
            )
        {
            Ok(())
        } else {
            Err(AdapterFailure::InvalidLocalization)
        }
    }

    fn render_localized(
        &mut self,
        message: &LocalizedMessage,
        locale: &LocaleContext,
    ) -> Result<String, AdapterFailure> {
        self.validate_localized(message)?;
        Ok(nagi_localization::text(desktop_language(locale), message.message_id().as_str()).into())
    }

    fn render_redacted(&mut self, locale: &LocaleContext) -> Result<String, AdapterFailure> {
        Ok(
            nagi_localization::text(desktop_language(locale), "desktop.notification.redacted")
                .into(),
        )
    }

    fn must_redact(
        &mut self,
        _: RedactionBoundary,
        _: &VerifiedSource<NotificationSource>,
        _: Sensitivity,
    ) -> bool {
        false
    }

    fn resolve_action_descriptor(
        &mut self,
        _: &VerifiedSource<NotificationSource>,
        _: &ActionDescriptor,
    ) -> Result<ActionAvailability, AdapterFailure> {
        Ok(ActionAvailability::Unavailable)
    }

    fn migrate_snapshot(
        &mut self,
        _: NotificationSnapshot<NotificationSource>,
    ) -> Result<NotificationSnapshot<NotificationSource>, AdapterFailure> {
        Err(AdapterFailure::MigrationFailed)
    }
}

fn desktop_language(locale: &LocaleContext) -> nagi_localization::Locale {
    match locale.system_language.language() {
        "ja" => nagi_localization::Locale::JaJp,
        _ => nagi_localization::Locale::EnUs,
    }
}
