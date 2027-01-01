//! Notification projection owned by the local Desktop for one C1 Session.

use super::linux_c3_boot_launch::linux_c1_boot_recovery::AuthenticatedIdentityReady;
use super::pid1_live_peer_supplier::SessionLease;
use crate::profile_volume_notes_owner::{
    AuthorizedNotificationSnapshot, NotificationProfileStore, NotificationStoreAccess,
};
use nagi_i18n::LocaleContext;
use nagi_identity_session::{Clock, LinuxIdentityClock, ProfileId};
use nagi_notification_core::{
    snapshot_json, ActionAvailability, ActionDescriptor, AdapterFailure, CapabilityDecision,
    CorruptionCode, InMemoryNotificationPersistence, LocalizedMessage, MutationOutcome,
    NotificationAdapters, NotificationClock, NotificationContent, NotificationError,
    NotificationId, NotificationIdGenerator, NotificationOperation, NotificationService,
    NotificationSnapshot, NotificationSnapshotCodec, NotificationUiView,
    NullNotificationDiagnostics, PersistenceError, PolicyDecision, PolicyFailureMode, Priority,
    PublishRequest, RedactionBoundary, SafeProfileCorrelation, SafeSourceReference, Sensitivity,
    Severity, SourceKind, StoreQuota, Timestamp, VerifiedSource,
};
use std::cell::{Cell, RefCell};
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

type RuntimeService<Store> =
    NotificationService<DesktopPolicy, Store, DesktopTime, KernelIds, NullNotificationDiagnostics>;
type UnboundStore = InMemoryNotificationPersistence<ProfileId, NotificationSource>;

pub(super) struct DesktopNotificationOwner {
    snapshot: RefCell<AuthorizedNotificationSnapshot>,
    service: RefCell<Option<RuntimeService<UnboundStore>>>,
    clock: DesktopTime,
    home_observed: Cell<Timestamp>,
    lease: SessionLease,
    quota: StoreQuota,
}

impl DesktopNotificationOwner {
    pub(super) fn new(
        snapshot: AuthorizedNotificationSnapshot,
        lease: SessionLease,
    ) -> Result<Self, NotificationError> {
        let mut quota = StoreQuota {
            max_profiles: nagi_profile_volume_notes_owner::NOTIFICATION_PROFILE_SLOTS,
            ..StoreQuota::default()
        };
        // Every slot can use its share without relying on another Profile's
        // actual payload size or allowing total writes above the Data budget.
        quota.max_store_bytes_per_profile = quota
            .max_store_bytes_per_profile
            .min(quota.max_total_store_bytes / quota.max_profiles);
        let clock = DesktopTime(LinuxIdentityClock::default());
        let id = KernelIds
            .next_id()
            .map_err(|_| NotificationError::PolicyUnavailable)?;
        let adapters = DesktopPolicy {
            profile: snapshot.profile_id().clone(),
            correlation: SafeProfileCorrelation::new(*id.as_bytes()),
        };
        let service = NotificationService::new(
            adapters,
            InMemoryNotificationPersistence::new(quota).map_err(NotificationError::Validation)?,
            clock.clone(),
            KernelIds,
            NullNotificationDiagnostics,
            quota,
            PolicyFailureMode::Reject,
        )
        .map_err(NotificationError::Validation)?;

        Ok(Self {
            snapshot: RefCell::new(snapshot),
            service: RefCell::new(Some(service)),
            clock,
            home_observed: Cell::new(Timestamp(0)),
            lease,
            quota,
        })
    }

    pub(super) fn monotonic_now(&self) -> Timestamp {
        self.home_observed.get()
    }

    pub(super) fn read_home_notification(
        &self,
        locale: &LocaleContext,
    ) -> Result<Option<NotificationUiView>, NotificationError> {
        let observed = self
            .clock
            .0
            .try_now()
            .map(|time| Timestamp(time.get()))
            .map_err(|_| NotificationError::PolicyUnavailable)?;
        // LinuxIdentityClock clamps a running instance's samples. It cannot
        // establish continuity with the clock used by a previous Data owner.
        let view = self.operate(NotificationStoreAccess::Read, |service| {
            service.read_home_without_clock_continuity(&Caller::Desktop, locale)
        })?;
        self.home_observed.set(observed);
        Ok(view)
    }

    pub(super) fn publish_identity_ready(
        &self,
        readiness: AuthenticatedIdentityReady,
    ) -> Result<NotificationId, NotificationError> {
        if !readiness.matches(self.lease) {
            return Err(NotificationError::SourceRejected);
        }
        let request = PublishRequest::new(
            NotificationSource::Pid1IdentityLifecycle,
            localized("desktop.notification.identity.title")?,
            localized("desktop.notification.identity.ready")?,
            Priority::Normal,
            Severity::Informational,
            None,
            None,
            Vec::new(),
        )
        .map_err(NotificationError::Validation)?;
        let id = self.operate(NotificationStoreAccess::Write, |service| {
            service
                .publish(&Caller::IdentityReady, request)
                .map(|outcome| outcome.id)
        })?;
        #[cfg(nagi_dev_notification_reboot)]
        self.development_reboot_probe(id)?;
        Ok(id)
    }

