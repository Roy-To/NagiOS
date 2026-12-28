//! Restored and migrated snapshots must keep the persistence-boundary
//! redaction invariant: no non-public value may arrive in plain form.
//! Records are built in-crate because adapters cannot construct them yet.

use nagi_localization::{LocaleContext, MessageId};

use crate::model::*;
use crate::service::*;
use crate::store::*;

const SECRET: &str = "restored-secret-3";

fn text(sensitivity: Sensitivity) -> NotificationContent {
    NotificationContent::UserText {
        text: SECRET.into(),
        sensitivity,
    }
}

fn message(sensitivity: Sensitivity) -> LocalizedMessage {
    LocalizedMessage {
        message_id: MessageId::new("notify.test.title").unwrap(),
        arguments: vec![LocalizedArgument {
            name: "value".into(),
            value: ArgumentValue::Text(SECRET.into()),
            sensitivity,
        }],
    }
}

fn record(id: u8) -> NotificationRecord<String> {
    NotificationRecord {
        id: NotificationId::new([id; 16]).unwrap(),
        source: VerifiedSource::from_identity_adapter(
            "app.notes".into(),
            SourceKind::Application,
            text(Sensitivity::Public),
            SafeSourceReference::new("app.notes").unwrap(),
        ),
        title: text(Sensitivity::Public),
        body: NotificationContent::Redacted,
        priority: Priority::Normal,
        severity: Severity::Informational,
        created_at: Timestamp(1),
        expires_at: None,
        read_state: ReadState::Unread,
        lifecycle: LifecycleState::Active,
        grouping_key: None,
        actions: Vec::new(),
        delivery: DeliveryState::Immediate,
    }
}

fn action(parameter: Sensitivity, label: Option<Sensitivity>) -> ActionDescriptor {
    ActionDescriptor {
        id: ActionId::new("notes.open").unwrap(),
        label: label.map(message),
        parameters: vec![ActionParameter {
            name: "token".into(),
            value: ActionValue::Text(SECRET.into()),
            sensitivity: parameter,
        }],
    }
}

/// One record per place a non-public value can hide.
fn leaking_records() -> Vec<NotificationRecord<String>> {
    let mut leaks = Vec::new();
    for sensitivity in [
        Sensitivity::Personal,
        Sensitivity::Sensitive,
        Sensitivity::Secret,
    ] {
        let mut title = record(1);
        title.title = text(sensitivity);
        let mut body = record(2);
        body.body = NotificationContent::Localized(message(sensitivity));
        let mut attribution = record(3);
        attribution.source.attribution = text(sensitivity);
        let mut parameter = record(4);
        parameter.actions = vec![action(sensitivity, None)];
        let mut label = record(5);
        label.actions = vec![action(Sensitivity::Public, Some(sensitivity))];
        leaks.extend([title, body, attribution, parameter, label]);
    }
    leaks
}

#[test]
fn records_with_plain_non_public_values_break_the_storage_invariant() {
    for leak in leaking_records() {
        assert!(!leak.respects_storage_redaction(), "{leak:?}");
    }
    let mut safe = record(9);
    safe.title = NotificationContent::Localized(message(Sensitivity::Public));
    safe.actions = vec![action(Sensitivity::Public, Some(Sensitivity::Public))];
    assert!(safe.respects_storage_redaction());
    let mut redacted = record(10);
    let mut label = message(Sensitivity::Secret);
    label.arguments[0].value = ArgumentValue::Redacted;
    let mut hidden = action(Sensitivity::Secret, None);
    hidden.parameters[0].value = ActionValue::Redacted;
    hidden.label = Some(label);
    redacted.actions = vec![hidden];
    redacted.source.attribution = NotificationContent::Redacted;
    assert!(redacted.respects_storage_redaction());
}

struct Adapters;

impl NotificationAdapters for Adapters {
    type Caller = ();
    type Profile = String;
    type Source = String;