    /// Only the pinned development image builds this observer. It drives the
    /// normal, live Desktop methods after authenticated READY; no guest input
    /// can select another Profile, record, or operation.
    #[cfg(nagi_dev_notification_reboot)]
    fn development_reboot_probe(&self, published: NotificationId) -> Result<(), NotificationError> {
        use nagi_notification_core::{LifecycleState, NotificationQuery, ReadState};
        use sha2::{Digest, Sha256};

        let query = |read_state, lifecycle| {
            let filter = NotificationQuery {
                limit: 3,
                read_state,
                lifecycle: Some(lifecycle),
                source: Some(NotificationSource::Pid1IdentityLifecycle),
                ..NotificationQuery::default()
            };
            self.operate(NotificationStoreAccess::Read, |service| {
                service.query(&Caller::Desktop, filter)
            })
        };
        let active = query(None, LifecycleState::Active)?;
        let (phase, original) = match active.as_slice() {
            [current] if current.id == published && current.read_state == ReadState::Unread => {
                if self.mark_read(published)? != MutationOutcome::Changed {
                    return Err(NotificationError::CorruptState);
                }
                let read = query(Some(ReadState::Read), LifecycleState::Active)?;
                if !matches!(read.as_slice(), [notice] if notice.id == published) {
                    return Err(NotificationError::CorruptState);
                }
                ("marked-read", published)
            }
            [a, b]
                if a.read_state == ReadState::Unread
                    && b.read_state == ReadState::Unread
                    && (a.id == published || b.id == published) =>
            {
                // READY is the only write on this boot. Reopen the prior
                // dismissal through the live authenticated Desktop query.
                let dismissed = query(None, LifecycleState::Dismissed)?;
                let [original] = dismissed.as_slice() else {
                    return Err(NotificationError::CorruptState);
                };
                if original.read_state != ReadState::Read {
                    return Err(NotificationError::CorruptState);
                }
                ("verified-dismissed", original.id)
            }
            [a, b] => {
                let (current, original) = if a.id == published { (a, b) } else { (b, a) };
                if current.id != published
                    || current.read_state != ReadState::Unread
                    || original.read_state != ReadState::Read
                    || self.dismiss(original.id)? != MutationOutcome::Changed
                {
                    return Err(NotificationError::CorruptState);
                }
                let dismissed = query(Some(ReadState::Read), LifecycleState::Dismissed)?;
                if !matches!(dismissed.as_slice(), [notice] if notice.id == original.id) {
                    return Err(NotificationError::CorruptState);
                }
                ("reopened-dismissed", original.id)
            }
            _ => return Err(NotificationError::CorruptState),
        };
        super::log_pid1_stderr(format_args!(
            "NAGI_DEV_NOTIFICATION_REBOOT phase={phase} id_sha256={:x}",
            Sha256::digest(original.as_bytes()),
        ));
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn mark_read(
        &self,
        id: NotificationId,
    ) -> Result<MutationOutcome, NotificationError> {
        self.operate(NotificationStoreAccess::Write, |service| {
            service.mark_read(&Caller::Desktop, id)
        })
    }

    #[allow(dead_code)]
    pub(super) fn dismiss(&self, id: NotificationId) -> Result<MutationOutcome, NotificationError> {
        self.operate(NotificationStoreAccess::Write, |service| {
            service.dismiss(&Caller::Desktop, id)
        })
    }

    fn operate<R>(
        &self,
        access: NotificationStoreAccess,
        operation: impl FnOnce(
            &mut RuntimeService<NotificationProfileStore<'_, '_, NotificationSource>>,
        ) -> Result<R, NotificationError>,
    ) -> Result<R, NotificationError> {
        self.clock
            .0
            .try_now()
            .map_err(|_| NotificationError::PolicyUnavailable)?;
        let mut snapshot = self
            .snapshot
            .try_borrow_mut()
            .map_err(|_| NotificationError::PersistenceUnavailable)?;
        let mut service = self
            .service
            .try_borrow_mut()
            .map_err(|_| NotificationError::PersistenceUnavailable)?;
        snapshot
            .with_store(
                self.quota,
                access,
                NotificationSnapshotCodec {
                    decode: decode_snapshot,
                    encode: encode_snapshot,
                },
                |store| {
                    let current = service.take().ok_or(PersistenceError::Unavailable)?;
                    let (restored, result) = current.with_persistence(store, operation);
                    *service = Some(restored);
                    Ok(result)
                },
            )
            .map_err(|error| match error {
                PersistenceError::QuotaExceeded => NotificationError::CapacityRejected,
                _ => NotificationError::PersistenceUnavailable,
            })?
    }
}

fn localized(key: &str) -> Result<NotificationContent, NotificationError> {
    let id = nagi_i18n::MessageId::new(key).map_err(|_| NotificationError::LocalizationRejected)?;
    LocalizedMessage::new(id, Vec::new())
        .map(NotificationContent::localized)
        .map_err(NotificationError::Validation)
}

#[derive(Clone)]
struct DesktopTime(LinuxIdentityClock);

impl NotificationClock for DesktopTime {
    fn now(&self) -> Timestamp {
        self.0
            .try_now()
            .map_or(Timestamp(u64::MAX), |value| Timestamp(value.get()))
    }
}

struct KernelIds;

impl NotificationIdGenerator for KernelIds {
    fn next_id(&mut self) -> Result<NotificationId, AdapterFailure> {
        let mut entropy = [0; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut entropy))
            .map_err(|_| AdapterFailure::Unavailable)?;
        NotificationId::new(entropy).map_err(|_| AdapterFailure::Unavailable)
    }
}