    fn profile_scope(&mut self, _: &()) -> Result<String, AdapterFailure> {
        Ok("A".into())
    }
    fn profile_correlation(&self, _: &String) -> SafeProfileCorrelation {
        SafeProfileCorrelation::new([1; 16])
    }
    fn authenticate_source(
        &mut self,
        _: &(),
        _: &String,
    ) -> Result<VerifiedSource<String>, AdapterFailure> {
        Err(AdapterFailure::Rejected)
    }
    fn revalidate_source(
        &mut self,
        _: &(),
        _: &VerifiedSource<String>,
    ) -> Result<(), AdapterFailure> {
        Ok(())
    }
    fn authorize(
        &mut self,
        _: &(),
        _: &String,
        _: Option<&VerifiedSource<String>>,
        _: NotificationOperation,
    ) -> CapabilityDecision {
        CapabilityDecision {
            allowed: true,
            may_view_sensitive: true,
        }
    }
    fn quiet_focus_decision(
        &mut self,
        _: &VerifiedSource<String>,
        _: Priority,
        _: Severity,
        _: Timestamp,
    ) -> Result<PolicyDecision, AdapterFailure> {
        Ok(PolicyDecision::Permit)
    }
    fn validate_localized(&mut self, _: &LocalizedMessage) -> Result<(), AdapterFailure> {
        Ok(())
    }
    fn render_localized(
        &mut self,
        _: &LocalizedMessage,
        _: &LocaleContext,
    ) -> Result<String, AdapterFailure> {
        Ok("text".into())
    }
    fn render_redacted(&mut self, _: &LocaleContext) -> Result<String, AdapterFailure> {
        Ok("redacted".into())
    }
    fn must_redact(
        &mut self,
        _: RedactionBoundary,
        _: &VerifiedSource<String>,
        _: Sensitivity,
    ) -> bool {
        false
    }
    fn resolve_action_descriptor(
        &mut self,
        _: &VerifiedSource<String>,
        _: &ActionDescriptor,
    ) -> Result<ActionAvailability, AdapterFailure> {
        Ok(ActionAvailability::Available)
    }
    fn migrate_snapshot(
        &mut self,
        snapshot: NotificationSnapshot<String>,
    ) -> Result<NotificationSnapshot<String>, AdapterFailure> {
        Ok(NotificationSnapshot::from_parts(
            NOTIFICATION_STORE_SCHEMA_VERSION,
            snapshot.generation(),
            snapshot.records().to_vec(),
        ))
    }
}

struct Clock;
impl NotificationClock for Clock {
    fn now(&self) -> Timestamp {
        Timestamp(5)
    }
}

struct Ids;
impl NotificationIdGenerator for Ids {
    fn next_id(&mut self) -> Result<NotificationId, AdapterFailure> {
        Err(AdapterFailure::Unavailable)
    }
}

/// Serves one restored snapshot and fails the test on any commit attempt.
struct RestoredStore(NotificationSnapshot<String>);
impl NotificationPersistence<String, String> for RestoredStore {
    fn load(&mut self, _: &String) -> Result<StoreLoad<String>, PersistenceError> {
        Ok(StoreLoad::Snapshot(self.0.clone()))
    }
    fn commit_atomic(
        &mut self,
        _: &String,
        _: u64,
        _: NotificationSnapshot<String>,
    ) -> Result<(), PersistenceError> {
        panic!("a snapshot with plain non-public values must never be committed")
    }
    fn usage(&self) -> StoreUsage {
        StoreUsage::default()
    }
}

#[derive(Default)]
struct Diagnostics(Vec<NotificationDiagnosticEvent>);
impl NotificationDiagnosticsSink for &mut Diagnostics {
    fn emit(&mut self, event: NotificationDiagnosticEvent) -> Result<(), AdapterFailure> {
        self.0.push(event);
        Ok(())
    }
}