enum Caller {
    Desktop,
    IdentityReady,
}

/// All calls are made inside the snapshot's live C1 effect for this Profile.
struct DesktopPolicy {
    profile: ProfileId,
    correlation: SafeProfileCorrelation,
}

impl NotificationAdapters for DesktopPolicy {
    type Caller = Caller;
    type Profile = ProfileId;
    type Source = NotificationSource;

    fn profile_scope(&mut self, _: &Caller) -> Result<ProfileId, AdapterFailure> {
        Ok(self.profile.clone())
    }

    fn profile_correlation(&self, _: &ProfileId) -> SafeProfileCorrelation {
        self.correlation
    }

    fn authenticate_source(
        &mut self,
        caller: &Caller,
        source: &NotificationSource,
    ) -> Result<VerifiedSource<NotificationSource>, AdapterFailure> {
        if !matches!(caller, Caller::IdentityReady) {
            return Err(AdapterFailure::Rejected);
        }
        Ok(VerifiedSource::from_identity_adapter(
            *source,
            SourceKind::SystemService,
            localized("desktop.notification.identity.title")
                .map_err(|_| AdapterFailure::InvalidLocalization)?,
            SafeSourceReference::new(SOURCE_REFERENCE).map_err(|_| AdapterFailure::Rejected)?,
        ))
    }

    fn revalidate_source(
        &mut self,
        caller: &Caller,
        source: &VerifiedSource<NotificationSource>,
    ) -> Result<(), AdapterFailure> {
        if matches!(caller, Caller::IdentityReady)
            && source.kind() == SourceKind::SystemService
            && source.identity() == &NotificationSource::Pid1IdentityLifecycle
            && source.diagnostic_reference().as_str() == SOURCE_REFERENCE
        {
            Ok(())
        } else {
            Err(AdapterFailure::Rejected)
        }
    }