fn query_restored(schema_version: u16, record: NotificationRecord<String>) {
    let quota = StoreQuota::default();
    let store = RestoredStore(NotificationSnapshot::from_parts(
        schema_version,
        4,
        vec![record],
    ));
    let mut diagnostics = Diagnostics::default();
    let mut service = NotificationService::new(
        Adapters,
        store,
        Clock,
        Ids,
        &mut diagnostics,
        quota,
        PolicyFailureMode::Reject,
    )
    .unwrap();
    let query = || NotificationQuery {
        limit: 1,
        ..NotificationQuery::default()
    };
    assert_eq!(
        service.query(&(), query()),
        Err(NotificationError::CorruptState)
    );
    assert_eq!(
        service.query(&(), query()),
        Err(NotificationError::RecoveryReadOnly)
    );
    drop(service);
    assert!(diagnostics.0.iter().any(|event| {
        event.code == NotificationEventCode::StoreRecovered
            && event.reason == Some(NotificationReasonCode::CorruptState)
    }));
    assert!(!diagnostics
        .0
        .iter()
        .any(|event| event.code == NotificationEventCode::MigrationApplied));
    assert!(!format!("{:?}", diagnostics.0).contains(SECRET));
}

#[test]
fn restored_snapshot_with_plain_non_public_value_enters_read_only_recovery() {
    for leak in leaking_records() {
        query_restored(NOTIFICATION_STORE_SCHEMA_VERSION, leak);
    }
}

#[test]
fn migrated_snapshot_with_plain_non_public_value_is_never_committed() {
    for leak in leaking_records() {
        query_restored(0, leak);
    }
}

#[cfg(feature = "snapshot-json")]
#[test]
fn json_payload_rejects_plain_non_public_values_on_both_sides() {
    use crate::snapshot_json;

    let reference =
        |source: &String| SafeSourceReference::new(source).map_err(|_| PersistenceError::Corrupt);
    for leaking in leaking_records() {
        let snapshot =
            NotificationSnapshot::from_parts(NOTIFICATION_STORE_SCHEMA_VERSION, 1, vec![leaking]);
        assert_eq!(
            snapshot_json::encode(&snapshot, reference),
            Err(PersistenceError::Corrupt)
        );
    }

    let mut safe = record(1);
    safe.title = NotificationContent::Localized(message(Sensitivity::Public));
    let snapshot =
        NotificationSnapshot::from_parts(NOTIFICATION_STORE_SCHEMA_VERSION, 1, vec![safe]);
    let bytes = snapshot_json::encode(&snapshot, reference).unwrap();
    fn decode(bytes: &[u8]) -> Result<NotificationSnapshot<String>, CorruptionCode> {
        snapshot_json::decode(bytes, |_, source| Ok(source.as_str().into()))
    }
    assert_eq!(decode(&bytes), Ok(snapshot));
    let mut body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    body["records"][0]["title"]["message"]["arguments"][0]["sensitivity"] =
        serde_json::json!("sensitive");
    assert_eq!(
        decode(&serde_json::to_vec(&body).unwrap()),
        Err(CorruptionCode::MalformedSnapshot)
    );
    body["schema_version"] = serde_json::json!(NOTIFICATION_STORE_SCHEMA_VERSION + 1);
    assert_eq!(
        decode(&serde_json::to_vec(&body).unwrap()),
        Err(CorruptionCode::UnsupportedEncoding)
    );
}

#[test]
fn owner_scope_replacement_preserves_read_only_recovery() {
    let quota = StoreQuota::default();
    let corrupt = RestoredStore(NotificationSnapshot::from_parts(
        NOTIFICATION_STORE_SCHEMA_VERSION,
        1,
        vec![leaking_records().remove(0)],
    ));
    let initial = InMemoryNotificationPersistence::new(quota).unwrap();
    let service = NotificationService::new(
        Adapters,
        initial,
        Clock,
        Ids,
        NullNotificationDiagnostics,
        quota,
        PolicyFailureMode::Reject,
    )
    .unwrap();
    let (service, corrupt_result) = service.with_persistence(corrupt, |scoped| {
        scoped.query(&(), NotificationQuery::default())
    });
    assert_eq!(corrupt_result, Err(NotificationError::CorruptState));
    let repaired = RestoredStore(NotificationSnapshot::from_parts(
        NOTIFICATION_STORE_SCHEMA_VERSION,
        1,
        vec![record(9)],
    ));
    let (_, next_result) = service.with_persistence(repaired, |scoped| {
        scoped.query(&(), NotificationQuery::default())
    });
    assert_eq!(next_result, Err(NotificationError::RecoveryReadOnly));
}