    fn authorize(
        &mut self,
        caller: &Caller,
        profile: &ProfileId,
        _: Option<&VerifiedSource<NotificationSource>>,
        operation: NotificationOperation,
    ) -> CapabilityDecision {
        if profile == &self.profile
            && matches!(
                (caller, operation),
                (Caller::IdentityReady, NotificationOperation::Publish)
                    | (
                        Caller::Desktop,
                        NotificationOperation::List
                            | NotificationOperation::Read
                            | NotificationOperation::MarkRead
                            | NotificationOperation::Dismiss
                    )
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
        Ok(PolicyDecision::Permit)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_policy_keeps_operations_inside_its_bound_profile() {
        use NotificationOperation::*;

        let bound = ProfileId::new("profile_notice_owner").unwrap();
        let other = ProfileId::new("profile_notice_other").unwrap();
        let mut policy = DesktopPolicy {
            profile: bound.clone(),
            correlation: SafeProfileCorrelation::new([7; 16]),
        };
        let source = NotificationSource::Pid1IdentityLifecycle;
        assert!(policy
            .authenticate_source(&Caller::Desktop, &source)
            .is_err());
        let verified = policy
            .authenticate_source(&Caller::IdentityReady, &source)
            .unwrap();
        assert!(policy
            .revalidate_source(&Caller::Desktop, &verified)
            .is_err());
        assert!(policy
            .revalidate_source(&Caller::IdentityReady, &verified)
            .is_ok());

        for (operation, for_desktop, for_identity) in [
            (Publish, false, true),
            (List, true, false),
            (Read, true, false),
            (MarkRead, true, false),
            (Acknowledge, false, false),
            (Dismiss, true, false),
            (Export, false, false),
            (ResolveAction, false, false),
            (CleanupExpired, false, false),
        ] {
            for (caller, allowed) in [
                (Caller::Desktop, for_desktop),
                (Caller::IdentityReady, for_identity),
            ] {
                assert_eq!(policy.profile_scope(&caller).unwrap(), bound);
                let expected = if allowed {
                    CapabilityDecision::allow()
                } else {
                    CapabilityDecision::deny()
                };
                assert_eq!(
                    policy.authorize(&caller, &bound, Some(&verified), operation),
                    expected,
                    "{operation:?}"
                );
                assert_eq!(
                    policy.authorize(&caller, &other, Some(&verified), operation),
                    CapabilityDecision::deny(),
                    "{operation:?}"
                );
            }
        }
    }

    struct FixedClock;

    impl NotificationClock for FixedClock {
        fn now(&self) -> Timestamp {
            Timestamp(1)
        }
    }

    fn test_service() -> NotificationService<
        DesktopPolicy,
        UnboundStore,
        FixedClock,
        KernelIds,
        NullNotificationDiagnostics,
    > {
        let quota = StoreQuota::default();
        NotificationService::new(
            DesktopPolicy {
                profile: ProfileId::new("profile_notice_owner").unwrap(),
                correlation: SafeProfileCorrelation::new([7; 16]),
            },
            UnboundStore::new(quota).unwrap(),
            FixedClock,
            KernelIds,
            NullNotificationDiagnostics,
            quota,
            PolicyFailureMode::Reject,
        )
        .unwrap()
    }

    #[test]
    fn desktop_policy_can_show_a_notice_but_cannot_activate_its_action() {
        use nagi_i18n::LocaleId;
        use nagi_notification_core::ActionId;

        let mut service = test_service();
        let action = ActionId::new("identity.details").unwrap();
        let descriptor = ActionDescriptor::new(action.clone(), None, Vec::new()).unwrap();
        let request = PublishRequest::new(
            NotificationSource::Pid1IdentityLifecycle,
            localized("desktop.notification.identity.title").unwrap(),
            localized("desktop.notification.identity.ready").unwrap(),
            Priority::Normal,
            Severity::Informational,
            None,
            None,
            vec![descriptor],
        )
        .unwrap();
        let id = service.publish(&Caller::IdentityReady, request).unwrap().id;
        let locale = LocaleId::parse("en-US").unwrap();
        let view = service
            .ui_view(
                &Caller::Desktop,
                id,
                &LocaleContext::new(locale.clone(), locale),
            )
            .unwrap();
        assert_eq!(view.actions.len(), 1);
        assert_eq!(view.actions[0].id, action);
        assert!(matches!(
            service.activate_action(&Caller::Desktop, id, &action),
            Err(NotificationError::SourceRejected)
        ));
        assert!(matches!(
            service.activate_action(&Caller::IdentityReady, id, &action),
            Err(NotificationError::NotFound)
        ));
    }

    #[test]
    fn desktop_policy_rejects_unapproved_localization_before_home_projection() {
        use nagi_i18n::{LocaleId, MessageId};
        use nagi_notification_core::{ArgumentValue, LocalizedArgument};

        let mut service = test_service();

        let title = "desktop.notification.identity.title";
        let ready = "desktop.notification.identity.ready";
        let request = |body| {
            PublishRequest::new(
                NotificationSource::Pid1IdentityLifecycle,
                localized(title).unwrap(),
                body,
                Priority::Normal,
                Severity::Informational,
                None,
                None,
                Vec::new(),
            )
            .unwrap()
        };
        let accepted = service
            .publish(&Caller::IdentityReady, request(localized(ready).unwrap()))
            .unwrap();
        let private_argument = LocalizedArgument::new(
            "detail",
            ArgumentValue::Text("sample private note".into()),
            Sensitivity::Personal,
        )
        .unwrap();
        let with_argument =
            LocalizedMessage::new(MessageId::new(ready).unwrap(), vec![private_argument]).unwrap();

        for rejected in [
            localized("desktop.notification.redacted").unwrap(),
            NotificationContent::localized(with_argument),
        ] {
            assert!(matches!(
                service.publish(&Caller::IdentityReady, request(rejected)),
                Err(NotificationError::LocalizationRejected)
            ));
        }

        for (tag, catalog) in [
            ("en-US", nagi_localization::Locale::EnUs),
            ("ja-JP", nagi_localization::Locale::JaJp),
        ] {
            let locale = LocaleId::parse(tag).unwrap();
            let view = service
                .read_home_without_clock_continuity(
                    &Caller::Desktop,
                    &LocaleContext::new(locale.clone(), locale),
                )
                .unwrap()
                .unwrap();
            assert_eq!(view.id, accepted.id);
            assert_eq!(view.title, nagi_localization::text(catalog, title));
            assert_eq!(view.body, nagi_localization::text(catalog, ready));
        }
    }
}
